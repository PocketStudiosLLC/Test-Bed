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

/// With more than one monitor, moves window `id` off the monitor being
/// streamed (`streamed`, or the focused one) onto another, so that a floated
/// window watched from the viewer neither covers the work there nor pulls the
/// pointer across it. Says which monitor it went to; `None` when it stayed.
pub fn move_aside(id: u64, streamed: Option<&str>) -> Result<Option<String>> {
    let mons = crate::monitors::list()?;
    if mons.len() < 2 {
        return Ok(None);
    }
    let Some(main) = crate::monitors::select(&mons, streamed) else { return Ok(None) };
    let win = info(id).ok_or_else(|| anyhow::anyhow!("the window closed"))?;
    let (cx, cy) = (win.x + win.width as i32 / 2, win.y + win.height as i32 / 2);
    let on = |m: &crate::monitors::Monitor| {
        cx >= m.info.x && cy >= m.info.y && cx < m.info.x + imp::extent(m).0 as i32 && cy < m.info.y + imp::extent(m).1 as i32
    };
    if !on(main) {
        return Ok(None); // already elsewhere
    }
    // The largest other monitor.
    let Some(dest) = mons.iter().filter(|m| m.info.name != main.info.name).max_by_key(|m| m.info.width as u64 * m.info.height as u64) else {
        return Ok(None);
    };
    imp::move_to(&win, dest)?;
    Ok(Some(dest.info.name.clone()))
}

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

    /// Runs a dispatcher: Hyprland 0.55+'s Lua form (`lua`) first, then the
    /// older `name args` form, which Lua-configured Hyprland refuses.
    fn dispatch(lua: &str, legacy: &[&str], what: &str) -> Result<()> {
        let ok = |args: &[&str]| -> std::result::Result<(), String> {
            let out = std::process::Command::new("hyprctl").args(args).output().map_err(|e| format!("running hyprctl (is Hyprland running?): {e}"))?;
            let text = String::from_utf8_lossy(&out.stdout);
            if out.status.success() && text.trim().eq_ignore_ascii_case("ok") {
                Ok(())
            } else {
                Err(format!("{} {}", text.trim(), String::from_utf8_lossy(&out.stderr).trim()).trim().to_string())
            }
        };
        let first = ok(&["dispatch", lua]);
        if first.is_ok() {
            return Ok(());
        }
        let mut args = vec!["dispatch"];
        args.extend_from_slice(legacy);
        ok(&args).or_else(|e| bail!("{what}: {e} ({})", first.unwrap_err()))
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

    /// A monitor's size in the desktop layout's units (logical on Hyprland).
    pub fn extent(m: &crate::monitors::Monitor) -> (u32, u32) {
        (m.logical_w, m.logical_h)
    }

    #[derive(Deserialize)]
    struct HyprWorkspace {
        id: i64,
    }

    #[derive(Deserialize)]
    struct HyprMonitorWs {
        name: String,
        #[serde(rename = "activeWorkspace")]
        active_workspace: HyprWorkspace,
    }

    /// Moves `win` to the workspace shown on `dest`, without following it.
    pub fn move_to(win: &Window, dest: &crate::monitors::Monitor) -> Result<()> {
        let json = hyprctl(&["-j", "monitors"])?;
        let mons: Vec<HyprMonitorWs> = serde_json::from_slice(&json).context("parsing hyprctl monitors")?;
        let ws = mons.iter().find(|m| m.name == dest.info.name).context("that monitor is gone")?.active_workspace.id;
        let addr = format!("address:0x{:x}", win.id);
        dispatch(
            &format!("hl.dsp.window.move({{ workspace = \"{ws}\", window = \"{addr}\", follow = false }})"),
            &["movetoworkspacesilent", &format!("{ws},{addr}")],
            "moving the window",
        )
    }

    /// Focuses `id`, switching to its workspace if need be.
    pub fn focus(id: u64) -> Result<()> {
        let addr = format!("address:0x{id:x}");
        dispatch(&format!("hl.dsp.focus({{ window = \"{addr}\" }})"), &["focuswindow", &addr], "focusing the window")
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

    /// A monitor's size in the desktop layout's units (physical on Windows).
    pub fn extent(m: &crate::monitors::Monitor) -> (u32, u32) {
        (m.info.width, m.info.height)
    }

    /// Moves `win` onto `dest`'s work area (above its taskbar), centred and
    /// no larger than it, keeping a maximised window maximised there.
    pub fn move_to(win: &Window, dest: &crate::monitors::Monitor) -> Result<()> {
        use windows::Win32::Foundation::POINT;
        use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MonitorFromPoint, MONITORINFO, MONITOR_DEFAULTTONEAREST};
        use windows::Win32::UI::WindowsAndMessaging::{IsZoomed, SetWindowPos, SWP_NOACTIVATE, SWP_NOZORDER, SW_MAXIMIZE, SW_SHOWNOACTIVATE};

        let h = hwnd(win.id);
        let centre = POINT { x: dest.info.x + dest.info.width as i32 / 2, y: dest.info.y + dest.info.height as i32 / 2 };
        let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        let work = unsafe {
            let hm = MonitorFromPoint(centre, MONITOR_DEFAULTTONEAREST);
            if GetMonitorInfoW(hm, &mut mi).as_bool() {
                mi.rcWork
            } else {
                RECT { left: dest.info.x, top: dest.info.y, right: dest.info.x + dest.info.width as i32, bottom: dest.info.y + dest.info.height as i32 }
            }
        };
        let (ww, wh) = (work.right - work.left, work.bottom - work.top);
        let (w, hgt) = ((win.width as i32).min(ww), (win.height as i32).min(wh));
        let (x, y) = (work.left + (ww - w) / 2, work.top + (wh - hgt) / 2);
        unsafe {
            let maximised = IsZoomed(h).as_bool();
            if maximised || IsIconic(h).as_bool() {
                let _ = ShowWindow(h, SW_SHOWNOACTIVATE);
            }
            SetWindowPos(h, None, x, y, w, hgt, SWP_NOZORDER | SWP_NOACTIVATE).context("moving the window")?;
            if maximised {
                let _ = ShowWindow(h, SW_MAXIMIZE);
            }
        }
        Ok(())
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
