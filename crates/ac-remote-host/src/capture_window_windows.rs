//! Capture of one window on Windows with Windows Graphics Capture, for
//! Float: the window's own picture, even while other windows cover it (not
//! while it is minimised). The same two-slot API as the desktop capturer,
//! so the stream loop drives both alike. Windows hands out a frame only when
//! the window changed, so a still window costs nothing.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{bail, Context, Result};
use windows::core::{IInspectable, Interface};
use windows::Foundation::TypedEventHandler;
use windows::Graphics::Capture::{Direct3D11CaptureFrame, Direct3D11CaptureFramePool, GraphicsCaptureItem, GraphicsCaptureSession};
use windows::Graphics::DirectX::Direct3D11::IDirect3DDevice;
use windows::Graphics::DirectX::DirectXPixelFormat;
use windows::Graphics::SizeInt32;
use windows::Win32::Foundation::{HMODULE, HWND};
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_HARDWARE;
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11Texture2D, D3D11_BOX, D3D11_CPU_ACCESS_READ, D3D11_CREATE_DEVICE_BGRA_SUPPORT,
    D3D11_MAPPED_SUBRESOURCE, D3D11_MAP_READ, D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC, D3D11_USAGE_STAGING,
};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC};
use windows::Win32::Graphics::Dxgi::IDXGIDevice;
use windows::Win32::System::WinRT::Direct3D11::{CreateDirect3D11DeviceFromDXGIDevice, IDirect3DDxgiInterfaceAccess};
use windows::Win32::System::WinRT::Graphics::Capture::IGraphicsCaptureItemInterop;
use windows::Win32::System::WinRT::{RoInitialize, RO_INIT_MULTITHREADED};

use crate::capture::{BufferInfo, Captured, SlotState, SLOTS};

/// How often a waiting request looks for a new frame.
const POLL_STEP: Duration = Duration::from_millis(4);

struct Slot {
    state: SlotState,
    info: BufferInfo,
    data: Vec<u8>,
    ready_us: u64,
}

impl Default for Slot {
    fn default() -> Self {
        Self { state: SlotState::Idle, info: BufferInfo { width: 0, height: 0, stride: 0 }, data: Vec::new(), ready_us: 0 }
    }
}

pub struct WindowCapturer {
    device: ID3D11Device,
    ctx: ID3D11DeviceContext,
    d3d: IDirect3DDevice,
    _item: GraphicsCaptureItem,
    pool: Direct3D11CaptureFramePool,
    session: GraphicsCaptureSession,
    size: SizeInt32,
    staging: Option<(ID3D11Texture2D, u32, u32)>,
    slots: [Slot; SLOTS],
    pending: Option<usize>,
    closed: Arc<AtomicBool>,
}

impl WindowCapturer {
    pub fn open(window: u64) -> Result<Self> {
        // The stream thread's own apartment; already set up is fine too.
        let _ = unsafe { RoInitialize(RO_INIT_MULTITHREADED) };
        anyhow::ensure!(GraphicsCaptureSession::IsSupported().unwrap_or(false), "floating a window needs Windows 10 version 1903 or later");
        let (mut device, mut ctx) = (None, None);
        unsafe {
            D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_HARDWARE,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                None,
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut ctx),
            )
        }
        .context("creating a Direct3D device")?;
        let device: ID3D11Device = device.context("no Direct3D device")?;
        let ctx = ctx.context("no Direct3D context")?;
        let dxgi: IDXGIDevice = device.cast()?;
        let inspectable: IInspectable = unsafe { CreateDirect3D11DeviceFromDXGIDevice(&dxgi) }.context("sharing the Direct3D device")?;
        let d3d: IDirect3DDevice = inspectable.cast()?;
        let interop = windows::core::factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()?;
        let item: GraphicsCaptureItem =
            unsafe { interop.CreateForWindow(HWND(window as usize as *mut _)) }.context("this window can't be captured")?;
        let size = item.Size()?;
        let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(&d3d, DirectXPixelFormat::B8G8R8A8UIntNormalized, 2, size)?;
        let session = pool.CreateCaptureSession(&item)?;
        // The viewer draws its own pointer; no yellow frame where allowed (Windows 11).
        let _ = session.SetIsCursorCaptureEnabled(false);
        let _ = session.SetIsBorderRequired(false);
        let closed = Arc::new(AtomicBool::new(false));
        {
            let closed = closed.clone();
            item.Closed(&TypedEventHandler::<GraphicsCaptureItem, IInspectable>::new(move |_, _| {
                closed.store(true, Ordering::Relaxed);
                Ok(())
            }))?;
        }
        session.StartCapture().context("starting the window capture")?;
        Ok(Self { device, ctx, d3d, _item: item, pool, session, size, staging: None, slots: Default::default(), pending: None, closed })
    }

    pub fn slot_state(&self, slot: usize) -> SlotState {
        self.slots[slot].state
    }

    /// Ask for the window's next frame into `slot`. The pointer is never drawn in.
    pub fn request(&mut self, slot: usize, _overlay_cursor: bool) -> Result<()> {
        self.slots[slot].state = SlotState::Copying;
        self.pending = Some(slot);
        Ok(())
    }

    /// Wait up to `timeout` for the pending request to complete.
    pub fn poll(&mut self, timeout: Duration) -> Result<()> {
        let deadline = Instant::now() + timeout;
        loop {
            if self.closed.load(Ordering::Relaxed) {
                bail!("the window closed");
            }
            if let Some(slot) = self.pending {
                // The newest frame waiting; older ones are dropped.
                let mut newest: Option<Direct3D11CaptureFrame> = None;
                while let Ok(f) = self.pool.TryGetNextFrame() {
                    if let Some(old) = newest.replace(f) {
                        let _ = old.Close();
                    }
                }
                if let Some(frame) = newest {
                    let copied = self.copy(&frame, slot);
                    let _ = frame.Close();
                    if copied? {
                        self.slots[slot].state = SlotState::Ready;
                        self.slots[slot].ready_us = ac_remote::clock::now_us();
                        self.pending = None;
                        return Ok(());
                    }
                }
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Ok(());
            }
            std::thread::sleep(left.min(POLL_STEP));
        }
    }

    /// Copies the frame's picture into `slot`; false if there was none (the
    /// window was resized: the pool is remade and the next frame will do).
    fn copy(&mut self, frame: &Direct3D11CaptureFrame, slot: usize) -> Result<bool> {
        let content = frame.ContentSize()?;
        if content.Width <= 0 || content.Height <= 0 {
            return Ok(false);
        }
        if content.Width != self.size.Width || content.Height != self.size.Height {
            self.size = content;
            self.pool.Recreate(&self.d3d, DirectXPixelFormat::B8G8R8A8UIntNormalized, 2, content)?;
            return Ok(false);
        }
        let access: IDirect3DDxgiInterfaceAccess = frame.Surface()?.cast()?;
        let tex: ID3D11Texture2D = unsafe { access.GetInterface() }?;
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        unsafe { tex.GetDesc(&mut desc) };
        let (w, h) = ((content.Width as u32).min(desc.Width), (content.Height as u32).min(desc.Height));
        if self.staging.as_ref().is_none_or(|(_, sw, sh)| (*sw, *sh) != (w, h)) {
            let sdesc = D3D11_TEXTURE2D_DESC {
                Width: w,
                Height: h,
                MipLevels: 1,
                ArraySize: 1,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                Usage: D3D11_USAGE_STAGING,
                BindFlags: 0,
                CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
                MiscFlags: 0,
            };
            let mut staging = None;
            unsafe { self.device.CreateTexture2D(&sdesc, None, Some(&mut staging)) }.context("creating a staging texture")?;
            self.staging = Some((staging.context("no staging texture")?, w, h));
        }
        let (staging, _, _) = self.staging.as_ref().unwrap();
        let region = D3D11_BOX { left: 0, top: 0, front: 0, right: w, bottom: h, back: 1 };
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        unsafe {
            self.ctx.CopySubresourceRegion(staging, 0, 0, 0, 0, &tex, 0, Some(&region));
            self.ctx.Map(staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped)).context("reading the window's picture")?;
        }
        let s = &mut self.slots[slot];
        let stride = w * 4;
        s.info = BufferInfo { width: w, height: h, stride };
        s.data.resize((stride * h) as usize, 0);
        for row in 0..h as usize {
            let src = unsafe { std::slice::from_raw_parts((mapped.pData as *const u8).add(row * mapped.RowPitch as usize), stride as usize) };
            s.data[row * stride as usize..(row + 1) * stride as usize].copy_from_slice(src);
        }
        unsafe { self.ctx.Unmap(staging, 0) };
        Ok(true)
    }

    pub fn ready(&self, slot: usize) -> Option<Captured<'_>> {
        let s = &self.slots[slot];
        if s.state != SlotState::Ready {
            return None;
        }
        Some(Captured { info: s.info, data: &s.data, y_invert: false, ready_us: s.ready_us })
    }
}

impl Drop for WindowCapturer {
    fn drop(&mut self) {
        let _ = self.session.Close();
        let _ = self.pool.Close();
    }
}
