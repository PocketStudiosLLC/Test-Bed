//! Float end to end, on this PC: a host (this crate, on 127.0.0.1:47991, no
//! input injection) and a viewer connection, with throwaway identities in a
//! temporary folder. Floats a window, counts its frames beside the screen's,
//! then stops it. Usage: float_e2e [0xWINDOW] (the window in front if none).
//! Doesn't focus or type into anything.
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ac_remote::connection::{self, NetEvent, Outgoing};
use ac_remote::identity::{Identity, Role};
use ac_remote::proto::{ClientMsg, StreamSettings};
use ac_remote::trust::{AuthorizedClient, AuthorizedClients, KnownHost};

const ADDR: &str = "127.0.0.1:47991";

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let dir = std::env::temp_dir().join(format!("float-e2e-{}", std::process::id()));
    // Before anything reads them: this PC's own pairings stay untouched.
    unsafe {
        std::env::set_var("XDG_CONFIG_HOME", dir.join("config"));
        std::env::set_var("XDG_DATA_HOME", dir.join("data"));
    }
    let window = std::env::args().nth(1).map(|a| u64::from_str_radix(a.trim_start_matches("0x"), 16)).transpose()?;
    let client = Identity::load_or_create(Role::Client)?;
    let mut auth = AuthorizedClients::load()?;
    auth.upsert(AuthorizedClient { name: "e2e".into(), fingerprint: client.fingerprint.clone(), paired_at: 0 });
    auth.save()?;
    let cfg = ac_remote::config::HostConfig { listen: ADDR.into(), audio: false, notify_on_connect: false, ..Default::default() };
    let host = ac_remote_host::server::Host::new(cfg)?;
    let fingerprint = host.identity.fingerprint.clone();
    tokio::spawn(async move { host.serve().await });
    tokio::time::sleep(Duration::from_millis(300)).await;

    let known = KnownHost { name: "self".into(), address: ADDR.into(), fingerprint, paired_at: 0, last_seen: None, internet: false, link: None };
    let (screen, floated) = (Arc::new(AtomicU32::new(0)), Arc::new(AtomicU32::new(0)));
    let log = Arc::new(Mutex::new(Vec::<String>::new()));
    let (s, f, l) = (screen.clone(), floated.clone(), log.clone());
    let net = connection::spawn(known, StreamSettings::default(), "e2e".into(), move |ev| match ev {
        NetEvent::Frame { .. } => drop(s.fetch_add(1, Ordering::Relaxed)),
        NetEvent::FloatFrame { meta, .. } => {
            if f.fetch_add(1, Ordering::Relaxed) == 0 {
                l.lock().unwrap().push(format!("first float frame (keyframe {})", meta.keyframe));
            }
        }
        NetEvent::Connected { float_window, .. } => l.lock().unwrap().push(format!("connected, float_window {float_window}")),
        NetEvent::Floating { window, title, width, height } => l.lock().unwrap().push(format!("floating 0x{window:x} {title:?} {width}x{height}")),
        NetEvent::FloatEnded { window, text } => l.lock().unwrap().push(format!("float ended 0x{window:x}: {text}")),
        NetEvent::Fatal(t) | NetEvent::Disconnected { reason: t } => l.lock().unwrap().push(format!("connection: {t}")),
        _ => {}
    })?;
    let report = |what: &str| {
        for line in log.lock().unwrap().drain(..) {
            println!("  {line}");
        }
        println!("{what}: {} screen frames, {} float frames", screen.swap(0, Ordering::Relaxed), floated.swap(0, Ordering::Relaxed));
    };
    tokio::time::sleep(Duration::from_secs(2)).await;
    report("before float (2 s)");
    net.tx.send(Outgoing::Msg(ClientMsg::Float { window }))?;
    tokio::time::sleep(Duration::from_secs(3)).await;
    report("floating (3 s)");
    net.tx.send(Outgoing::Msg(ClientMsg::Unfloat))?;
    tokio::time::sleep(Duration::from_millis(500)).await;
    floated.store(0, Ordering::Relaxed);
    tokio::time::sleep(Duration::from_secs(2)).await;
    report("after unfloat (2 s)");
    net.tx.send(Outgoing::Msg(ClientMsg::Float { window: Some(0xdead) }))?;
    tokio::time::sleep(Duration::from_secs(1)).await;
    report("a window that doesn't exist");
    let _ = net.tx.send(Outgoing::Quit);
    tokio::time::sleep(Duration::from_millis(300)).await;
    let _ = std::fs::remove_dir_all(&dir);
    Ok(())
}
