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

pub use imp::{focus, foreground, info, list, remove_leftover_stages};

/// How long a folder may take to open in the file manager.
const FOLDER_OPENS_IN: std::time::Duration = std::time::Duration::from_secs(10);

/// Opens folder `path` in the PC's file manager and says which window it
/// opened in: a new one if one appears, else one already open titled after
/// the folder (a file manager that reuses its window).
pub fn open_folder(path: &str) -> Result<Window> {
    let dir = std::path::Path::new(path);
    anyhow::ensure!(dir.is_absolute() && dir.is_dir(), "{path} isn't a folder on this PC");
    let before: Vec<u64> = list().unwrap_or_default().iter().map(|(w, _)| w.id).collect();
    imp::open_in_file_manager(dir)?;
    let name = dir.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| path.to_string());
    let named = |w: &Window| !name.is_empty() && w.title.to_lowercase().contains(&name.to_lowercase());
    let start = std::time::Instant::now();
    while start.elapsed() < FOLDER_OPENS_IN {
        std::thread::sleep(std::time::Duration::from_millis(200));
        let now = list().unwrap_or_default();
        let new: Vec<&Window> = now.iter().map(|(w, _)| w).filter(|w| !before.contains(&w.id)).collect();
        // Give its title a moment to become the folder's.
        if let Some(w) = new.iter().find(|w| named(w)).or_else(|| new.first().filter(|_| start.elapsed().as_millis() > 1500)) {
            return Ok((*w).clone());
        }
        if start.elapsed().as_secs() >= 3 {
            if let Ok(front) = foreground().map_err(drop).and_then(|f| if named(&f) { Ok(f) } else { Err(()) }) {
                return Ok(front);
            }
        }
    }
    anyhow::bail!("{name} opened, but no file manager window for it appeared")
}

/// Float as an external monitor: the window alone on a virtual monitor of its
/// own (a headless Hyprland output the size of the window), which is what the
/// viewer's Float window then shows. Nothing on the PC's real screens can
/// cover it or take its clicks, and its menus and dialogs show too.
///
/// Dropping it puts the window back on the workspace it came from and removes
/// the monitor. On Windows the monitor is the Virtual Display Driver's,
/// turned on for the window ([`crate::virtual_display`]); without it, or
/// elsewhere, [`stage`] fails and the window floats in place.
pub struct Stage {
    /// The virtual monitor's output name (`TBF-1`).
    pub output: String,
    pub window: u64,
    /// The workspace the window was on.
    home: Option<i64>,
    /// Maximised by [`stage`] (and so un-maximised when put back).
    maximised: bool,
    /// Where the window was (x, y, width, height), and whether it was
    /// maximised there.
    #[cfg(windows)]
    was: (i32, i32, i32, i32, bool),
    /// The monitor was off before, and goes off again.
    #[cfg(windows)]
    turn_off: bool,
}

impl Drop for Stage {
    fn drop(&mut self) {
        imp::unstage(self);
    }
}

/// Puts window `id` alone on a new virtual monitor (see [`Stage`]).
pub fn stage(id: u64) -> Result<Stage> {
    imp::stage(id)
}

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
        #[serde(default)]
        workspace: Option<HyprWorkspace>,
        /// 0 = not fullscreen (a number on recent Hyprland, a bool before).
        #[serde(default)]
        fullscreen: serde_json::Value,
        /// 0 = focused last; -1 = never.
        #[serde(default = "never", rename = "focusHistoryID")]
        focus_history: i64,
    }

    fn never() -> i64 {
        -1
    }

    fn is_fullscreen(v: &serde_json::Value) -> bool {
        v.as_i64().map(|n| n != 0).or_else(|| v.as_bool()).unwrap_or(false)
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

    fn client(id: u64) -> Option<HyprClient> {
        let json = hyprctl(&["-j", "clients"]).ok()?;
        let clients: Vec<HyprClient> = serde_json::from_slice(&json).ok()?;
        clients.into_iter().filter(|c| c.mapped).find(|c| address(&c.address) == Some(id))
    }

    /// The window `id`, if it is still open.
    pub fn info(id: u64) -> Option<Window> {
        client(id).and_then(to_window)
    }

    /// The open windows, focused last first, with the app each belongs to.
    pub fn list() -> Result<Vec<(Window, String)>> {
        let json = hyprctl(&["-j", "clients"])?;
        let mut clients: Vec<HyprClient> = serde_json::from_slice(&json).context("parsing hyprctl clients")?;
        clients.retain(|c| c.mapped && (!c.title.is_empty() || !c.class.is_empty()));
        clients.sort_by_key(|c| if c.focus_history < 0 { i64::MAX } else { c.focus_history });
        Ok(clients
            .into_iter()
            .filter_map(|c| {
                let app = c.class.clone();
                Some((to_window(c)?, app))
            })
            .collect())
    }

    pub fn open_in_file_manager(dir: &std::path::Path) -> Result<()> {
        let quiet = |c: &mut std::process::Command| {
            c.stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null());
        };
        let mut c = std::process::Command::new("xdg-open");
        c.arg(dir);
        quiet(&mut c);
        let child = c.spawn().or_else(|_| {
            let mut c = std::process::Command::new("gio");
            c.arg("open").arg(dir);
            quiet(&mut c);
            c.spawn()
        });
        let mut child = child.context("opening the folder (is xdg-open installed?)")?;
        std::thread::spawn(move || child.wait());
        Ok(())
    }

    /// A monitor's size in the desktop layout's units (logical on Hyprland).
    pub fn extent(m: &crate::monitors::Monitor) -> (u32, u32) {
        (m.logical_w, m.logical_h)
    }

    #[derive(Deserialize)]
    struct HyprWorkspace {
        id: i64,
    }

    /// Between the real screens and a virtual monitor, so the pointer of
    /// someone at the PC can't wander onto it.
    const STAGE_GAP: i32 = 200;

    /// The workspace shown on monitor `name`, once it has one.
    fn active_workspace(name: &str) -> Option<i64> {
        let json = hyprctl(&["-j", "monitors"]).ok()?;
        let mons: Vec<HyprMonitorWs> = serde_json::from_slice(&json).ok()?;
        mons.into_iter().find(|m| m.name == name).map(|m| m.active_workspace.id)
    }

    fn maximise(id: u64, on: bool) -> Result<()> {
        let action = if on { "set" } else { "unset" };
        // Lua-configured Hyprland only: the older form acts on the focused
        // window alone.
        let lua = format!("hl.dsp.window.fullscreen({{ mode = \"maximized\", action = \"{action}\", window = \"address:0x{id:x}\" }})");
        let out = hyprctl(&["dispatch", &lua])?;
        let text = String::from_utf8_lossy(&out);
        anyhow::ensure!(text.trim().eq_ignore_ascii_case("ok"), "maximising the window: {}", text.trim());
        Ok(())
    }

    fn move_to_workspace(id: u64, ws: i64) -> Result<()> {
        let addr = format!("address:0x{id:x}");
        dispatch(
            &format!("hl.dsp.window.move({{ workspace = \"{ws}\", window = \"{addr}\", follow = false }})"),
            &["movetoworkspacesilent", &format!("{ws},{addr}")],
            "moving the window",
        )
    }

    pub fn stage(id: u64) -> Result<super::Stage> {
        use ac_monitor::hypr;
        use crate::monitors::{is_float_output, FLOAT_PREFIX};

        anyhow::ensure!(hypr::available(), "not a Hyprland session");
        let c = client(id).context("the window closed")?;
        let home = c.workspace.as_ref().map(|w| w.id);
        let was_fullscreen = is_fullscreen(&c.fullscreen);
        let win = to_window(c).context("the window closed")?;

        let mons = crate::monitors::list()?;
        let (cx, cy) = (win.x + win.width as i32 / 2, win.y + win.height as i32 / 2);
        let on = mons.iter().find(|m| cx >= m.info.x && cy >= m.info.y && cx < m.info.x + m.logical_w as i32 && cy < m.info.y + m.logical_h as i32);
        // The same scale as the screen it was on, so its text stays as sharp.
        let scale = on.map_or(1.0, |m| m.info.width as f64 / m.logical_w.max(1) as f64);
        let scale = if (0.5..=4.0).contains(&scale) { (scale * 100.0).round() / 100.0 } else { 1.0 };
        let even = |v: u32| v & !1;
        let (lw, lh) = (even(win.width.clamp(320, 7680)), even(win.height.clamp(240, 4320)));
        let real = mons.iter().filter(|m| !is_float_output(&m.info.name));
        let right = real.clone().map(|m| m.info.x + m.logical_w as i32).max().unwrap_or(0);
        let top = real.map(|m| m.info.y).min().unwrap_or(0);
        let position = format!("{}x{top}", right + STAGE_GAP);
        let taken: Vec<String> = mons.iter().map(|m| m.info.name.clone()).collect();
        let output = (1..).map(|n| format!("{FLOAT_PREFIX}{n}")).find(|n| !taken.contains(n)).unwrap();

        let px = |v: u32| even((v as f64 * scale).round() as u32);
        let rule = hypr::monitor_rule(&output, px(lw), px(lh), 60, &position, scale);
        let created = hypr::create(&output, &rule).or_else(|e| {
            if scale == 1.0 {
                return Err(e);
            }
            tracing::info!("virtual monitor at scale {scale}: {e:#}; using scale 1");
            hypr::create(&output, &hypr::monitor_rule(&output, lw, lh, 60, &position, 1.0))
        });
        // From here on, dropping the stage removes the monitor again.
        let mut stage = super::Stage { output: output.clone(), window: id, home, maximised: false };
        created.context("making a virtual monitor")?;

        // The new monitor gets a workspace of its own (Omarchy may renumber it).
        let mut ws = None;
        for _ in 0..30 {
            std::thread::sleep(std::time::Duration::from_millis(100));
            ws = active_workspace(&output).filter(|&w| w > 0);
            if ws.is_some() {
                break;
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(150));
        let ws = active_workspace(&output).filter(|&w| w > 0).or(ws).context("the virtual monitor has no workspace")?;
        move_to_workspace(id, ws)?;
        // Filling the monitor, tiled or floating.
        if !was_fullscreen {
            match maximise(id, true) {
                Ok(()) => stage.maximised = true,
                Err(e) => tracing::debug!("{e:#}"),
            }
        }
        // Wait until Hyprland has it there, so the stream starts on it.
        for _ in 0..20 {
            if client(id).and_then(|c| c.workspace).is_some_and(|w| w.id == ws) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        tracing::info!("floating {:?} on virtual monitor {output} ({lw}x{lh} at scale {scale})", win.title);
        Ok(stage)
    }

    pub fn unstage(s: &super::Stage) {
        if client(s.window).is_some() {
            if s.maximised {
                let _ = maximise(s.window, false);
            }
            if let Some(home) = s.home {
                if let Err(e) = move_to_workspace(s.window, home) {
                    tracing::info!("putting the floated window back: {e:#}");
                }
            }
        }
        if let Err(e) = ac_monitor::hypr::remove(&s.output) {
            tracing::warn!("removing virtual monitor {}: {e:#}", s.output);
        }
    }

    /// Virtual monitors left by a crash: their windows go back to the real
    /// screens when the monitor goes.
    pub fn remove_leftover_stages() {
        if !ac_monitor::hypr::available() {
            return;
        }
        let Ok(mons) = ac_monitor::hypr::monitors() else { return };
        for m in mons.iter().filter(|m| crate::monitors::is_float_output(&m.name)) {
            match ac_monitor::hypr::remove(&m.name) {
                Ok(()) => tracing::info!("removed leftover virtual monitor {}", m.name),
                Err(e) => tracing::warn!("removing leftover virtual monitor {}: {e:#}", m.name),
            }
        }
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

    /// The program a window belongs to, by its file name ("firefox").
    fn app_of(h: HWND) -> String {
        use windows::Win32::Foundation::CloseHandle;
        use windows::Win32::System::Threading::{OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION};
        let mut pid = 0u32;
        unsafe { GetWindowThreadProcessId(h, Some(&mut pid as *mut u32)) };
        let Ok(p) = (unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }) else { return String::new() };
        let mut buf = [0u16; 1024];
        let mut len = buf.len() as u32;
        let ok = unsafe { QueryFullProcessImageNameW(p, PROCESS_NAME_WIN32, windows::core::PWSTR(buf.as_mut_ptr()), &mut len) }.is_ok();
        let _ = unsafe { CloseHandle(p) };
        if !ok {
            return String::new();
        }
        let path = String::from_utf16_lossy(&buf[..len as usize]);
        std::path::Path::new(&path).file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default()
    }

    /// Windows on the taskbar, front first, with their programs.
    pub fn list() -> Result<Vec<(Window, String)>> {
        use windows::core::BOOL;
        use windows::Win32::Foundation::LPARAM;
        use windows::Win32::Graphics::Dwm::DWMWA_CLOAKED;
        use windows::Win32::UI::WindowsAndMessaging::{EnumWindows, GetWindow, GetWindowLongW, GW_OWNER, GWL_EXSTYLE, WS_EX_TOOLWINDOW};

        unsafe extern "system" fn each(h: HWND, out: LPARAM) -> BOOL {
            let out = unsafe { &mut *(out.0 as *mut Vec<HWND>) };
            out.push(h);
            BOOL(1)
        }
        let mut all: Vec<HWND> = Vec::new();
        unsafe { EnumWindows(Some(each), LPARAM(&mut all as *mut Vec<HWND> as isize)) }.context("listing windows")?;
        Ok(all
            .into_iter()
            .filter(|&h| unsafe {
                if !IsWindowVisible(h).as_bool() || is_shell(h) || GetWindow(h, GW_OWNER).is_ok_and(|o| !o.is_invalid()) {
                    return false;
                }
                if GetWindowLongW(h, GWL_EXSTYLE) as u32 & WS_EX_TOOLWINDOW.0 != 0 {
                    return false;
                }
                let mut cloaked = 0u32;
                let r = DwmGetWindowAttribute(h, DWMWA_CLOAKED, &mut cloaked as *mut u32 as *mut _, 4);
                r.is_err() || cloaked == 0
            })
            .filter_map(|h| describe(h).filter(|w| !w.title.is_empty()).map(|w| (w, app_of(h))))
            .collect())
    }

    pub fn open_in_file_manager(dir: &std::path::Path) -> Result<()> {
        let mut child = std::process::Command::new("explorer.exe").arg(dir).spawn().context("opening the folder in Explorer")?;
        std::thread::spawn(move || child.wait());
        Ok(())
    }

    /// The window's place when not maximised: `(x, y, width, height)`.
    fn normal_place(h: HWND) -> Option<(i32, i32, i32, i32)> {
        use windows::Win32::UI::WindowsAndMessaging::{GetWindowPlacement, WINDOWPLACEMENT};
        let mut p = WINDOWPLACEMENT { length: std::mem::size_of::<WINDOWPLACEMENT>() as u32, ..Default::default() };
        unsafe { GetWindowPlacement(h, &mut p) }.ok()?;
        let r = p.rcNormalPosition;
        Some((r.left, r.top, r.right - r.left, r.bottom - r.top))
    }

    /// Moves the window alone onto the Virtual Display Driver's monitor,
    /// turned on at a size it fits, and maximises it there.
    pub fn stage(id: u64) -> Result<super::Stage> {
        use windows::Win32::UI::WindowsAndMessaging::{IsZoomed, SW_MAXIMIZE};
        let h = hwnd(id);
        let win = describe(h).context("the window closed")?;
        let was_max = unsafe { IsZoomed(h) }.as_bool();
        let (x, y, w, hgt) = normal_place(h).unwrap_or((win.x, win.y, win.width as i32, win.height as i32));
        let (output, turn_off) = crate::virtual_display::turn_on(win.width, win.height)?;
        crate::monitors::lend(&output, true);
        // From here on, dropping the stage puts it all back.
        let stage = super::Stage { output: output.clone(), window: id, home: None, maximised: true, was: (x, y, w, hgt, was_max), turn_off };
        let mons = crate::monitors::list()?;
        let dest = mons.iter().find(|m| m.info.name == output).context("the virtual display went away")?;
        move_to(&win, dest)?;
        unsafe {
            let _ = ShowWindow(h, SW_MAXIMIZE);
        }
        tracing::info!("floating {:?} on virtual display {output} ({}x{})", win.title, dest.info.width, dest.info.height);
        Ok(stage)
    }

    /// Puts the window back where it was and turns the monitor off again.
    pub fn unstage(s: &super::Stage) {
        use windows::Win32::UI::WindowsAndMessaging::{SetWindowPos, SWP_NOACTIVATE, SWP_NOZORDER, SW_MAXIMIZE};
        let h = hwnd(s.window);
        if unsafe { IsWindow(Some(h)) }.as_bool() {
            let (x, y, w, hgt, was_max) = s.was;
            unsafe {
                let _ = ShowWindow(h, SW_RESTORE);
                let _ = SetWindowPos(h, None, x, y, w, hgt, SWP_NOZORDER | SWP_NOACTIVATE);
                if was_max {
                    let _ = ShowWindow(h, SW_MAXIMIZE);
                }
            }
        }
        if s.turn_off {
            if let Err(e) = crate::virtual_display::turn_off() {
                tracing::warn!("{e:#}");
            }
        }
        crate::monitors::lend(&s.output, false);
    }

    /// The virtual display a crash left on goes off (its windows move to the
    /// other monitors with it).
    pub fn remove_leftover_stages() {
        crate::virtual_display::turn_off_leftover();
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
