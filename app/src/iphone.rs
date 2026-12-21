//! iPhones (menu › iPhones…): sign apps with a free Apple ID and install them
//! on an iPhone over USB, and sign them again before the 7 days run out.
//!
//! The work is done by `test-bed-ios` (`ios/` in the repository), which is
//! optional add-on content: this dialog only runs it and shows what it says.
//! Without it the dialog says how to add it.

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;

use adw::prelude::*;
use gtk::{gio, glib};
use serde_json::Value;

use crate::window::App;

const HELPER: &str = "test-bed-ios";

/// Where `test-bed-ios` is: `$TEST_BED_IOS`, next to Test Bed, the add-on
/// folder, or on PATH.
pub fn helper_path() -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("TEST_BED_IOS").map(PathBuf::from).filter(|p| p.is_file()) {
        return Some(p);
    }
    if let Some(p) = std::env::current_exe().ok().and_then(|e| e.parent().map(|d| d.join(HELPER))).filter(|p| p.is_file()) {
        return Some(p);
    }
    let data = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".local/share"));
    let addon = data.join("test-bed/ios/bin").join(HELPER);
    if addon.is_file() {
        return Some(addon);
    }
    std::env::var_os("PATH")?.to_str()?.split(':').map(|d| PathBuf::from(d).join(HELPER)).find(|p| p.is_file())
}

/// Runs the helper with `--json` and returns its answer (the last JSON line).
async fn call(args: &[&str]) -> Result<Value, String> {
    let bin = helper_path().ok_or_else(|| "test-bed-ios isn't installed".to_string())?;
    let mut argv: Vec<&std::ffi::OsStr> = vec![bin.as_os_str(), "--json".as_ref()];
    argv.extend(args.iter().map(std::ffi::OsStr::new));
    let proc = gio::Subprocess::newv(&argv, gio::SubprocessFlags::STDOUT_PIPE | gio::SubprocessFlags::STDERR_PIPE)
        .map_err(|e| e.to_string())?;
    let (out, err) = proc.communicate_utf8_future(None).await.map_err(|e| e.to_string())?;
    let out = out.map(|s| s.to_string()).unwrap_or_default();
    let v = out.lines().rev().find_map(|l| serde_json::from_str::<Value>(l).ok());
    match v {
        Some(v) if v["ok"].as_bool() == Some(true) => Ok(v),
        Some(v) => Err(v["error"].as_str().unwrap_or("failed").to_string()),
        None => Err(err.map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).unwrap_or_else(|| "no answer".into())),
    }
}

struct Ui {
    app: Rc<App>,
    dialog: adw::Dialog,
    page: adw::PreferencesPage,
    groups: RefCell<Vec<adw::PreferencesGroup>>,
    status: gtk::Label,
    spinner: adw::Spinner,
}

pub fn show(app: &Rc<App>) {
    let dialog = adw::Dialog::builder().title("iPhones").content_width(640).content_height(620).build();
    let header = adw::HeaderBar::new();
    let reload = gtk::Button::builder().icon_name("view-refresh-symbolic").tooltip_text("Look again").build();
    header.pack_start(&reload);
    let spinner = adw::Spinner::builder().visible(false).build();
    header.pack_start(&spinner);
    let page = adw::PreferencesPage::new();
    let status = gtk::Label::builder().wrap(true).xalign(0.0).selectable(true).margin_start(12).margin_end(12).margin_bottom(8).build();
    status.add_css_class("dim-label");
    let body = gtk::Box::new(gtk::Orientation::Vertical, 0);
    page.set_vexpand(true);
    body.append(&page);
    body.append(&status);
    let tv = adw::ToolbarView::new();
    tv.add_top_bar(&header);
    tv.set_content(Some(&body));
    dialog.set_child(Some(&tv));

    let ui = Rc::new(Ui { app: app.clone(), dialog: dialog.clone(), page, groups: RefCell::new(Vec::new()), status, spinner });
    let u = ui.clone();
    reload.connect_clicked(move |_| u.reload());
    ui.reload();
    dialog.present(Some(app.window()));
}

impl Ui {
    fn clear(&self) {
        for g in self.groups.borrow_mut().drain(..) {
            self.page.remove(&g);
        }
    }

    fn add(&self, g: adw::PreferencesGroup) {
        self.page.add(&g);
        self.groups.borrow_mut().push(g);
    }

    fn busy(&self, on: bool, msg: &str) {
        self.spinner.set_visible(on);
        self.status.set_text(msg);
    }

    fn reload(self: &Rc<Self>) {
        self.clear();
        if helper_path().is_none() {
            let g = adw::PreferencesGroup::builder()
                .title("iPhone support isn't installed")
                .description(
                    "iPhone support is optional add-on content (about 4 MB to download, 12 MB installed). \
                     From the Test Bed folder:\n\n\
                     cd packaging/arch-ios && makepkg -si\n\n\
                     or build it with: cd ios && cargo build --release, and copy \
                     ios/target/release/test-bed-ios to ~/.local/share/test-bed/ios/bin/.\n\n\
                     It also needs usbmuxd (pacman -S usbmuxd) and an Apple ID; a free one is enough.",
                )
                .build();
            self.add(g);
            self.busy(false, "");
            return;
        }
        self.busy(true, "Looking for iPhones…");
        let ui = self.clone();
        glib::spawn_future_local(async move {
            let account = call(&["account"]).await;
            let devices = call(&["devices"]).await;
            let installed = call(&["status"]).await;
            ui.clear();
            ui.show_account(&account);
            ui.show_devices(&devices);
            ui.show_installed(&installed);
            ui.busy(false, "");
        });
    }

    fn show_account(self: &Rc<Self>, account: &Result<Value, String>) {
        let g = adw::PreferencesGroup::builder()
            .title("Apple ID")
            .description("Apps are signed with your Apple ID. A free one works: its apps run out after 7 days (Test Bed signs them again), at most 3 at a time.")
            .build();
        let row = adw::ActionRow::new();
        match account {
            Ok(v) if v["email"].is_string() => {
                row.set_title(v["email"].as_str().unwrap_or_default());
                row.set_subtitle(&format!("Team {}", v["team"].as_str().unwrap_or("?")));
                let out = gtk::Button::builder().label("Sign Out").valign(gtk::Align::Center).build();
                let ui = self.clone();
                out.connect_clicked(move |_| {
                    let ui = ui.clone();
                    glib::spawn_future_local(async move {
                        if let Err(e) = call(&["logout"]).await {
                            ui.app.toast(&e);
                        }
                        ui.reload();
                    });
                });
                row.add_suffix(&out);
            }
            Ok(_) => {
                row.set_title("Not signed in");
                let b = gtk::Button::builder().label("Sign In…").valign(gtk::Align::Center).css_classes(["suggested-action"]).build();
                let ui = self.clone();
                b.connect_clicked(move |_| login_dialog(&ui));
                row.add_suffix(&b);
            }
            Err(e) => {
                row.set_title("Couldn't read the Apple ID");
                row.set_subtitle(e);
            }
        }
        g.add(&row);
        self.add(g);
    }

    fn show_devices(self: &Rc<Self>, devices: &Result<Value, String>) {
        let g = adw::PreferencesGroup::builder().title("iPhones").build();
        match devices {
            Ok(v) => {
                let list = v["devices"].as_array().cloned().unwrap_or_default();
                if list.is_empty() {
                    g.set_description(Some("No iPhone found. Plug it in with a USB cable and unlock it, then press ↻."));
                }
                let mut seen = std::collections::HashSet::new();
                for d in list {
                    let udid = d["udid"].as_str().unwrap_or_default().to_string();
                    if !seen.insert(udid.clone()) {
                        continue;
                    }
                    let paired = d["paired"].as_bool().unwrap_or(false);
                    let row = adw::ActionRow::builder()
                        .title(glib::markup_escape_text(d["name"].as_str().unwrap_or("iPhone")))
                        .subtitle(format!(
                            "iOS {} · {} · {}",
                            d["ios_version"].as_str().unwrap_or("?"),
                            d["product_type"].as_str().unwrap_or("?"),
                            if d["connection"] == "usb" { "USB" } else { "Wi-Fi" }
                        ))
                        .build();
                    if !paired {
                        let b = gtk::Button::builder().label("Pair").valign(gtk::Align::Center).css_classes(["suggested-action"]).tooltip_text("Then tap Trust on the iPhone").build();
                        let ui = self.clone();
                        let id = udid.clone();
                        b.connect_clicked(move |_| ui.run_then_reload("Pairing: unlock the iPhone and tap Trust…", vec!["pair".into(), "--udid".into(), id.clone()]));
                        row.add_suffix(&b);
                    } else {
                        let apps = gtk::Button::builder().icon_name("view-list-symbolic").valign(gtk::Align::Center).tooltip_text("Apps on this iPhone").build();
                        let ui = self.clone();
                        let id = udid.clone();
                        apps.connect_clicked(move |_| ui.show_apps(&id));
                        row.add_suffix(&apps);
                        let refresh = gtk::Button::builder().icon_name("emblem-synchronizing-symbolic").valign(gtk::Align::Center).tooltip_text("Sign again the apps that run out within 2 days").build();
                        let ui = self.clone();
                        let id = udid.clone();
                        refresh.connect_clicked(move |_| ui.run_then_reload("Signing and installing again…", vec!["refresh".into(), "--udid".into(), id.clone()]));
                        row.add_suffix(&refresh);
                        let install = gtk::Button::builder().label("Install App…").valign(gtk::Align::Center).css_classes(["suggested-action"]).build();
                        let ui = self.clone();
                        let id = udid.clone();
                        install.connect_clicked(move |_| ui.choose_and_install(&id));
                        row.add_suffix(&install);
                    }
                    g.add(&row);
                }
            }
            Err(e) => g.set_description(Some(e)),
        }
        self.add(g);
    }

    fn show_installed(self: &Rc<Self>, installed: &Result<Value, String>) {
        let Ok(v) = installed else { return };
        let apps = v["apps"].as_array().cloned().unwrap_or_default();
        if apps.is_empty() {
            return;
        }
        let g = adw::PreferencesGroup::builder().title("Installed by Test Bed").description("Each is signed again when you press ⟳ on its iPhone (or by the test-bed-ios-refresh timer).").build();
        for a in apps {
            let expires = a["expires"].as_str().and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok());
            let left = expires.map(|e| e.with_timezone(&chrono::Utc) - chrono::Utc::now());
            let when = match left {
                Some(l) if l.num_seconds() <= 0 => "expired: plug the iPhone in and press ⟳".to_string(),
                Some(l) if l.num_hours() < 48 => format!("{} h left", l.num_hours()),
                Some(l) => format!("{} days left", l.num_days()),
                None => String::new(),
            };
            let row = adw::ActionRow::builder()
                .title(glib::markup_escape_text(a["name"].as_str().unwrap_or("?")))
                .subtitle(glib::markup_escape_text(&format!(
                    "{} · {} · {when}",
                    a["bundle_id"].as_str().unwrap_or_default(),
                    a["device_name"].as_str().unwrap_or_default()
                )))
                .build();
            let un = gtk::Button::builder().icon_name("user-trash-symbolic").valign(gtk::Align::Center).tooltip_text("Uninstall").build();
            un.add_css_class("flat");
            let ui = self.clone();
            let args = vec!["uninstall".to_string(), a["bundle_id"].as_str().unwrap_or_default().into(), "--udid".into(), a["udid"].as_str().unwrap_or_default().into()];
            un.connect_clicked(move |_| ui.run_then_reload("Uninstalling…", args.clone()));
            row.add_suffix(&un);
            g.add(&row);
        }
        self.add(g);
    }

    fn run_then_reload(self: &Rc<Self>, msg: &str, args: Vec<String>) {
        self.busy(true, msg);
        let ui = self.clone();
        glib::spawn_future_local(async move {
            let a: Vec<&str> = args.iter().map(String::as_str).collect();
            match call(&a).await {
                Ok(v) => {
                    if let Some(m) = v["message"].as_str() {
                        ui.app.toast(m);
                    }
                    if let Some(r) = v["refreshed"].as_array() {
                        let bad: Vec<String> = r.iter().filter(|x| x["ok"] != true).map(|x| format!("{}: {}", x["bundle_id"].as_str().unwrap_or("?"), x["error"].as_str().unwrap_or("?"))).collect();
                        ui.app.toast(&if r.is_empty() { "Nothing needed signing again".into() } else if bad.is_empty() { format!("Signed again: {} app(s)", r.len()) } else { bad.join("\n") });
                    }
                    ui.reload();
                }
                Err(e) => {
                    ui.reload();
                    ui.busy(false, &e);
                }
            }
        });
    }

    fn choose_and_install(self: &Rc<Self>, udid: &str) {
        let filter = gtk::FileFilter::new();
        filter.set_name(Some("iPhone apps (.ipa)"));
        filter.add_pattern("*.ipa");
        filter.add_pattern("*.IPA");
        let filters = gio::ListStore::new::<gtk::FileFilter>();
        filters.append(&filter);
        let fd = gtk::FileDialog::builder().title("Choose an iPhone App").modal(true).filters(&filters).default_filter(&filter).build();
        let ui = self.clone();
        let udid = udid.to_string();
        fd.open(Some(self.app.window()), gio::Cancellable::NONE, move |r| {
            let Ok(file) = r else { return };
            let Some(path) = file.path() else { return };
            let p = path.to_string_lossy().into_owned();
            ui.busy(true, "Signing and installing (this can take a minute)…");
            let ui2 = ui.clone();
            glib::spawn_future_local(async move {
                match call(&["install", &p, "--udid", &udid]).await {
                    Ok(v) => {
                        ui2.app.toast(&format!("Installed {}", v["app"]["name"].as_str().unwrap_or("the app")));
                        ui2.reload();
                    }
                    Err(e) => ui2.busy(false, &e),
                }
            });
        });
    }

    fn show_apps(self: &Rc<Self>, udid: &str) {
        self.busy(true, "Reading the iPhone's apps…");
        let ui = self.clone();
        let udid = udid.to_string();
        glib::spawn_future_local(async move {
            let r = call(&["apps", "--udid", &udid]).await;
            ui.busy(false, "");
            let v = match r {
                Ok(v) => v,
                Err(e) => return ui.busy(false, &e),
            };
            let d = adw::Dialog::builder().title("Apps on the iPhone").content_width(560).content_height(560).build();
            let page = adw::PreferencesPage::new();
            let g = adw::PreferencesGroup::new();
            for a in v["apps"].as_array().cloned().unwrap_or_default() {
                let id = a["bundle_id"].as_str().unwrap_or_default().to_string();
                let row = adw::ActionRow::builder()
                    .title(glib::markup_escape_text(a["name"].as_str().unwrap_or("?")))
                    .subtitle(glib::markup_escape_text(&format!("{id} {}", a["version"].as_str().unwrap_or_default())))
                    .build();
                let un = gtk::Button::builder().icon_name("user-trash-symbolic").valign(gtk::Align::Center).tooltip_text("Uninstall").build();
                un.add_css_class("flat");
                let ui2 = ui.clone();
                let dd = d.clone();
                let args = vec!["uninstall".to_string(), id, "--udid".into(), udid.clone()];
                un.connect_clicked(move |_| {
                    dd.close();
                    ui2.run_then_reload("Uninstalling…", args.clone());
                });
                row.add_suffix(&un);
                g.add(&row);
            }
            page.add(&g);
            let tv = adw::ToolbarView::new();
            tv.add_top_bar(&adw::HeaderBar::new());
            tv.set_content(Some(&page));
            d.set_child(Some(&tv));
            d.present(Some(&ui.dialog));
        });
    }
}

/// Sign-in: runs `test-bed-ios login --gui`, which reads the email, password
/// and two-factor code as lines.
fn login_dialog(ui: &Rc<Ui>) {
    let d = adw::Dialog::builder().title("Sign In with Apple ID").content_width(420).build();
    let email = adw::EntryRow::builder().title("Apple ID email").build();
    let pass = adw::PasswordEntryRow::builder().title("Password").build();
    let code = adw::EntryRow::builder().title("Code from your Apple devices").visible(false).build();
    let g = adw::PreferencesGroup::builder()
        .description("Test Bed signs in the way Xcode does, through Apple's developer services, and keeps the session in ~/.config/test-bed/ios. The password isn't stored. A separate Apple ID just for this is safest.")
        .build();
    g.add(&email);
    g.add(&pass);
    g.add(&code);
    let msg = gtk::Label::builder().wrap(true).xalign(0.0).build();
    msg.add_css_class("dim-label");
    let go = gtk::Button::builder().label("Sign In").css_classes(["suggested-action", "pill"]).halign(gtk::Align::Center).build();
    let bx = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(12).margin_top(12).margin_bottom(18).margin_start(18).margin_end(18).build();
    bx.append(&g);
    bx.append(&msg);
    bx.append(&go);
    let tv = adw::ToolbarView::new();
    tv.add_top_bar(&adw::HeaderBar::new());
    tv.set_content(Some(&bx));
    d.set_child(Some(&tv));

    // The running sign-in, waiting for the code.
    let stdin: Rc<RefCell<Option<gio::OutputStream>>> = Rc::new(RefCell::new(None));
    let parent = ui.dialog.clone();
    let (ui, d2) = (ui.clone(), d.clone());
    go.connect_clicked(move |go| {
        if let Some(s) = stdin.borrow().clone() {
            // Second press: send the code.
            let line = format!("{}\n", code.text().trim());
            go.set_sensitive(false);
            msg.set_text("Checking the code…");
            glib::spawn_future_local(async move {
                let _ = s.write_all_future(line.into_bytes(), glib::Priority::DEFAULT).await;
            });
            return;
        }
        let Some(bin) = helper_path() else { return };
        let proc = match gio::Subprocess::newv(
            &[bin.as_os_str(), "--json".as_ref(), "login".as_ref(), "--gui".as_ref()],
            gio::SubprocessFlags::STDIN_PIPE | gio::SubprocessFlags::STDOUT_PIPE | gio::SubprocessFlags::STDERR_MERGE,
        ) {
            Ok(p) => p,
            Err(e) => return msg.set_text(&e.to_string()),
        };
        let input = proc.stdin_pipe().unwrap();
        *stdin.borrow_mut() = Some(input.clone());
        let out = gio::DataInputStream::new(&proc.stdout_pipe().unwrap());
        let creds = format!("{}\n{}\n", email.text().trim(), pass.text());
        go.set_sensitive(false);
        email.set_sensitive(false);
        pass.set_sensitive(false);
        msg.set_text("Signing in…");
        let (go, msg, code, ui, d, stdin) = (go.clone(), msg.clone(), code.clone(), ui.clone(), d2.clone(), stdin.clone());
        let (email, pass) = (email.clone(), pass.clone());
        glib::spawn_future_local(async move {
            let _ = input.write_all_future(creds.into_bytes(), glib::Priority::DEFAULT).await;
            let mut last_err = String::new();
            loop {
                let line = match out.read_line_utf8_future(glib::Priority::DEFAULT).await {
                    Ok(Some(l)) => l.to_string(),
                    _ => break,
                };
                let Ok(v) = serde_json::from_str::<Value>(&line) else {
                    if !line.trim().is_empty() {
                        last_err = line.trim().to_string();
                    }
                    continue;
                };
                if v["need"] == "code" {
                    code.set_visible(true);
                    if v["sms"] == true {
                        code.set_title("Code sent by text message");
                    }
                    code.grab_focus();
                    msg.set_text("Enter the code Apple sent, then press Sign In.");
                    go.set_sensitive(true);
                } else if v["ok"] == true {
                    ui.app.toast(&format!("Signed in as {}", v["email"].as_str().unwrap_or_default()));
                    d.close();
                    ui.reload();
                    return;
                } else if let Some(e) = v["error"].as_str() {
                    last_err = e.to_string();
                }
            }
            *stdin.borrow_mut() = None;
            msg.set_text(if last_err.is_empty() { "Sign-in failed." } else { &last_err });
            go.set_sensitive(true);
            email.set_sensitive(true);
            pass.set_sensitive(true);
            code.set_visible(false);
            code.set_text("");
        });
    });
    d.present(Some(&parent));
}
