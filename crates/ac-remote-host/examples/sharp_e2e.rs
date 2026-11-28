//! Sharp text end to end, on this PC: a host (this crate, on 127.0.0.1:47992,
//! no input injection) and a viewer connection, with throwaway identities in
//! a temporary folder. Streams the screen with Sharp text off, on, then off
//! again, and prints the stream's frame rate and each restart's keyframe size
//! (sharp text's larger rate buffer lets the first picture be much bigger,
//! so its text is legible at once). Doesn't focus or type into anything.
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ac_remote::connection::{self, NetEvent, Outgoing};
use ac_remote::identity::{Identity, Role};
use ac_remote::proto::{ClientMsg, StreamSettings};
use ac_remote::trust::{AuthorizedClient, AuthorizedClients, KnownHost};

const ADDR: &str = "127.0.0.1:47992";

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt().with_env_filter("ac_remote_host=info").init();
    let dir = std::env::temp_dir().join(format!("sharp-e2e-{}", std::process::id()));
    // Before anything reads them: this PC's own pairings stay untouched.
    unsafe {
        std::env::set_var("XDG_CONFIG_HOME", dir.join("config"));
        std::env::set_var("XDG_DATA_HOME", dir.join("data"));
    }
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
    let log = Arc::new(Mutex::new(Vec::<String>::new()));
    let l = log.clone();
    // The next keyframe after a (re)start is the one measured.
    let want_key = Arc::new(Mutex::new(true));
    let k = want_key.clone();
    let net = connection::spawn(known, StreamSettings::default(), "e2e".into(), move |ev| match ev {
        NetEvent::Connected { sharp_text, .. } => l.lock().unwrap().push(format!("connected, sharp_text {sharp_text}")),
        NetEvent::Stream { width, height, fps, .. } => {
            *k.lock().unwrap() = true;
            l.lock().unwrap().push(format!("stream {width}x{height} @ {fps} fps"));
        }
        NetEvent::Frame { meta, data } if meta.keyframe => {
            let mut k = k.lock().unwrap();
            if *k {
                *k = false;
                l.lock().unwrap().push(format!("keyframe {} KB", data.len() / 1024));
            }
        }
        NetEvent::Fatal(t) | NetEvent::Disconnected { reason: t } => l.lock().unwrap().push(format!("connection: {t}")),
        _ => {}
    })?;
    let report = |what: &str| {
        println!("{what}:");
        for line in log.lock().unwrap().drain(..) {
            println!("  {line}");
        }
    };
    tokio::time::sleep(Duration::from_secs(2)).await;
    report("sharp text off");
    for on in [true, false] {
        *want_key.lock().unwrap() = true;
        net.tx.send(Outgoing::Msg(ClientMsg::SharpText { on }))?;
        tokio::time::sleep(Duration::from_secs(2)).await;
        report(if on { "sharp text on" } else { "sharp text off again" });
    }
    let _ = net.tx.send(Outgoing::Quit);
    tokio::time::sleep(Duration::from_millis(300)).await;
    let _ = std::fs::remove_dir_all(&dir);
    Ok(())
}
