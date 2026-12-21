//! Float's picker: what of the remote PC's to float, opened by the viewer's
//! Float button when the PC can list it. Open apps on the left (the window
//! in front first), recent folders on the right; a folder opens in the PC's
//! file manager and that window floats. Either way the window goes alone onto
//! a virtual monitor of its own on the PC, away from its real screens.
//!
//! The star at the top right of an item's icon puts it at the top of its
//! list, per PC. A starred folder stays listed when it's no longer recent.

use std::cell::RefCell;
use std::rc::Rc;

use ac_remote::config::{ClientConfig, FloatStars};
use ac_remote::proto::WindowEntry;
use adw::prelude::*;
use gtk::glib;

/// What was picked.
#[derive(Debug, Clone, PartialEq)]
pub enum Pick {
    /// Whatever window is in front on the PC.
    Front,
    Window { id: u64, title: String },
    Folder(String),
}

pub struct Ask {
    /// Ask the PC for its windows and folders: they come back through
    /// [`Picker::fill`].
    pub refresh: Box<dyn Fn()>,
    pub pick: Box<dyn Fn(Pick)>,
    pub closed: Box<dyn Fn()>,
}

#[derive(Default)]
struct State {
    windows: Vec<WindowEntry>,
    folders: Vec<String>,
    stars: FloatStars,
    loaded: bool,
}

pub struct Picker {
    dialog: adw::Dialog,
    apps: gtk::ListBox,
    folders: gtk::ListBox,
    apps_stack: gtk::Stack,
    folders_stack: gtk::Stack,
    /// What each row picks, by row index.
    app_picks: RefCell<Vec<Pick>>,
    folder_picks: RefCell<Vec<Pick>>,
    spinner: adw::Spinner,
    host_key: String,
    state: RefCell<State>,
    ask: Ask,
}

/// Starred first, keeping each group's order.
pub fn starred_first<T>(items: Vec<T>, starred: impl Fn(&T) -> bool) -> Vec<T> {
    let (mut on, off): (Vec<T>, Vec<T>) = items.into_iter().partition(|i| starred(i));
    on.extend(off);
    on
}

/// The folders to list: starred ones first (in the order starred), then the
/// recent ones not starred.
pub fn folder_rows(recent: &[String], starred: &[String]) -> Vec<(String, bool)> {
    let mut out: Vec<(String, bool)> = starred.iter().map(|f| (f.clone(), true)).collect();
    out.extend(recent.iter().filter(|f| !starred.contains(f)).map(|f| (f.clone(), false)));
    out
}

/// A folder's last part, for its title ("/" and "C:\" stay whole).
fn folder_name(path: &str) -> String {
    let trimmed = path.trim_end_matches(['/', '\\']);
    match trimmed.rsplit(['/', '\\']).next() {
        Some(n) if !n.is_empty() && !n.ends_with(':') => n.to_string(),
        _ => path.to_string(),
    }
}

fn ensure_css() {
    thread_local!(static DONE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) });
    if DONE.with(|d| d.replace(true)) {
        return;
    }
    let css = gtk::CssProvider::new();
    css.load_from_string(
        ".float-star { min-width: 18px; min-height: 18px; padding: 0; margin: 0; border-radius: 999px; }
         .float-star.starred { color: #e5a50a; }
         .float-star:not(.starred) { opacity: 0.55; }
         .float-pick-column { padding: 6px 0; }
         .float-pick-divider { border-left: 1px solid alpha(currentColor, 0.15); }",
    );
    if let Some(display) = gtk::gdk::Display::default() {
        gtk::style_context_add_provider_for_display(&display, &css, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION);
    }
}

impl Picker {
    pub fn open(parent: &impl IsA<gtk::Widget>, host_name: &str, host_key: &str, ask: Ask) -> Rc<Self> {
        ensure_css();
        let refresh = gtk::Button::builder().icon_name("view-refresh-symbolic").tooltip_text("Look again").build();
        let spinner = adw::Spinner::builder().visible(false).build();
        let header = adw::HeaderBar::new();
        header.pack_start(&refresh);
        header.pack_end(&spinner);

        let column = |title: &str, subtitle: &str, list: &gtk::ListBox| -> (gtk::Box, gtk::Stack) {
            let heading = gtk::Label::builder().label(title).xalign(0.0).css_classes(["heading"]).margin_start(12).build();
            let sub = gtk::Label::builder().label(subtitle).xalign(0.0).wrap(true).css_classes(["dim-label", "caption"]).margin_start(12).margin_end(12).build();
            let scroller = gtk::ScrolledWindow::builder().child(list).vexpand(true).hscrollbar_policy(gtk::PolicyType::Never).build();
            let empty = adw::StatusPage::builder().title("Loading…").css_classes(["compact"]).build();
            let stack = gtk::Stack::new();
            stack.add_named(&scroller, Some("list"));
            stack.add_named(&empty, Some("status"));
            stack.set_visible_child_name("status");
            let b = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(4).hexpand(true).css_classes(["float-pick-column"]).build();
            b.append(&heading);
            b.append(&sub);
            b.append(&stack);
            (b, stack)
        };
        let new_list = || gtk::ListBox::builder().selection_mode(gtk::SelectionMode::None).css_classes(["navigation-sidebar"]).build();
        let apps = new_list();
        let folders = new_list();
        let (apps_col, apps_stack) = column("Open apps", "Floats that window", &apps);
        let (folders_col, folders_stack) = column("Recent folders", "Opens it in the PC's file manager and floats that", &folders);
        folders_col.add_css_class("float-pick-divider");
        let columns = gtk::Box::builder().homogeneous(true).vexpand(true).build();
        columns.append(&apps_col);
        columns.append(&folders_col);
        let note = gtk::Label::builder()
            .label("The window moves to a virtual monitor of its own on the PC while it floats, so it stays off the PC's main screen.")
            .wrap(true)
            .xalign(0.0)
            .css_classes(["dim-label", "caption"])
            .margin_start(12)
            .margin_end(12)
            .margin_top(6)
            .margin_bottom(8)
            .build();
        let body = gtk::Box::builder().orientation(gtk::Orientation::Vertical).build();
        body.append(&columns);
        body.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
        body.append(&note);
        let view = adw::ToolbarView::new();
        view.add_top_bar(&header);
        view.set_content(Some(&body));
        let dialog = adw::Dialog::builder().title(format!("Float from {host_name}")).content_width(780).content_height(560).child(&view).build();

        let stars = ClientConfig::load().ok().and_then(|c| c.float_stars.get(host_key).cloned()).unwrap_or_default();
        let p = Rc::new(Self {
            dialog,
            apps,
            folders,
            apps_stack,
            folders_stack,
            app_picks: RefCell::default(),
            folder_picks: RefCell::default(),
            spinner,
            host_key: host_key.to_string(),
            state: RefCell::new(State { stars, ..Default::default() }),
            ask,
        });
        let weak = Rc::downgrade(&p);
        refresh.connect_clicked(move |_| {
            if let Some(p) = weak.upgrade() {
                p.refresh();
            }
        });
        for (list, apps) in [(&p.apps, true), (&p.folders, false)] {
            let weak = Rc::downgrade(&p);
            list.connect_row_activated(move |_, row| {
                let Some(p) = weak.upgrade() else { return };
                let picks = if apps { &p.app_picks } else { &p.folder_picks };
                let pick = picks.borrow().get(row.index() as usize).cloned();
                if let Some(pick) = pick {
                    (p.ask.pick)(pick);
                    p.dialog.close();
                }
            });
        }
        let weak = Rc::downgrade(&p);
        p.dialog.connect_closed(move |_| {
            if let Some(p) = weak.upgrade() {
                (p.ask.closed)();
            }
        });
        p.dialog.present(Some(parent));
        // Starred folders show at once; the rest when the PC answers.
        p.rebuild();
        p.refresh();
        p
    }

    pub fn close(&self) {
        self.dialog.close();
    }

    fn refresh(&self) {
        self.spinner.set_visible(true);
        (self.ask.refresh)();
    }

    /// The PC's windows and recent folders.
    pub fn fill(self: &Rc<Self>, windows: Vec<WindowEntry>, folders: Vec<String>) {
        self.spinner.set_visible(false);
        {
            let mut s = self.state.borrow_mut();
            s.windows = windows;
            s.folders = folders;
            s.loaded = true;
        }
        self.rebuild();
    }

    fn rebuild(self: &Rc<Self>) {
        for list in [&self.apps, &self.folders] {
            while let Some(row) = list.first_child() {
                list.remove(&row);
            }
        }
        self.app_picks.borrow_mut().clear();
        self.folder_picks.borrow_mut().clear();
        let (windows, folders, stars, loaded) = {
            let s = self.state.borrow();
            (s.windows.clone(), s.folders.clone(), s.stars.clone(), s.loaded)
        };

        // Apps: the window in front, then the starred apps' windows, then the rest.
        self.apps.append(&self.row("window-new-symbolic", "Window in front", "Whatever has the focus on the PC now", None, Pick::Front));
        let windows = starred_first(windows, |w| !w.app.is_empty() && stars.apps.contains(&w.app));
        for w in &windows {
            let starred = !w.app.is_empty() && stars.apps.contains(&w.app);
            let title = if w.title.is_empty() { w.app.clone() } else { w.title.clone() };
            let star = (!w.app.is_empty()).then(|| (Star::App(w.app.clone()), starred));
            self.apps.append(&self.row(&app_icon(&w.app), &title, &w.app, star, Pick::Window { id: w.id, title: title.clone() }));
        }
        self.apps_stack.set_visible_child_name("list");

        let rows = folder_rows(&folders, &stars.folders);
        for (path, starred) in &rows {
            self.folders.append(&self.row("folder-symbolic", &folder_name(path), path, Some((Star::Folder(path.clone()), *starred)), Pick::Folder(path.clone())));
        }
        if rows.is_empty() {
            if let Some(page) = self.folders_stack.child_by_name("status").and_downcast::<adw::StatusPage>() {
                page.set_icon_name(loaded.then_some("folder-symbolic"));
                page.set_title(if loaded { "No recent folders" } else { "Loading…" });
                page.set_description(loaded.then_some("Folders opened on the PC, or browsed in Receive files, show here"));
            }
            self.folders_stack.set_visible_child_name("status");
        } else {
            self.folders_stack.set_visible_child_name("list");
        }
    }

    fn row(self: &Rc<Self>, icon: &str, title: &str, subtitle: &str, star: Option<(Star, bool)>, pick: Pick) -> gtk::ListBoxRow {
        let image = gtk::Image::builder().icon_name(icon).pixel_size(32).margin_top(6).margin_end(6).build();
        let overlay = gtk::Overlay::builder().child(&image).valign(gtk::Align::Center).build();
        if let Some((star, on)) = star {
            let button = gtk::Button::builder()
                .icon_name(if on { "starred-symbolic" } else { "non-starred-symbolic" })
                .halign(gtk::Align::End)
                .valign(gtk::Align::Start)
                .focus_on_click(false)
                .css_classes(if on { vec!["flat", "float-star", "starred"] } else { vec!["flat", "float-star"] })
                .tooltip_text(match (&star, on) {
                    (Star::App(_), false) => "Star this app: its windows go to the top",
                    (Star::App(_), true) => "Unstar this app",
                    (Star::Folder(_), false) => "Star this folder: it stays at the top",
                    (Star::Folder(_), true) => "Unstar this folder",
                })
                .build();
            button.update_property(&[gtk::accessible::Property::Label(&format!("{} {title}", if on { "Unstar" } else { "Star" }))]);
            let weak = Rc::downgrade(self);
            button.connect_clicked(move |_| {
                if let Some(p) = weak.upgrade() {
                    p.toggle_star(&star);
                }
            });
            overlay.add_overlay(&button);
        }
        let title_label = gtk::Label::builder().label(title).xalign(0.0).ellipsize(gtk::pango::EllipsizeMode::End).tooltip_text(title).build();
        let sub = gtk::Label::builder()
            .label(subtitle)
            .xalign(0.0)
            .ellipsize(gtk::pango::EllipsizeMode::Start)
            .css_classes(["dim-label", "caption"])
            .tooltip_text(subtitle)
            .visible(!subtitle.is_empty())
            .build();
        let text = gtk::Box::builder().orientation(gtk::Orientation::Vertical).valign(gtk::Align::Center).hexpand(true).build();
        text.append(&title_label);
        text.append(&sub);
        let line = gtk::Box::builder().spacing(10).margin_top(2).margin_bottom(2).margin_start(4).margin_end(4).build();
        line.append(&overlay);
        line.append(&text);
        let picks = if matches!(pick, Pick::Folder(_)) { &self.folder_picks } else { &self.app_picks };
        picks.borrow_mut().push(pick);
        gtk::ListBoxRow::builder().child(&line).activatable(true).build()
    }

    fn toggle_star(self: &Rc<Self>, star: &Star) {
        let stars = {
            let mut s = self.state.borrow_mut();
            let (list, item) = match star {
                Star::App(a) => (&mut s.stars.apps, a),
                Star::Folder(f) => (&mut s.stars.folders, f),
            };
            match list.iter().position(|x| x == item) {
                Some(i) => {
                    list.remove(i);
                }
                None => list.push(item.clone()),
            }
            s.stars.clone()
        };
        let mut cfg = ClientConfig::load().unwrap_or_default();
        if stars == FloatStars::default() {
            cfg.float_stars.remove(&self.host_key);
        } else {
            cfg.float_stars.insert(self.host_key.clone(), stars);
        }
        if let Err(e) = cfg.save() {
            tracing::warn!("saving Float's stars: {e:#}");
        }
        // After the click's handler has returned: the button is in a row
        // that goes.
        let weak = Rc::downgrade(self);
        glib::idle_add_local_once(move || {
            if let Some(p) = weak.upgrade() {
                p.rebuild();
            }
        });
    }
}

#[derive(Clone)]
enum Star {
    App(String),
    Folder(String),
}

/// The app's icon from the icon theme, if it has one by its class name.
fn app_icon(app: &str) -> String {
    let theme = gtk::gdk::Display::default().map(|d| gtk::IconTheme::for_display(&d));
    let lower = app.to_lowercase();
    let candidates = [app.to_string(), lower.clone(), lower.rsplit('.').next().unwrap_or_default().to_string()];
    for c in candidates.iter().filter(|c| !c.is_empty()) {
        if theme.as_ref().is_some_and(|t| t.has_icon(c)) {
            return c.clone();
        }
    }
    "application-x-executable-symbolic".to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stars_go_first_in_order() {
        let v = starred_first(vec!["a", "b", "c", "d"], |x| *x == "c" || *x == "a");
        assert_eq!(v, ["a", "c", "b", "d"]);
    }

    #[test]
    fn starred_folders_stay_when_not_recent() {
        let recent = vec!["/a".to_string(), "/b".to_string()];
        let starred = vec!["/old".to_string(), "/b".to_string()];
        assert_eq!(folder_rows(&recent, &starred), [("/old".to_string(), true), ("/b".to_string(), true), ("/a".to_string(), false)]);
    }

    #[test]
    fn folder_titles() {
        assert_eq!(folder_name("/home/me/Projects/"), "Projects");
        assert_eq!(folder_name(r"C:\Users\me"), "me");
        assert_eq!(folder_name(r"C:\"), r"C:\");
        assert_eq!(folder_name("/"), "/");
    }
}
