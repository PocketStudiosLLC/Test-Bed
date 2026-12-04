//! Float's virtual monitor by hand: puts window `0x<address>` (Hyprland's
//! client address, from `hyprctl clients`) alone on a virtual monitor for a
//! few seconds, then back.
//!
//!     cargo run -p ac-remote-host --example stage -- 0x55d1c3a0b2f0 [seconds]

fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt().with_env_filter("info").init();
    let mut args = std::env::args().skip(1);
    let id = u64::from_str_radix(args.next().unwrap_or_default().trim_start_matches("0x"), 16)?;
    let secs: u64 = args.next().and_then(|s| s.parse().ok()).unwrap_or(5);
    let stage = ac_remote_host::window::stage(id)?;
    let w = ac_remote_host::window::info(id);
    println!("on {}: {w:?}", stage.output);
    if let Some(w) = &w {
        println!("input target {:?}", w.target()?);
    }
    std::thread::sleep(std::time::Duration::from_secs(secs));
    drop(stage);
    println!("back: {:?}", ac_remote_host::window::info(id));
    Ok(())
}
