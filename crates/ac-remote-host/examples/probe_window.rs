//! Capture one window (Float) for a few seconds and print what arrives:
//! `probe_window [0xADDRESS]`, the window in front if none is given.
use std::time::{Duration, Instant};

use ac_remote_host::capture::SlotState;
use ac_remote_host::capture_window::WindowCapturer;

fn main() -> anyhow::Result<()> {
    let w = match std::env::args().nth(1) {
        Some(a) => ac_remote_host::window::info(u64::from_str_radix(a.trim_start_matches("0x"), 16)?).ok_or_else(|| anyhow::anyhow!("no window {a}"))?,
        None => ac_remote_host::window::foreground()?,
    };
    println!("{w:?}\ninput target: {:?}", w.target()?);
    let mut cap = WindowCapturer::open(w.id)?;
    let mut cur = 0;
    cap.request(cur, false)?;
    let start = Instant::now();
    let (mut frames, mut failed) = (0, 0);
    while start.elapsed() < Duration::from_secs(3) {
        cap.poll(Duration::from_millis(50))?;
        match cap.slot_state(cur) {
            SlotState::Ready => {
                let f = cap.ready(cur).unwrap();
                if frames == 0 {
                    println!("first frame after {:?}: {}x{} stride {} ({:?})", start.elapsed(), f.info.width, f.info.height, f.info.stride, f.info.pixel());
                }
                frames += 1;
                cur = 1 - cur;
                cap.request(cur, false)?;
            }
            SlotState::Failed => {
                failed += 1;
                std::thread::sleep(Duration::from_millis(20));
                cap.request(cur, false)?;
            }
            _ => {}
        }
    }
    println!("{frames} frames, {failed} failed captures in 3 s");
    Ok(())
}
