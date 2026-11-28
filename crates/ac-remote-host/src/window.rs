//! Single windows on the shared PC, for Float (one window streamed in a
//! window of its own on the viewer): the window in front, where it is, and
//! bringing it to the front. Hyprland's clients on Linux, HWNDs on Windows.

use anyhow::Result;

use crate::input::Target;

/// A window on the desktop.
#[derive(Debug, Clone, PartialEq)]
pub struct Window {
    /// Hyprland's window address, or the HWND.
    pub id: u64,
    pub title: String,
    /// On the desktop layout, in the units monitors use there (logical
    /// pixels on Hyprland, physical on Windows).
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

impl Window {
    /// Where input for this window lands: the window's rectangle within the
    /// monitors' layout, as the injector maps it.
    pub fn target(&self) -> Result<Target> {
        let mons = crate::monitors::list()?;
        let first = mons.first().ok_or_else(|| anyhow::anyhow!("no monitors found"))?;
        let mut t = crate::monitors::target(&mons, first);
        t.mon_x = self.x;
        t.mon_y = self.y;
        t.mon_w = self.width.max(1);
        t.mon_h = self.height.max(1);
        Ok(t)
    }
}

pub use imp::{focus, foreground, info};

#[cfg(unix)]
mod imp {
    use anyhow::{bail, Context, Result};
    use serde::Deserialize;

    use super::Window;

    #[derive(Deserialize)]
    struct HyprClient {
        address: String,
        at: [i32; 2],
        size: [i32; 2],
        #[serde(default)]
        title: String,
        #[serde(default)]
        class: String,
        #[serde(default = "yes")]
        mapped: bool,
    }

    fn yes() -> bool {
        true
    }

    fn address(a: &str) -> Option<u64> {
        u64::from_str_radix(a.trim_start_matches("0x"), 16).ok().filter(|&id| id != 0)
    }

    fn to_window(c: HyprClient) -> Option<Window> {
        let id = address(&c.address)?;
        let title = if c.title.is_empty() { c.class } else { c.title };
        Some(Window { id, title, x: c.at[0], y: c.at[1], width: c.size[0].max(1) as u32, height: c.size[1].max(1) as u32 })
    }

    fn hyprctl(args: &[&str]) -> Result<Vec<u8>> {
        let out = std::process::Command::new("hyprctl").args(args).output().context("running hyprctl (is Hyprland running?)")?;
        anyhow::ensure!(out.status.success(), "hyprctl failed: {}", String::from_utf8_lossy(&out.stderr));
        Ok(out.stdout)
    }

    /// The focused window.
    pub fn foreground() -> Result<Window> {
        let json = hyprctl(&["-j", "activewindow"])?;
        // `{}` when nothing has focus.
        let c: Option<HyprClient> = serde_json::from_slice(&json).ok();
        c.filter(|c| c.mapped).and_then(to_window).context("no window is in front")
    }

    /// The window `id`, if it is still open.
    pub fn info(id: u64) -> Option<Window> {
        let json = hyprctl(&["-j", "clients"]).ok()?;
        let clients: Vec<HyprClient> = serde_json::from_slice(&json).ok()?;
        clients.into_iter().filter(|c| c.mapped).find(|c| address(&c.address) == Some(id)).and_then(to_window)
    }

    /// Focuses `id`, switching to its workspace if need be.
    pub fn focus(id: u64) -> Result<()> {
        let out = hyprctl(&["dispatch", "focuswindow", &format!("address:0x{id:x}")])?;
        let text = String::from_utf8_lossy(&out);
        if !text.trim().eq_ignore_ascii_case("ok") {
            bail!("focusing the window: {}", text.trim());
        }
        Ok(())
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn reads_hyprland_clients() {
            let c: HyprClient = serde_json::from_str(
                r#"{"address":"0x55d1c3a0b2f0","mapped":true,"at":[10,40],"size":[1900,1030],"title":"","class":"Alacritty"}"#,
            )
            .unwrap();
            let w = to_window(c).unwrap();
            assert_eq!(w.id, 0x55d1c3a0b2f0);
            assert_eq!((w.title.as_str(), w.x, w.y, w.width, w.height), ("Alacritty", 10, 40, 1900, 1030));
            assert!(serde_json::from_str::<HyprClient>("{}").is_err());
        }
    }
}

#[cfg(windows)]
mod imp {
    use anyhow::{bail, Context, Result};
    use windows::Win32::Foundation::{HWND, RECT};
    use windows::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_EXTENDED_FRAME_BOUNDS};
    use windows::Win32::System::Threading::GetCurrentThreadId;
    use windows::Win32::UI::Input::KeyboardAndMouse::SetFocus;
    use windows::Win32::UI::WindowsAndMessaging::{
        BringWindowToTop, GetClassNameW, GetForegroundWindow, GetWindowRect, GetWindowTextW, GetWindowThreadProcessId, IsIconic, IsWindow,
        IsWindowVisible, SetForegroundWindow, ShowWindow, SW_RESTORE,
    };

    use super::Window;

    fn hwnd(id: u64) -> HWND {
        HWND(id as usize as *mut _)
    }

    /// The desktop and the taskbar aren't windows to float.
    fn is_shell(h: HWND) -> bool {
        let mut buf = [0u16; 64];
        let n = unsafe { GetClassNameW(h, &mut buf) }.max(0) as usize;
        matches!(String::from_utf16_lossy(&buf[..n]).as_str(), "Progman" | "WorkerW" | "Shell_TrayWnd" | "Shell_SecondaryTrayWnd")
    }

    fn describe(h: HWND) -> Option<Window> {
        if !unsafe { IsWindow(Some(h)) }.as_bool() {
            return None;
        }
        let mut title = [0u16; 512];
        let n = unsafe { GetWindowTextW(h, &mut title) }.max(0) as usize;
        let mut r = RECT::default();
        // The visible frame, without the drop shadow, as Windows Graphics
        // Capture sees the window.
        let framed = unsafe { DwmGetWindowAttribute(h, DWMWA_EXTENDED_FRAME_BOUNDS, &mut r as *mut RECT as *mut _, std::mem::size_of::<RECT>() as u32) };
        if framed.is_err() {
            unsafe { GetWindowRect(h, &mut r) }.ok()?;
        }
        Some(Window {
            id: h.0 as usize as u64,
            title: String::from_utf16_lossy(&title[..n]),
            x: r.left,
            y: r.top,
            width: (r.right - r.left).max(1) as u32,
            height: (r.bottom - r.top).max(1) as u32,
        })
    }

    pub fn foreground() -> Result<Window> {
        let h = unsafe { GetForegroundWindow() };
        if h.is_invalid() || is_shell(h) || !unsafe { IsWindowVisible(h) }.as_bool() {
            bail!("no window is in front");
        }
        describe(h).context("no window is in front")
    }

    pub fn info(id: u64) -> Option<Window> {
        describe(hwnd(id))
    }

    /// Brings `id` to the front. Windows lets only the foreground's own
    /// thread do that freely, so this thread joins its input for a moment.
    pub fn focus(id: u64) -> Result<()> {
        let h = hwnd(id);
        if !unsafe { IsWindow(Some(h)) }.as_bool() {
            bail!("the window closed");
        }
        unsafe {
            if IsIconic(h).as_bool() {
                let _ = ShowWindow(h, SW_RESTORE);
            }
            let front = GetForegroundWindow();
            let me = GetCurrentThreadId();
            let theirs = if front.is_invalid() { 0 } else { GetWindowThreadProcessId(front, None) };
            let joined = theirs != 0 && theirs != me && windows::Win32::System::Threading::AttachThreadInput(me, theirs, true).as_bool();
            let _ = BringWindowToTop(h);
            let ok = SetForegroundWindow(h).as_bool();
            let _ = SetFocus(Some(h));
            if joined {
                let _ = windows::Win32::System::Threading::AttachThreadInput(me, theirs, false);
            }
            if !ok && GetForegroundWindow() != h {
                bail!("Windows didn't let the window come to the front");
            }
        }
        Ok(())
    }
}
