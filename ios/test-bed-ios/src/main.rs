//! `test-bed-ios`: Test Bed's iPhone helper.
//!
//! Signs apps (.ipa or .app) with a free Apple ID and installs them on an
//! iPhone through usbmuxd. Apple's free signing lasts 7 days, so every app it
//! installs is remembered (with a copy of the original package) and
//! `refresh` signs and installs it again before it expires.
//!
//! The Apple sign-in, signing and installing come from Plume Impactor
//! (`third_party/`); this file is Test Bed's front end to them.

mod store;

use std::io::Write;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, anyhow, bail};
use clap::{Parser, Subcommand};
use idevice::IdeviceService;
use idevice::installation_proxy::InstallationProxyClient;
use idevice::lockdown::LockdownClient;
use idevice::usbmuxd::{Connection, UsbmuxdAddr, UsbmuxdConnection};
use plume_core::{AnisetteConfiguration, CertificateIdentity, auth::Account, developer::DeveloperSession};
use plume_store::AccountStore;
use plume_utils::{Bundle, Device, Package, PlistInfoTrait, Signer, SignerMode, SignerOptions};
use serde::Serialize;

use store::{InstalledApp, Installs};

#[derive(Debug, Parser)]
#[command(
    name = "test-bed-ios",
    version,
    about = "Test Bed's iPhone helper: sign apps with a free Apple ID and install them",
    disable_help_subcommand = true,
    arg_required_else_help = true
)]
struct Cli {
    /// Print machine-readable JSON (for Test Bed)
    #[arg(long, global = true)]
    json: bool,
    #[command(subcommand)]
    command: Cmd,
}

#[derive(Debug, Subcommand)]
enum Cmd {
    /// List iPhones connected over USB (or Wi-Fi, when usbmuxd sees them)
    Devices,
    /// Pair this PC with the iPhone (tap Trust on the phone when it asks)
    Pair {
        #[arg(long)]
        udid: Option<String>,
    },
    /// Sign in with an Apple ID (a free one is enough)
    Login {
        #[arg(short, long, value_name = "EMAIL")]
        username: Option<String>,
        /// For Test Bed's window: read the email, password and code as lines on
        /// stdin, and ask for the code with a JSON line {"need":"code"} on stdout
        #[arg(long)]
        gui: bool,
    },
    /// Forget the signed-in Apple ID
    Logout,
    /// Show the signed-in Apple ID and its team
    Account,
    /// Sign an app with your Apple ID and install it on the iPhone
    Install {
        /// The .ipa file or .app folder
        path: PathBuf,
        #[arg(long)]
        udid: Option<String>,
        /// Don't keep a copy for `refresh` (it then expires after 7 days)
        #[arg(long)]
        no_refresh: bool,
    },
    /// List the apps installed on the iPhone (yours, not Apple's)
    Apps {
        #[arg(long)]
        udid: Option<String>,
    },
    /// Uninstall an app by its bundle id
    Uninstall {
        bundle_id: String,
        #[arg(long)]
        udid: Option<String>,
    },
    /// Show the apps Test Bed installed and when their signing runs out
    Status,
    /// Sign and install again the apps that run out within DAYS days
    Refresh {
        #[arg(long)]
        udid: Option<String>,
        /// Refresh apps with less than this many days left (default 2)
        #[arg(long, default_value_t = 2.0)]
        days: f64,
        /// Refresh every app, however long it has left
        #[arg(long)]
        all: bool,
        /// Exit quietly when no iPhone is connected (for the timer)
        #[arg(long)]
        if_connected: bool,
    },
}

#[tokio::main]
async fn main() {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("warn,test_bed_ios=info"))
        .format_timestamp(None)
        .init();
    let _ = rustls::crypto::ring::default_provider().install_default();
    let cli = Cli::parse();
    let json = cli.json;
    if let Err(e) = run(cli).await {
        if json {
            println!("{}", serde_json::json!({ "ok": false, "error": format!("{e:#}") }));
        } else {
            eprintln!("error: {e:#}");
        }
        std::process::exit(1);
    }
}

async fn run(cli: Cli) -> Result<()> {
    let json = cli.json;
    match cli.command {
        Cmd::Devices => devices(json).await,
        Cmd::Pair { udid } => {
            let dev = pick_device(udid).await?;
            eprintln!("Pairing with {}: unlock the iPhone and tap Trust if it asks…", dev.name);
            // The iPhone answers "pending" until Trust is tapped.
            let mut tries = 0;
            loop {
                match dev.pair().await {
                    Ok(()) => break,
                    Err(e) if e.to_string().contains("Pending") && tries < 60 => {
                        tries += 1;
                        tokio::time::sleep(std::time::Duration::from_secs(2)).await;
                    }
                    Err(e) => {
                        return Err(anyhow!("pairing failed: {e}. Unlock the iPhone, tap Trust, and try again"));
                    }
                }
            }
            done(json, &format!("Paired with {} ({})", dev.name, dev.udid))
        }
        Cmd::Login { username, gui } => login(username, gui).await,
        Cmd::Logout => {
            let mut s = accounts().await?;
            let email = s.selected_account().ok_or_else(|| anyhow!("not signed in"))?.email().clone();
            s.accounts_remove(&email).await?;
            done(json, &format!("Signed out {email}"))
        }
        Cmd::Account => {
            let s = accounts().await?;
            match s.selected_account() {
                Some(a) if json => {
                    println!("{}", serde_json::json!({"ok": true, "email": a.email(), "team": a.team_id()}));
                }
                Some(a) => println!("{} (team {})", a.email(), a.team_id()),
                None if json => println!("{}", serde_json::json!({"ok": true, "email": null})),
                None => println!("Not signed in. Run: test-bed-ios login"),
            }
            Ok(())
        }
        Cmd::Install { path, udid, no_refresh } => {
            let dev = pick_device(udid).await?;
            let app = install(&dev, &path, !no_refresh).await?;
            if json {
                println!("{}", serde_json::json!({"ok": true, "app": app}));
            } else {
                println!(
                    "Installed {} ({}) on {}. Signing runs out {} ({}).",
                    app.name,
                    app.bundle_id,
                    dev.name,
                    app.expires.format("%a %d %b %H:%M"),
                    days_left_text(&app)
                );
                if !no_refresh {
                    println!("Run `test-bed-ios refresh` with the iPhone connected before then.");
                }
            }
            Ok(())
        }
        Cmd::Apps { udid } => apps(json, udid).await,
        Cmd::Uninstall { bundle_id, udid } => {
            let dev = pick_device(udid).await?;
            let provider = provider(&dev, "test-bed-uninstall")?;
            let mut ic = InstallationProxyClient::connect(&provider).await?;
            ic.uninstall(&bundle_id, None).await.context("uninstall failed")?;
            let mut db = Installs::load()?;
            db.remove(&dev.udid, &bundle_id);
            db.save()?;
            done(json, &format!("Uninstalled {bundle_id}"))
        }
        Cmd::Status => {
            let db = Installs::load()?;
            if json {
                println!("{}", serde_json::json!({"ok": true, "apps": db.apps}));
            } else if db.apps.is_empty() {
                println!("Test Bed hasn't installed any iPhone apps yet.");
            } else {
                for a in &db.apps {
                    println!(
                        "{:<28} {:<44} {:<16} {}",
                        a.name,
                        a.bundle_id,
                        a.device_name,
                        days_left_text(a)
                    );
                }
            }
            Ok(())
        }
        Cmd::Refresh { udid, days, all, if_connected } => {
            if if_connected {
                let connected = match UsbmuxdConnection::default().await {
                    Ok(mut m) => m.get_devices().await.map(|d| !d.is_empty()).unwrap_or(false),
                    Err(_) => false,
                };
                let due = Installs::load()?.apps.iter().any(|a| {
                    a.expires < chrono::Utc::now() + chrono::Duration::seconds((days * 86400.0) as i64)
                });
                if !connected || !due {
                    return Ok(());
                }
            }
            refresh(json, udid, days, all).await
        }
    }
}

fn done(json: bool, msg: &str) -> Result<()> {
    if json {
        println!("{}", serde_json::json!({"ok": true, "message": msg}));
    } else {
        println!("{msg}");
    }
    Ok(())
}

fn days_left_text(a: &InstalledApp) -> String {
    let left = a.expires - chrono::Utc::now();
    if left.num_seconds() <= 0 {
        "expired: run refresh".into()
    } else if left.num_hours() < 48 {
        format!("{} h left", left.num_hours())
    } else {
        format!("{} days left", left.num_days())
    }
}

// ---------------------------------------------------------------- devices

#[derive(Serialize)]
struct DeviceInfo {
    udid: String,
    name: String,
    connection: &'static str,
    product_type: Option<String>,
    ios_version: Option<String>,
    paired: bool,
}

async fn devices(json: bool) -> Result<()> {
    let mut mux = usbmuxd().await?;
    let mut out = Vec::new();
    for d in mux.get_devices().await? {
        let connection = match d.connection_type {
            Connection::Usb => "usb",
            Connection::Network(_) => "wifi",
            Connection::Unknown(_) => "unknown",
        };
        let p = d.to_provider(UsbmuxdAddr::from_env_var().unwrap_or_default(), "test-bed-info");
        // Lockdown answers a few values before pairing; the rest needs a pairing.
        let (mut name, mut product_type, mut ios_version, mut paired) = (String::new(), None, None, false);
        if let Ok(mut lc) = LockdownClient::connect(&p).await {
            let get = |v: Option<plist::Value>| v.and_then(|v| v.as_string().map(str::to_owned));
            product_type = get(lc.get_value(Some("ProductType"), None).await.ok());
            ios_version = get(lc.get_value(Some("ProductVersion"), None).await.ok());
            if let Ok(pf) = mux.get_pair_record(&d.udid).await {
                if lc.start_session(&pf).await.is_ok() {
                    paired = true;
                    name = get(lc.get_value(Some("DeviceName"), None).await.ok()).unwrap_or_default();
                }
            }
        }
        if name.is_empty() {
            name = product_type.clone().unwrap_or_else(|| "iPhone".into());
        }
        out.push(DeviceInfo { udid: d.udid.clone(), name, connection, product_type, ios_version, paired });
    }
    if json {
        println!("{}", serde_json::json!({"ok": true, "devices": out}));
    } else if out.is_empty() {
        println!("No iPhone found. Plug it in with a cable, unlock it, and check that usbmuxd runs.");
    } else {
        for d in out {
            println!(
                "{}  {:<20} {:<5} {} iOS {}{}",
                d.udid,
                d.name,
                d.connection,
                d.product_type.as_deref().unwrap_or("?"),
                d.ios_version.as_deref().unwrap_or("?"),
                if d.paired { "" } else { "  (not paired: run test-bed-ios pair)" }
            );
        }
    }
    Ok(())
}

async fn usbmuxd() -> Result<UsbmuxdConnection> {
    UsbmuxdConnection::default().await.map_err(|e| {
        anyhow!(
            "can't reach usbmuxd ({e}). Install it (pacman -S usbmuxd) and plug the iPhone in; \
             udev starts it."
        )
    })
}

/// The iPhone to use: the one asked for, else the only one connected (USB preferred).
async fn pick_device(udid: Option<String>) -> Result<Device> {
    let mut mux = usbmuxd().await?;
    let mut list = mux.get_devices().await?;
    if let Some(u) = &udid {
        list.retain(|d| &d.udid == u);
        if list.is_empty() {
            bail!("iPhone {u} isn't connected");
        }
    }
    // usbmuxd lists a phone once per connection; prefer the cable.
    list.sort_by_key(|d| !matches!(d.connection_type, Connection::Usb));
    let mut seen = std::collections::HashSet::new();
    list.retain(|d| seen.insert(d.udid.clone()));
    match list.len() {
        0 => bail!("no iPhone connected. Plug it in with a cable and unlock it."),
        1 => Ok(Device::new(list.remove(0)).await),
        _ => {
            let names: Vec<String> = list.iter().map(|d| d.udid.clone()).collect();
            bail!("several iPhones are connected; pick one with --udid ({})", names.join(", "))
        }
    }
}

fn provider(dev: &Device, label: &str) -> Result<idevice::provider::UsbmuxdProvider> {
    let d = dev.usbmuxd_device.clone().ok_or_else(|| anyhow!("iPhone isn't connected"))?;
    Ok(d.to_provider(UsbmuxdAddr::from_env_var().unwrap_or_default(), label))
}

async fn apps(json: bool, udid: Option<String>) -> Result<()> {
    let dev = pick_device(udid).await?;
    let p = provider(&dev, "test-bed-apps")?;
    let mut ic = InstallationProxyClient::connect(&p).await?;
    let found = ic.get_apps(Some("User"), None).await.context("listing apps failed")?;
    let db = Installs::load()?;
    let mut rows: Vec<serde_json::Value> = found
        .iter()
        .map(|(id, info)| {
            let d = info.as_dictionary();
            let s = |k: &str| d.and_then(|d| d.get(k)).and_then(|v| v.as_string()).map(str::to_owned);
            let ours = db.find(&dev.udid, id);
            serde_json::json!({
                "bundle_id": id,
                "name": s("CFBundleDisplayName").or_else(|| s("CFBundleName")).unwrap_or_else(|| id.clone()),
                "version": s("CFBundleShortVersionString"),
                "expires": ours.map(|a| a.expires),
            })
        })
        .collect();
    rows.sort_by(|a, b| a["name"].as_str().cmp(&b["name"].as_str()));
    if json {
        println!("{}", serde_json::json!({"ok": true, "apps": rows}));
    } else {
        for r in rows {
            let ours = db.find(&dev.udid, r["bundle_id"].as_str().unwrap_or_default());
            println!(
                "{:<28} {:<48} {}",
                r["name"].as_str().unwrap_or_default(),
                r["bundle_id"].as_str().unwrap_or_default(),
                ours.map(days_left_text).unwrap_or_default()
            );
        }
    }
    Ok(())
}

// ---------------------------------------------------------------- Apple ID

fn config_dir() -> PathBuf {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".config"));
    let dir = base.join("test-bed/ios");
    let _ = std::fs::create_dir_all(&dir);
    // Holds the Apple session token and the signing key: this user only.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700));
    }
    dir
}

async fn accounts() -> Result<AccountStore> {
    Ok(AccountStore::load(&Some(config_dir().join("accounts.json"))).await?)
}

/// Apple's sign-in wants "anisette" data, which a Mac makes itself. Impactor
/// gets it from a public anisette-v3 server (no Apple ID details go to it);
/// `TEST_BED_ANISETTE_URL` points at your own instead.
fn anisette() -> AnisetteConfiguration {
    let c = AnisetteConfiguration::default().set_configuration_path(config_dir());
    match std::env::var("TEST_BED_ANISETTE_URL") {
        Ok(url) if !url.trim().is_empty() => c.set_anisette_url_v3(url.trim().trim_end_matches('/').to_string()),
        _ => c,
    }
}

fn read_line() -> Result<String> {
    let mut s = String::new();
    std::io::stdin().read_line(&mut s)?;
    Ok(s.trim_end_matches(['\r', '\n']).to_string())
}

async fn login(username: Option<String>, gui: bool) -> Result<()> {
    let username = match username {
        Some(u) => u,
        None if gui => read_line()?.trim().to_string(),
        None => dialoguer::Input::<String>::new().with_prompt("Apple ID email").interact_text()?,
    };
    let password = if gui { read_line()? } else { dialoguer::Password::new().with_prompt("Password").interact()? };

    let tfa = move |req: plume_core::auth::TwoFactorRequest| -> std::result::Result<plume_core::auth::TwoFactorAction, String> {
        use plume_core::auth::{TwoFactorAction, TwoFactorMethod};
        let can_sms = !req.trusted_phone_numbers.is_empty();
        if gui {
            let sms = matches!(req.method, TwoFactorMethod::Sms);
            println!("{}", serde_json::json!({"need": "code", "sms": sms}));
            let _ = std::io::stdout().flush();
            let code = read_line().map_err(|e| e.to_string())?;
            return Ok(TwoFactorAction::SubmitCode(code.trim().to_string()));
        }
        match req.method {
            TwoFactorMethod::Sms => print!("Code sent by text message: "),
            TwoFactorMethod::Device if can_sms => {
                print!("Code shown on your Apple devices (or type sms for a text): ")
            }
            TwoFactorMethod::Device => print!("Code shown on your Apple devices: "),
        }
        let _ = std::io::stdout().flush();
        let mut input = String::new();
        std::io::stdin().read_line(&mut input).map_err(|e| e.to_string())?;
        let input = input.trim();
        if input.eq_ignore_ascii_case("sms") && can_sms {
            let labels: Vec<String> = req
                .trusted_phone_numbers
                .iter()
                .map(|p| format!("Phone ending in {}", p.last_two_digits))
                .collect();
            let i = if labels.len() == 1 {
                0
            } else {
                dialoguer::Select::new()
                    .with_prompt("Send the code to")
                    .items(&labels)
                    .default(0)
                    .interact()
                    .map_err(|e| e.to_string())?
            };
            return Ok(TwoFactorAction::SendSms(req.trusted_phone_numbers[i].id));
        }
        Ok(TwoFactorAction::SubmitCode(input.to_string()))
    };

    if !gui {
        println!("Signing in…");
    }
    let user = username.clone();
    let account = Account::login(move || Ok((user.clone(), password.clone())), tfa, anisette())
        .await
        .map_err(|e| anyhow!("sign-in failed: {e}"))?;
    let mut s = accounts().await?;
    s.accounts_add_from_session(username.clone(), account).await?;
    s.account_select(&username).await?;
    // Pick the team now so installs don't have to ask.
    let session = session(&s).await?;
    let team = choose_team(&session, gui).await?;
    s.update_account_team(&username, team.clone()).await?;
    if gui {
        println!("{}", serde_json::json!({"ok": true, "email": username, "team": team}));
    } else {
        println!("Signed in as {username} (team {team}).");
    }
    Ok(())
}

async fn session(s: &AccountStore) -> Result<DeveloperSession> {
    let a = s
        .selected_account()
        .ok_or_else(|| anyhow!("not signed in to an Apple ID. Run: test-bed-ios login"))?;
    DeveloperSession::new(a.adsid().clone(), a.xcode_gs_token().clone(), anisette())
        .await
        .map_err(|e| anyhow!("Apple session expired or refused ({e}). Run: test-bed-ios login"))
}

async fn choose_team(session: &DeveloperSession, first: bool) -> Result<String> {
    let teams = session.qh_list_teams().await?.teams;
    match teams.len() {
        0 => bail!("this Apple ID has no developer team; sign in once at developer.apple.com to accept the terms"),
        _ if first => Ok(teams[0].team_id.clone()),
        1 => Ok(teams[0].team_id.clone()),
        _ => {
            let names: Vec<String> = teams.iter().map(|t| format!("{} ({})", t.name, t.team_id)).collect();
            let i = dialoguer::Select::new().with_prompt("Team").items(&names).default(0).interact()?;
            Ok(teams[i].team_id.clone())
        }
    }
}

// ---------------------------------------------------------------- install

/// Signs `path` with the signed-in Apple ID and installs it on `dev`.
async fn install(dev: &Device, path: &Path, keep: bool) -> Result<InstalledApp> {
    let path = std::fs::canonicalize(path).with_context(|| format!("{} not found", path.display()))?;
    let s = accounts().await?;
    let session = session(&s).await?;
    let account = s.selected_account().unwrap();
    let team = if account.team_id().is_empty() {
        choose_team(&session, true).await?
    } else {
        account.team_id().clone()
    };

    // Keep the original package so it can be signed again in 7 days. Signing
    // works on a staged copy, so the original stays as it was.
    let original = if keep { Some(store::keep_copy(&dev.udid, &path)?) } else { None };
    let src = original.clone().unwrap_or_else(|| path.clone());

    let (bundle, package, _tmp) = if src.is_dir() {
        // Sign a copy: signing an .app works in place.
        let tmp = store::scratch_dir()?;
        let dst = tmp.join(src.file_name().unwrap());
        plume_utils::copy_dir_recursively(&src, &dst).await?;
        (Bundle::new(&dst)?, None, Some(tmp))
    } else {
        let pkg = Package::new(src.clone())?;
        let b = pkg.get_package_bundle()?;
        (b, Some(pkg), None)
    };
    let name = bundle
        .get_name()
        .or_else(|| bundle.get_bundle_name())
        .unwrap_or_else(|| "App".into());

    eprintln!("Getting a signing certificate…");
    let cert = CertificateIdentity::new_with_session(&session, config_dir(), None, &team, false, None)
        .await
        .map_err(|e| anyhow!("couldn't get a signing certificate: {e}"))?;
    let options = SignerOptions { mode: SignerMode::Pem, ..Default::default() };
    let mut signer = Signer::new(Some(cert), options);
    signer.modify_bundle(&bundle, &Some(team.clone())).await?;

    eprintln!("Registering {} with your Apple ID…", dev.name);
    session
        .qh_ensure_device(&team, &dev.name, &dev.udid)
        .await
        .map_err(|e| anyhow!("couldn't register the iPhone: {e}"))?;
    eprintln!("Registering {name} and signing it…");
    signer
        .register_bundle(&bundle, &session, &team, false)
        .await
        .map_err(|e| anyhow!("couldn't register the app (a free Apple ID allows 10 new app ids a week and 3 apps at once): {e}"))?;
    signer.sign_bundle(&bundle).await?;
    let bundle_id = bundle.get_bundle_identifier().unwrap_or_default();
    let expires = signer
        .provisioning_files
        .iter()
        .map(|p| chrono::DateTime::<chrono::Utc>::from(std::time::SystemTime::from(*p.expiration_date())))
        .min()
        .unwrap_or_else(|| chrono::Utc::now() + chrono::Duration::days(7));

    eprintln!("Installing on {}…", dev.name);
    let last = std::sync::Arc::new(std::sync::atomic::AtomicI32::new(-1));
    dev.install_app(bundle.bundle_dir(), move |p| {
        let last = last.clone();
        async move {
            if p / 10 != last.swap(p / 10, std::sync::atomic::Ordering::Relaxed) {
                eprint!("\r  {p:>3}%");
            }
        }
    })
    .await
    .map_err(|e| anyhow!("install failed: {e}{}", install_hint(&e.to_string())))?;
    eprintln!();

    if let Some(pkg) = package {
        pkg.remove_package_stage();
    }

    let app = InstalledApp {
        udid: dev.udid.clone(),
        device_name: dev.name.clone(),
        name,
        bundle_id,
        source: original,
        team,
        account: account.email().clone(),
        installed: chrono::Utc::now(),
        expires,
    };
    let mut db = Installs::load()?;
    db.upsert(app.clone());
    db.save()?;
    Ok(app)
}

fn install_hint(e: &str) -> &'static str {
    if e.contains("DeveloperMode") || e.contains("developer mode") {
        "\nTurn on Developer Mode: Settings › Privacy & Security › Developer Mode, then restart the iPhone."
    } else if e.contains("ApplicationVerificationFailed") {
        "\nThe signature was refused. If the iPhone says the developer isn't trusted, open \
         Settings › General › VPN & Device Management and trust your Apple ID."
    } else if e.contains("PasswordProtected") || e.contains("Locked") {
        "\nUnlock the iPhone and try again."
    } else {
        ""
    }
}

async fn refresh(json: bool, udid: Option<String>, days: f64, all: bool) -> Result<()> {
    let dev = pick_device(udid).await?;
    let db = Installs::load()?;
    let cutoff = chrono::Utc::now() + chrono::Duration::seconds((days * 86400.0) as i64);
    let due: Vec<InstalledApp> = db
        .apps
        .iter()
        .filter(|a| a.udid == dev.udid && (all || a.expires < cutoff))
        .cloned()
        .collect();
    let mut results = Vec::new();
    for a in &due {
        let Some(src) = &a.source else {
            results.push(serde_json::json!({"bundle_id": a.bundle_id, "ok": false, "error": "no copy kept"}));
            continue;
        };
        if !json {
            println!("Refreshing {}…", a.name);
        }
        match install(&dev, src, true).await {
            Ok(n) => results.push(serde_json::json!({"bundle_id": n.bundle_id, "ok": true, "expires": n.expires})),
            Err(e) => {
                if !json {
                    eprintln!("  {}: {e:#}", a.name);
                }
                results.push(serde_json::json!({"bundle_id": a.bundle_id, "ok": false, "error": format!("{e:#}")}))
            }
        }
    }
    if json {
        println!("{}", serde_json::json!({"ok": true, "refreshed": results}));
    } else if due.is_empty() {
        println!("Nothing to refresh on {}: every app has more than {days} days left.", dev.name);
    }
    Ok(())
}
