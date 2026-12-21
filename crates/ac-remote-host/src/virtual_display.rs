//! Float's own monitor on Windows. Windows can't make a monitor without a
//! display driver, so Test Bed's installer offers the open-source Virtual
//! Display Driver (MIT, <https://github.com/VirtualDrivers/Virtual-Display-Driver>):
//! one virtual monitor, kept off the desktop. Float puts it on the desktop at
//! a size that fits the window, the window moves onto it, and it comes off
//! again when Float ends, so nothing is left for the pointer to wander onto.
//!
//! Turning the monitor on and off is ordinary display settings (no
//! administrator rights); installing the driver ([`install`]) needs them, so
//! the installer runs `test-bed-share display install` elevated.

use anyhow::{bail, Context, Result};
use windows::core::PCWSTR;
use windows::Win32::Graphics::Gdi::{
    ChangeDisplaySettingsExW, EnumDisplayDevicesW, EnumDisplaySettingsW, CDS_NORESET, CDS_TYPE, CDS_UPDATEREGISTRY, DEVMODEW, DISPLAY_DEVICEW,
    DISPLAY_DEVICE_ATTACHED_TO_DESKTOP, DISP_CHANGE_SUCCESSFUL, DM_PELSHEIGHT, DM_PELSWIDTH, DM_POSITION, ENUM_DISPLAY_SETTINGS_MODE,
};

/// The driver's hardware ID (its INF's `Root\MttVDD`).
const HARDWARE_ID: &str = r"Root\MttVDD";
/// Where the driver reads `vdd_settings.xml` from.
const DRIVER_DIR: &str = r"C:\VirtualDisplayDriver";
/// In [`DRIVER_DIR`] when Test Bed installed it (its uninstaller removes it
/// then, and leaves one installed by hand alone).
const OURS: &str = "installed-by-test-bed";

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn text(buf: &[u16]) -> String {
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..end])
}

/// The adapter output the driver made, and whether it's on the desktop.
#[derive(Debug, Clone)]
pub struct Output {
    /// `\\.\DISPLAY7`.
    pub device: String,
    pub attached: bool,
}

impl Output {
    /// As [`crate::monitors::list`] names it (`DISPLAY7`).
    pub fn name(&self) -> String {
        self.device.trim_start_matches(r"\\.\").to_string()
    }
}

/// Is this display device (and the monitor on it) the driver's?
fn is_ours(adapter_string: &str, adapter_id: &str, monitor_id: &str) -> bool {
    adapter_string.eq_ignore_ascii_case("Virtual Display Driver")
        || adapter_id.to_ascii_uppercase().contains("MTTVDD")
        // Its EDID: manufacturer MTT, product 1337.
        || monitor_id.to_ascii_uppercase().contains(r"\MTT1337")
}

/// The driver's monitor, if it's installed.
pub fn find() -> Option<Output> {
    for i in 0.. {
        let mut d = DISPLAY_DEVICEW { cb: std::mem::size_of::<DISPLAY_DEVICEW>() as u32, ..Default::default() };
        if !unsafe { EnumDisplayDevicesW(PCWSTR::null(), i, &mut d, 0) }.as_bool() {
            return None;
        }
        let device = text(&d.DeviceName);
        let mut m = DISPLAY_DEVICEW { cb: std::mem::size_of::<DISPLAY_DEVICEW>() as u32, ..Default::default() };
        let name = wide(&device);
        let monitor_id = if unsafe { EnumDisplayDevicesW(PCWSTR(name.as_ptr()), 0, &mut m, 0) }.as_bool() { text(&m.DeviceID) } else { String::new() };
        if is_ours(&text(&d.DeviceString), &text(&d.DeviceID), &monitor_id) {
            let attached = d.StateFlags.contains(DISPLAY_DEVICE_ATTACHED_TO_DESKTOP);
            return Some(Output { device, attached });
        }
    }
    None
}

/// The modes the driver offers, `(width, height)`.
fn modes(device: &str) -> Vec<(u32, u32)> {
    let name = wide(device);
    let mut out = Vec::new();
    for i in 0.. {
        let mut dm = DEVMODEW { dmSize: std::mem::size_of::<DEVMODEW>() as u16, ..Default::default() };
        if !unsafe { EnumDisplaySettingsW(PCWSTR(name.as_ptr()), ENUM_DISPLAY_SETTINGS_MODE(i), &mut dm) }.as_bool() {
            break;
        }
        let m = (dm.dmPelsWidth, dm.dmPelsHeight);
        if !out.contains(&m) {
            out.push(m);
        }
    }
    out
}

/// The smallest mode the window fits in; the largest when none is big enough.
fn mode_for(modes: &[(u32, u32)], w: u32, h: u32) -> Option<(u32, u32)> {
    let area = |m: &&(u32, u32)| m.0 as u64 * m.1 as u64;
    modes.iter().filter(|m| m.0 >= w && m.1 >= h).min_by_key(area).or_else(|| modes.iter().max_by_key(area)).copied()
}

/// Sets `device`'s place and size on the desktop (a size of 0 takes it off).
fn place(device: &str, x: i32, y: i32, w: u32, h: u32) -> Result<()> {
    let name = wide(device);
    let mut dm = DEVMODEW { dmSize: std::mem::size_of::<DEVMODEW>() as u16, ..Default::default() };
    dm.dmFields = DM_POSITION | DM_PELSWIDTH | DM_PELSHEIGHT;
    dm.dmPelsWidth = w;
    dm.dmPelsHeight = h;
    dm.Anonymous1.Anonymous2.dmPosition.x = x;
    dm.Anonymous1.Anonymous2.dmPosition.y = y;
    let r = unsafe { ChangeDisplaySettingsExW(PCWSTR(name.as_ptr()), Some(&dm), None, CDS_UPDATEREGISTRY | CDS_NORESET, None) };
    if r != DISP_CHANGE_SUCCESSFUL {
        bail!("Windows refused the display change ({})", r.0);
    }
    // Apply what was staged.
    let r = unsafe { ChangeDisplaySettingsExW(PCWSTR::null(), None, None, CDS_TYPE(0), None) };
    if r != DISP_CHANGE_SUCCESSFUL {
        bail!("Windows didn't apply the display change ({})", r.0);
    }
    Ok(())
}

/// Marks that Float turned the monitor on, so a crash doesn't leave it on.
fn marker() -> std::path::PathBuf {
    ac_remote::paths::data_dir().join("float_display_on")
}

/// Puts the monitor on the desktop, right of the others, at a size that fits
/// a `w`×`h` window. Says its name and whether it was off before (and so is
/// to go off again after).
pub fn turn_on(w: u32, h: u32) -> Result<(String, bool)> {
    let out = find().context("the virtual display isn't installed (reinstall Test Bed and tick \"Virtual display for Float\")")?;
    if out.attached {
        // Someone uses it as a monitor of their own: borrow it as it is.
        return Ok((out.name(), false));
    }
    let (mw, mh) = mode_for(&modes(&out.device), w, h).context("the virtual display offers no sizes")?;
    let mons = crate::monitors::list()?;
    let x = mons.iter().map(|m| m.info.x + m.info.width as i32).max().unwrap_or(0);
    let y = mons.iter().map(|m| m.info.y).min().unwrap_or(0).max(0);
    let _ = std::fs::write(marker(), &out.device);
    place(&out.device, x, y, mw, mh).context("turning on the virtual display")?;
    // It shows up a moment later.
    let name = out.name();
    for _ in 0..50 {
        if crate::monitors::list().is_ok_and(|l| l.iter().any(|m| m.info.name == name)) {
            return Ok((name, true));
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    let _ = turn_off();
    bail!("the virtual display didn't come on")
}

/// Takes the monitor off the desktop again.
pub fn turn_off() -> Result<()> {
    let _ = std::fs::remove_file(marker());
    let Some(out) = find() else { return Ok(()) };
    if out.attached {
        place(&out.device, 0, 0, 0, 0).context("turning off the virtual display")?;
    }
    Ok(())
}

/// After a crash: the monitor Float turned on goes off.
pub fn turn_off_leftover() {
    if marker().exists() {
        match turn_off() {
            Ok(()) => tracing::info!("turned off the virtual display a floated window had"),
            Err(e) => tracing::warn!("turning off the leftover virtual display: {e:#}"),
        }
    }
}

// ---- Installing (as administrator) ----------------------------------------

use windows::Win32::Devices::DeviceAndDriverInstallation::{
    DiInstallDriverW, SetupDiCallClassInstaller, SetupDiCreateDeviceInfoList, SetupDiCreateDeviceInfoW, SetupDiDestroyDeviceInfoList,
    SetupDiEnumDeviceInfo, SetupDiGetClassDevsW, SetupDiGetDeviceRegistryPropertyW, SetupDiSetDeviceRegistryPropertyW,
    UpdateDriverForPlugAndPlayDevicesW, DICD_GENERATE_ID, DIF_REGISTERDEVICE, DIF_REMOVE, GUID_DEVCLASS_DISPLAY, HDEVINFO, INSTALLFLAG_FORCE, SPDRP_HARDWAREID, SP_DEVINFO_DATA,
};

/// Frees a device list when done.
struct DevList(HDEVINFO);

impl Drop for DevList {
    fn drop(&mut self) {
        let _ = unsafe { SetupDiDestroyDeviceInfoList(self.0) };
    }
}

/// The driver's devices, present or not.
fn our_devices() -> Result<(DevList, Vec<SP_DEVINFO_DATA>)> {
    let flags = Default::default();
    let set = DevList(unsafe { SetupDiGetClassDevsW(Some(&GUID_DEVCLASS_DISPLAY), PCWSTR::null(), None, flags) }.context("listing display devices")?);
    let mut found = Vec::new();
    for i in 0.. {
        let mut data = SP_DEVINFO_DATA { cbSize: std::mem::size_of::<SP_DEVINFO_DATA>() as u32, ..Default::default() };
        if unsafe { SetupDiEnumDeviceInfo(set.0, i, &mut data) }.is_err() {
            break;
        }
        let mut buf = [0u8; 2048];
        if unsafe { SetupDiGetDeviceRegistryPropertyW(set.0, &data, SPDRP_HARDWAREID, None, Some(&mut buf), None) }.is_err() {
            continue;
        }
        let units: Vec<u16> = buf.as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes(*c)).collect();
        let ids = String::from_utf16_lossy(&units);
        if ids.split('\0').any(|id| id.eq_ignore_ascii_case(HARDWARE_ID)) {
            found.push(data);
        }
    }
    Ok((set, found))
}

/// Installs the driver from `dir` (its `MttVDD.inf` and the files beside it,
/// with Test Bed's `vdd_settings.xml`), makes its device, and turns the
/// monitor it brings off again. Needs administrator rights.
pub fn install(dir: &std::path::Path) -> Result<()> {
    let inf_src = dir.join("MttVDD.inf");
    anyhow::ensure!(inf_src.exists(), "{} not found", inf_src.display());
    // The driver reads its settings from here.
    std::fs::create_dir_all(DRIVER_DIR).with_context(|| format!("making {DRIVER_DIR}"))?;
    for e in std::fs::read_dir(dir).with_context(|| format!("reading {}", dir.display()))? {
        let p = e?.path();
        if p.is_file() {
            let to = std::path::Path::new(DRIVER_DIR).join(p.file_name().unwrap());
            std::fs::copy(&p, &to).with_context(|| format!("copying {} to {}", p.display(), to.display()))?;
        }
    }
    let _ = std::fs::write(std::path::Path::new(DRIVER_DIR).join(OURS), "");
    let inf = wide(&std::path::Path::new(DRIVER_DIR).join("MttVDD.inf").display().to_string());
    let hwid = wide(HARDWARE_ID);

    let (_, existing) = our_devices()?;
    if existing.is_empty() {
        // A root device for the driver to bind to (what `devcon install` does).
        let set = DevList(unsafe { SetupDiCreateDeviceInfoList(Some(&GUID_DEVCLASS_DISPLAY), None) }.context("making a device list")?);
        let mut data = SP_DEVINFO_DATA { cbSize: std::mem::size_of::<SP_DEVINFO_DATA>() as u32, ..Default::default() };
        let class = wide("Display");
        unsafe { SetupDiCreateDeviceInfoW(set.0, PCWSTR(class.as_ptr()), &GUID_DEVCLASS_DISPLAY, PCWSTR::null(), None, DICD_GENERATE_ID, Some(&mut data)) }
            .context("making the virtual display's device")?;
        // The hardware ID list: the ID, then an empty string.
        let ids: Vec<u8> = HARDWARE_ID.encode_utf16().chain([0, 0]).flat_map(|c| c.to_le_bytes()).collect();
        unsafe { SetupDiSetDeviceRegistryPropertyW(set.0, &mut data, SPDRP_HARDWAREID, Some(&ids)) }.context("naming the virtual display's device")?;
        unsafe { SetupDiCallClassInstaller(DIF_REGISTERDEVICE, set.0, Some(&data)) }.context("registering the virtual display's device")?;
    }
    let mut reboot = windows::core::BOOL(0);
    if let Err(e) = unsafe { UpdateDriverForPlugAndPlayDevicesW(None, PCWSTR(hwid.as_ptr()), PCWSTR(inf.as_ptr()), INSTALLFLAG_FORCE, Some(&mut reboot)) } {
        // Not bound yet: put it in the driver store, for when the device shows.
        let mut r = windows::core::BOOL(0);
        unsafe { DiInstallDriverW(None, PCWSTR(inf.as_ptr()), Default::default(), Some(&mut r)) }.with_context(|| format!("installing the driver ({e})"))?;
    }
    // A new monitor joins the desktop: Float turns it on when it's needed.
    for _ in 0..100 {
        if let Some(out) = find() {
            if out.attached {
                place(&out.device, 0, 0, 0, 0).context("turning off the new virtual display")?;
            }
            return Ok(());
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    if reboot.as_bool() {
        bail!("installed: restart Windows to finish");
    }
    bail!("the driver installed, but its display didn't appear")
}

/// Removes the driver's device. Needs administrator rights.
pub fn remove() -> Result<()> {
    let (set, devices) = our_devices()?;
    for d in &devices {
        unsafe { SetupDiCallClassInstaller(DIF_REMOVE, set.0, Some(d)) }.context("removing the virtual display")?;
    }
    let _ = std::fs::remove_file(marker());
    let _ = std::fs::remove_file(std::path::Path::new(DRIVER_DIR).join(OURS));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picks_the_smallest_mode_the_window_fits() {
        let m = [(1920, 1080), (1280, 800), (2560, 1440), (1280, 720)];
        assert_eq!(mode_for(&m, 1200, 760), Some((1280, 800)));
        assert_eq!(mode_for(&m, 1000, 700), Some((1280, 720)));
        assert_eq!(mode_for(&m, 4000, 3000), Some((2560, 1440)));
        assert_eq!(mode_for(&[], 10, 10), None);
    }

    #[test]
    fn knows_its_display() {
        assert!(is_ours("Virtual Display Driver", "", ""));
        assert!(is_ours("x", r"ROOT\MttVDD", ""));
        assert!(is_ours("x", "", r"MONITOR\MTT1337\{4d36e96e}"));
        assert!(!is_ours("NVIDIA GeForce", r"PCI\VEN_10DE", r"MONITOR\DEL4321"));
    }
}
