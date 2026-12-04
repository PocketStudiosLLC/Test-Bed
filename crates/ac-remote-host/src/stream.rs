//! The capture → encode thread for one client session.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{bail, Result};
use ac_remote::config::HostConfig;
use ac_remote::proto::StreamSettings;

use crate::capture::{Capturer, SlotState};
use crate::encoder::{self, Encoder, Params};
use crate::input::Target;
use crate::monitors;

/// Re-send the last frame this often when the screen is static, so a lost
/// final frame can't leave the client stale.
const KEEPALIVE: Duration = Duration::from_secs(1);

#[derive(Default)]
pub struct StreamControl {
    pub stop: AtomicBool,
    pub keyframe: AtomicBool,
    pub settings: Mutex<Option<StreamSettings>>,
    /// Sharp text ([`ClientMsg::SharpText`](ac_remote::proto::ClientMsg::SharpText)):
    /// read every frame, so a change restarts the encoder.
    pub sharp: AtomicBool,
}

pub enum StreamEvent {
    /// Stream (re)started with this geometry.
    Info { monitor: String, width: u32, height: u32, fps: u32, target: Target },
    Frame { data: Vec<u8>, keyframe: bool, capture_us: u64, host_us: u32 },
    /// The streamed monitor or floated window moved, was resized, or the
    /// layout around it changed: input lands here now.
    Moved(Target),
    Error(String),
}

/// How often the streamed monitor's place in the layout is looked up.
const LAYOUT_CHECK: Duration = Duration::from_secs(1);

/// Effective settings: client request over host config.
#[derive(Debug, Clone, PartialEq)]
struct Effective {
    monitor: Option<String>,
    max_height: Option<u32>,
    fps: u32,
    bitrate_kbps: u32,
    show_cursor: bool,
    sharp: bool,
}

fn effective(cfg: &HostConfig, s: &StreamSettings, sharp: bool, on_cpu: bool) -> Effective {
    let mut fps = s.fps.unwrap_or(cfg.fps).clamp(10, 240);
    let mut max_height = s.max_height.or_else(|| ac_remote::config::parse_resolution(&cfg.resolution).ok().flatten());
    if sharp {
        fps = fps.min(encoder::SHARP_MAX_FPS);
    }
    if on_cpu {
        // The processor's cap, so the PC doesn't run hot.
        let (h, f) = if sharp {
            (encoder::SHARP_CPU_MAX_HEIGHT, encoder::SHARP_CPU_MAX_FPS)
        } else {
            (encoder::CPU_MAX_HEIGHT, encoder::CPU_MAX_FPS)
        };
        max_height = Some(max_height.map_or(h, |m| m.min(h)));
        fps = fps.min(f);
    }
    Effective {
        monitor: s.monitor.clone().or_else(|| Some(cfg.monitor.clone())),
        max_height,
        fps,
        bitrate_kbps: s.bitrate_kbps.unwrap_or(cfg.bitrate_kbps).clamp(500, 200_000),
        show_cursor: s.show_cursor.unwrap_or(cfg.show_cursor_in_stream),
        sharp,
    }
}

pub fn spawn(cfg: HostConfig, settings: StreamSettings, ctrl: Arc<StreamControl>, tx: tokio::sync::mpsc::UnboundedSender<StreamEvent>) {
    std::thread::Builder::new()
        .name("share-stream".into())
        .spawn(move || {
            if let Err(e) = run(&cfg, settings, &ctrl, &tx) {
                tracing::error!("stream: {e:#}");
                let _ = tx.send(StreamEvent::Error(format!("{e:#}")));
            }
        })
        .expect("spawning stream thread");
}

fn run(cfg: &HostConfig, mut settings: StreamSettings, ctrl: &StreamControl, tx: &tokio::sync::mpsc::UnboundedSender<StreamEvent>) -> Result<()> {
    encoder::init();
    let continuous = std::env::var_os("RL_CONTINUOUS_CAPTURE").is_some();
    let mut cap = Capturer::connect()?;
    cap.continuous = continuous;
    let mut failures = 0u32;
    // Set once the only working encoder is x264: from then on the stream is
    // capped (720p at 30 fps; sharp text, 1080p at 15), so the processor
    // doesn't run hot.
    let mut on_cpu = false;
    let effective = |s: &StreamSettings, on_cpu: bool| effective(cfg, s, ctrl.sharp.load(Ordering::Relaxed), on_cpu);
    'outer: loop {
        let eff = effective(&settings, on_cpu);
        let mons = monitors::list()?;
        let Some(mon) = monitors::select(&mons, eff.monitor.as_deref()) else { bail!("no monitors found") };
        if eff.monitor.as_deref().is_some_and(|w| w != "auto" && !w.is_empty() && w != mon.info.name) {
            tracing::warn!("monitor {:?} not found, streaming {}", eff.monitor, mon.info.name);
        }
        let mut target = monitors::target(&mons, mon);
        let mut layout_checked = Instant::now();
        let name = mon.info.name.clone();
        if !cap.output_names().contains(&name) {
            cap = Capturer::connect()?; // output list changed
            cap.continuous = continuous;
        }
        let interval = Duration::from_secs_f64(1.0 / eff.fps as f64);
        let mut enc: Option<Encoder> = None;
        let mut cur = 0usize;
        let mut last_ready: Option<usize> = None;
        let mut dirty = false;
        let mut last_encode = Instant::now() - KEEPALIVE;
        cap.request(cur, &name, eff.show_cursor)?;
        tracing::info!(
            "streaming {name} (max {:?}p, {} fps, {} kbps{})",
            eff.max_height,
            eff.fps,
            eff.bitrate_kbps,
            if eff.sharp { ", sharp text" } else { "" }
        );

        loop {
            if ctrl.stop.load(Ordering::Relaxed) {
                return Ok(());
            }
            if let Some(s) = ctrl.settings.lock().unwrap().take() {
                if effective(&s, on_cpu) != eff {
                    settings = s;
                    continue 'outer;
                }
                settings = s;
            }
            if ctrl.sharp.load(Ordering::Relaxed) != eff.sharp {
                continue 'outer;
            }
            // Monitors come and go (Float's virtual one among them), which
            // changes the layout input is mapped across.
            if cfg!(unix) && layout_checked.elapsed() >= LAYOUT_CHECK {
                layout_checked = Instant::now();
                if let Ok(mons) = monitors::list() {
                    if let Some(m) = mons.iter().find(|m| m.info.name == name) {
                        let now = monitors::target(&mons, m);
                        if now != target {
                            target = now;
                            if tx.send(StreamEvent::Moved(target)).is_err() {
                                return Ok(());
                            }
                        }
                    }
                }
            }
            // Frame-rate cap with slack: a frame is encoded as soon as it
            // arrives unless it comes much sooner than the target interval, so
            // a 60 Hz monitor at 60 fps never waits.
            let min_gap = interval.mul_f32(0.8);
            let wait = if dirty { min_gap.saturating_sub(last_encode.elapsed()) } else { Duration::from_millis(50) };
            cap.poll(wait)?;

            match cap.slot_state(cur) {
                SlotState::Ready => {
                    failures = 0;
                    last_ready = Some(cur);
                    dirty = true;
                    cur = 1 - cur;
                    cap.request(cur, &name, eff.show_cursor)?;
                }
                SlotState::Failed => {
                    failures += 1;
                    if failures > 50 {
                        bail!("screen capture of {name} keeps failing");
                    }
                    if failures % 10 == 0 {
                        // Output may have been reconfigured; re-read layout.
                        std::thread::sleep(Duration::from_millis(100));
                        cap = Capturer::connect()?;
                        cap.continuous = continuous;
                        continue 'outer;
                    }
                    std::thread::sleep(Duration::from_millis(10));
                    cap.request(cur, &name, eff.show_cursor)?;
                }
                _ => {}
            }

            let want_key = ctrl.keyframe.load(Ordering::Relaxed);
            let due = dirty && last_encode.elapsed() >= min_gap;
            let idle = last_encode.elapsed() >= KEEPALIVE || (want_key && last_encode.elapsed() >= Duration::from_millis(30));
            let Some(slot) = last_ready else { continue };
            if !(due || idle) {
                continue;
            }
            let Some(f) = cap.ready(slot) else { continue };
            let (ow, oh) = encoder::output_size(f.info.width, f.info.height, eff.max_height);
            let params = Params {
                src_w: f.info.width,
                src_h: f.info.height,
                src_fmt: f.info.pixel(),
                out_w: ow,
                out_h: oh,
                fps: eff.fps,
                bitrate_kbps: eff.bitrate_kbps,
                sharp: eff.sharp,
            };
            let mut fresh = false;
            if enc.as_ref().map(|e| &e.params) != Some(&params) {
                let e = Encoder::new(params, &cfg.encoder)?;
                if e.kind.on_cpu() && !on_cpu {
                    on_cpu = true;
                    let capped = effective(&settings, true);
                    if capped != eff {
                        tracing::info!("encoding on the processor: capping the stream at {:?}p, {} fps", capped.max_height, capped.fps);
                        continue 'outer;
                    }
                }
                enc = Some(e);
                fresh = true;
                let _ = tx.send(StreamEvent::Info { monitor: name.clone(), width: ow, height: oh, fps: eff.fps, target });
            }
            let force_idr = ctrl.keyframe.swap(false, Ordering::Relaxed) || fresh;
            // A keepalive re-sends an old image: stamp it now so latency stats stay honest.
            let capture_us = if due { f.ready_us } else { ac_remote::clock::now_us() };
            // Measured from encode start so encode time doesn't eat into the interval.
            last_encode = Instant::now();
            let packets = enc.as_mut().unwrap().encode(f.data, f.info.stride as usize, f.y_invert, capture_us as i64, force_idr)?;
            dirty = false;
            let host_us = (ac_remote::clock::now_us().saturating_sub(capture_us)) as u32;
            for p in packets {
                if tx.send(StreamEvent::Frame { data: p.data, keyframe: p.keyframe, capture_us, host_us }).is_err() {
                    return Ok(()); // session gone
                }
            }
        }
    }
}

/// How often the floated window's place on the desktop is looked up.
const WINDOW_CHECK: Duration = Duration::from_millis(500);
/// Failed captures in a row before a window that never streamed gives up.
const WINDOW_FAILURES: u32 = 50;

/// Streams one window (Float) on a thread of its own, beside the monitor's.
/// `Info` carries the window's title as its `monitor`.
pub fn spawn_window(cfg: HostConfig, window: u64, ctrl: Arc<StreamControl>, tx: tokio::sync::mpsc::UnboundedSender<StreamEvent>) {
    std::thread::Builder::new()
        .name("share-float".into())
        .spawn(move || {
            if let Err(e) = run_window(&cfg, window, &ctrl, &tx) {
                tracing::info!("floated window: {e:#}");
                let _ = tx.send(StreamEvent::Error(format!("{e:#}")));
            }
        })
        .expect("spawning float thread");
}

fn run_window(cfg: &HostConfig, window: u64, ctrl: &StreamControl, tx: &tokio::sync::mpsc::UnboundedSender<StreamEvent>) -> Result<()> {
    use anyhow::Context;
    use crate::capture_window::WindowCapturer;

    encoder::init();
    let mut win = crate::window::info(window).context("the window closed")?;
    let mut target = win.target()?;
    let mut cap = WindowCapturer::open(window)?;
    // As for the monitor: a processor encoder gets a capped picture.
    let mut on_cpu = false;
    let eff_for = |sharp: bool, on_cpu: bool| effective(cfg, &StreamSettings::default(), sharp, on_cpu);
    let gap = |fps: u32| Duration::from_secs_f64(1.0 / fps as f64).mul_f32(0.8);
    let mut eff = eff_for(ctrl.sharp.load(Ordering::Relaxed), on_cpu);
    let mut min_gap = gap(eff.fps);
    let mut enc: Option<Encoder> = None;
    let mut cur = 0usize;
    let mut last_ready: Option<usize> = None;
    let mut streamed = false;
    let mut dirty = false;
    let mut failures = 0u32;
    let mut last_encode = Instant::now() - KEEPALIVE;
    let mut checked = Instant::now();
    let mut retry_at: Option<Instant> = None;
    cap.request(cur, eff.show_cursor)?;
    tracing::info!("floating window {:?}", win.title);
    loop {
        if ctrl.stop.load(Ordering::Relaxed) {
            return Ok(());
        }
        if checked.elapsed() >= WINDOW_CHECK {
            checked = Instant::now();
            let now = crate::window::info(window).context("the window closed")?;
            if (now.x, now.y, now.width, now.height) != (win.x, win.y, win.width, win.height) {
                target = now.target()?;
                if tx.send(StreamEvent::Moved(target)).is_err() {
                    return Ok(());
                }
            }
            win = now;
        }
        let sharp = ctrl.sharp.load(Ordering::Relaxed);
        if sharp != eff.sharp {
            // The encoder restarts below: its parameters changed.
            eff = eff_for(sharp, on_cpu);
            min_gap = gap(eff.fps);
        }
        let wait = if dirty { min_gap.saturating_sub(last_encode.elapsed()) } else { Duration::from_millis(50) };
        cap.poll(wait)?;
        if retry_at.is_some_and(|t| Instant::now() >= t) {
            retry_at = None;
            cap.request(cur, eff.show_cursor)?;
        }
        match cap.slot_state(cur) {
            SlotState::Ready => {
                failures = 0;
                streamed = true;
                last_ready = Some(cur);
                dirty = true;
                cur = 1 - cur;
                cap.request(cur, eff.show_cursor)?;
            }
            SlotState::Failed if retry_at.is_none() => {
                // A hidden or minimised window may not be captured for a
                // while; the last picture stays up meanwhile.
                failures += 1;
                if !streamed && failures > WINDOW_FAILURES {
                    bail!("{} can't be captured", win.title);
                }
                retry_at = Some(Instant::now() + Duration::from_millis(if failures > 5 { 250 } else { 20 }));
            }
            _ => {}
        }
        let want_key = ctrl.keyframe.load(Ordering::Relaxed);
        let due = dirty && last_encode.elapsed() >= min_gap;
        let idle = last_encode.elapsed() >= KEEPALIVE || (want_key && last_encode.elapsed() >= Duration::from_millis(30));
        let Some(slot) = last_ready else { continue };
        if !(due || idle) {
            continue;
        }
        let Some(f) = cap.ready(slot) else { continue };
        if f.info.width < 16 || f.info.height < 16 {
            continue;
        }
        let (ow, oh) = encoder::output_size(f.info.width, f.info.height, eff.max_height);
        let params = Params {
            src_w: f.info.width,
            src_h: f.info.height,
            src_fmt: f.info.pixel(),
            out_w: ow,
            out_h: oh,
            fps: eff.fps,
            bitrate_kbps: eff.bitrate_kbps,
            sharp: eff.sharp,
        };
        let mut fresh = false;
        if enc.as_ref().map(|e| &e.params) != Some(&params) {
            let e = Encoder::new(params, &cfg.encoder)?;
            if e.kind.on_cpu() && !on_cpu {
                on_cpu = true;
                let capped = eff_for(eff.sharp, true);
                if capped != eff {
                    eff = capped;
                    min_gap = gap(eff.fps);
                    continue;
                }
            }
            enc = Some(e);
            fresh = true;
            let _ = tx.send(StreamEvent::Info { monitor: win.title.clone(), width: ow, height: oh, fps: eff.fps, target });
        }
        let force_idr = ctrl.keyframe.swap(false, Ordering::Relaxed) || fresh;
        let capture_us = if due { f.ready_us } else { ac_remote::clock::now_us() };
        last_encode = Instant::now();
        let packets = enc.as_mut().unwrap().encode(f.data, f.info.stride as usize, f.y_invert, capture_us as i64, force_idr)?;
        dirty = false;
        let host_us = (ac_remote::clock::now_us().saturating_sub(capture_us)) as u32;
        for p in packets {
            if tx.send(StreamEvent::Frame { data: p.data, keyframe: p.keyframe, capture_us, host_us }).is_err() {
                return Ok(());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sharp_caps() {
        let cfg = HostConfig::default();
        let s = StreamSettings::default();
        let plain = effective(&cfg, &s, false, false);
        assert_eq!((plain.fps, plain.max_height, plain.sharp), (60, None, false));
        let sharp = effective(&cfg, &s, true, false);
        assert_eq!((sharp.fps, sharp.max_height, sharp.bitrate_kbps), (encoder::SHARP_MAX_FPS, None, plain.bitrate_kbps));
        let cpu = effective(&cfg, &s, false, true);
        assert_eq!((cpu.fps, cpu.max_height), (encoder::CPU_MAX_FPS, Some(encoder::CPU_MAX_HEIGHT)));
        let sharp_cpu = effective(&cfg, &s, true, true);
        assert_eq!((sharp_cpu.fps, sharp_cpu.max_height), (encoder::SHARP_CPU_MAX_FPS, Some(encoder::SHARP_CPU_MAX_HEIGHT)));
        // A lower asked-for rate or height stays.
        let low = StreamSettings { fps: Some(20), max_height: Some(720), ..Default::default() };
        let e = effective(&cfg, &low, true, true);
        assert_eq!((e.fps, e.max_height), (15, Some(720)));
        assert_eq!(effective(&cfg, &low, true, false).fps, 20);
    }
}
