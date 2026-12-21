//! Receive files: a browser of a remote PC's folders, opened from its
//! viewer. The PC lists one folder at a time; the files and folders ticked
//! are copied by the viewer to the folder chosen at the bottom (Downloads
//! unless changed; the choice is remembered).
//!
//! It opens in the folder it showed last for that PC. The search box filters
//! the folder shown by name, and the column headings sort it (Name, Size,
//! Modified; click again to reverse). Folders stay above files.

use std::cell::{Cell, RefCell};
use std::cmp::Ordering;
use std::collections::BTreeSet;
use std::path::PathBuf;
use std::rc::Rc;

use ac_remote::proto::{DirEntry, Listing};
use adw::prelude::*;
use gtk::glib;

/// Copy these entries of folder `dir` (name, is a folder) into a folder on
/// this PC.
pub type Take = Box<dyn Fn(String, Vec<(String, bool)>, PathBuf)>;

/// What the browser asks of its viewer.
pub struct Ask {
    /// List folder `dir` (home if empty), or its subfolder `name`; the
    /// answer comes back through [`Browser::listing`] with the same id.
    pub list: Box<dyn Fn(u64, String, Option<String>)>,
    pub take: Take,
    /// The dialog closed.
    pub closed: Box<dyn Fn()>,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SortBy {
    Name,
    Size,
    Modified,
}

impl SortBy {
    /// Which way a column sorts when first clicked: names A→Z, the
    /// largest and newest first.
    fn starts_ascending(self) -> bool {
        self == SortBy::Name
    }
}

/// Folders first, then by `by`.
pub fn compare(a: &DirEntry, b: &DirEntry, by: SortBy, ascending: bool) -> Ordering {
    let name = || a.name.to_lowercase().cmp(&b.name.to_lowercase()).then_with(|| a.name.cmp(&b.name));
    let order = match by {
        SortBy::Name => name(),
        SortBy::Size => a.size.cmp(&b.size).then_with(name),
        SortBy::Modified => a.modified.cmp(&b.modified).then_with(name),
    };
    b.dir.cmp(&a.dir).then(if ascending { order } else { order.reverse() })
}

/// Whether `e` matches what's typed in the search box.
pub fn matches(e: &DirEntry, search: &str) -> bool {
    let search = search.trim();
    search.is_empty() || e.name.to_lowercase().contains(&search.to_lowercase())
}

struct State {
    /// The listing asked for last; older answers are ignored.
    waiting: u64,
    next_id: u64,
    listing: Option<Listing>,
    /// Rows shown, in order (hidden and unmatched entries left out).
    shown: Vec<DirEntry>,
    picked: BTreeSet<String>,
    /// `Place` paths, in the dropdown's order (after "Go to…").
    places: Vec<String>,
    sort: SortBy,
    ascending: bool,
    /// Opened at the folder it showed last; home if that fails.
    from_last: bool,
}

impl Default for State {
    fn default() -> Self {
        Self { waiting: 0, next_id: 0, listing: None, shown: Vec::new(), picked: BTreeSet::new(), places: Vec::new(), sort: SortBy::Name, ascending: true, from_last: false }
    }
}

/// A column heading: a flat button with the sort arrow.
struct Heading {
    button: gtk::Button,
    label: gtk::Label,
    arrow: gtk::Image,
    by: SortBy,
    title: &'static str,
}

pub struct Browser {
    dialog: adw::Dialog,
    toasts: adw::ToastOverlay,
    stack: gtk::Stack,
    status: adw::StatusPage,
    list: gtk::ListBox,
    path: gtk::Label,
    up: gtk::Button,
    places: gtk::DropDown,
    spinner: adw::Spinner,
    receive: gtk::Button,
    search: gtk::SearchEntry,
    show_hidden: gtk::CheckButton,
    omitted: gtk::Label,
    dest_label: gtk::Label,
    dest: RefCell<PathBuf>,
    headings: Vec<Heading>,
    /// Column widths shared by the headings and the rows.
    size_group: gtk::SizeGroup,
    date_group: gtk::SizeGroup,
    tail_group: gtk::SizeGroup,
    /// The PC's fingerprint, for remembering its last folder.
    host_key: String,
    /// Setting the dropdown from code, not the user.
    quiet: Cell<bool>,
    state: RefCell<State>,
    ask: Ask,
}

impl Browser {
    pub fn open(parent: &impl IsA<gtk::Widget>, host_name: &str, host_key: &str, ask: Ask) -> Rc<Self> {
        let up = gtk::Button::builder().icon_name("go-up-symbolic").tooltip_text("Parent folder").sensitive(false).build();
        let places = gtk::DropDown::from_strings(&["Go to…"]);
        places.set_tooltip_text(Some("Folders on this PC"));
        let receive = gtk::Button::builder().label("Receive").css_classes(["suggested-action"]).sensitive(false).build();
        let spinner = adw::Spinner::builder().visible(false).build();
        let header = adw::HeaderBar::new();
        header.pack_start(&up);
        header.pack_start(&places);
        header.pack_end(&receive);
        header.pack_end(&spinner);

        let path = gtk::Label::builder()
            .xalign(0.0)
            .selectable(true)
            .ellipsize(gtk::pango::EllipsizeMode::Start)
            .margin_start(12)
            .margin_end(12)
            .margin_top(6)
            .margin_bottom(6)
            .css_classes(["dim-label", "monospace"])
            .build();
        let search = gtk::SearchEntry::builder()
            .placeholder_text("Search this folder")
            .hexpand(true)
            .margin_start(12)
            .margin_end(12)
            .margin_bottom(6)
            .build();
        search.update_property(&[gtk::accessible::Property::Label("Search this folder by name")]);

        let size_group = gtk::SizeGroup::new(gtk::SizeGroupMode::Horizontal);
        let date_group = gtk::SizeGroup::new(gtk::SizeGroupMode::Horizontal);
        let tail_group = gtk::SizeGroup::new(gtk::SizeGroupMode::Horizontal);
        let heading = |title: &'static str, by: SortBy, xalign: f32| {
            let label = gtk::Label::builder().label(title).xalign(xalign).hexpand(true).css_classes(["caption-heading"]).build();
            let arrow = gtk::Image::builder().pixel_size(12).visible(false).build();
            let inner = gtk::Box::builder().spacing(4).build();
            if xalign > 0.5 {
                inner.append(&arrow);
                inner.append(&label);
            } else {
                inner.append(&label);
                inner.append(&arrow);
            }
            let button = gtk::Button::builder().child(&inner).css_classes(["flat"]).tooltip_text(format!("Sort by {}", title.to_lowercase())).build();
            Heading { button, label, arrow, by, title }
        };
        let headings = vec![heading("Name", SortBy::Name, 0.0), heading("Size", SortBy::Size, 1.0), heading("Modified", SortBy::Modified, 1.0)];
        headings[0].button.set_hexpand(true);
        size_group.add_widget(&headings[1].button);
        date_group.add_widget(&headings[2].button);
        let tail = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        tail_group.add_widget(&tail);
        let heading_line = gtk::Box::builder().spacing(4).margin_start(4).margin_end(4).build();
        for h in &headings {
            heading_line.append(&h.button);
        }
        heading_line.append(&tail);
        // In a list of its own, so it lines up with the rows' padding.
        let heading_list = gtk::ListBox::builder().selection_mode(gtk::SelectionMode::None).css_classes(["navigation-sidebar"]).build();
        heading_list.append(&gtk::ListBoxRow::builder().child(&heading_line).activatable(false).focusable(false).build());

        let list = gtk::ListBox::builder().selection_mode(gtk::SelectionMode::None).css_classes(["navigation-sidebar"]).build();
        let scroller = gtk::ScrolledWindow::builder().child(&list).vexpand(true).hscrollbar_policy(gtk::PolicyType::Never).build();
        let status = adw::StatusPage::builder().icon_name("folder-open-symbolic").title("Loading…").build();
        let stack = gtk::Stack::new();
        stack.add_named(&scroller, Some("list"));
        stack.add_named(&status, Some("status"));
        stack.set_visible_child_name("status");

        let show_hidden = gtk::CheckButton::with_label("Show hidden files");
        let omitted = gtk::Label::builder().hexpand(true).xalign(1.0).css_classes(["dim-label"]).build();
        let footer = gtk::Box::builder().spacing(12).margin_start(12).margin_end(12).margin_top(6).margin_bottom(6).build();
        footer.append(&show_hidden);
        footer.append(&omitted);

        // Where the files go on this PC.
        let dest = receive_dir();
        let dest_label = gtk::Label::builder()
            .label(dest.display().to_string())
            .tooltip_text(dest.display().to_string())
            .xalign(0.0)
            .hexpand(true)
            .ellipsize(gtk::pango::EllipsizeMode::Start)
            .css_classes(["monospace"])
            .build();
        let change = gtk::Button::builder().label("Change…").tooltip_text("Choose the folder on this PC the files are saved in").build();
        let save_row = gtk::Box::builder().spacing(12).margin_start(12).margin_end(12).margin_top(6).margin_bottom(6).build();
        save_row.append(&gtk::Image::from_icon_name("folder-download-symbolic"));
        save_row.append(&gtk::Label::builder().label("Save to").css_classes(["dim-label"]).build());
        save_row.append(&dest_label);
        save_row.append(&change);

        let body = gtk::Box::builder().orientation(gtk::Orientation::Vertical).build();
        body.append(&path);
        body.append(&search);
        body.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
        body.append(&heading_list);
        body.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
        body.append(&stack);
        body.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
        body.append(&footer);
        body.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
        body.append(&save_row);
        let toasts = adw::ToastOverlay::new();
        toasts.set_child(Some(&body));
        let view = adw::ToolbarView::new();
        view.add_top_bar(&header);
        view.set_content(Some(&toasts));
        let dialog = adw::Dialog::builder()
            .title(format!("Receive files from {host_name}"))
            .content_width(720)
            .content_height(640)
            .child(&view)
            .build();
        // Typing anywhere in the dialog searches.
        search.set_key_capture_widget(Some(&dialog));

        let b = Rc::new(Self {
            dialog,
            toasts,
            stack,
            status,
            list,
            path,
            up,
            places,
            spinner,
            receive,
            search,
            show_hidden,
            omitted,
            dest_label,
            dest: RefCell::new(dest),
            headings,
            size_group,
            date_group,
            tail_group,
            host_key: host_key.to_string(),
            quiet: Cell::new(false),
            state: RefCell::default(),
            ask,
        });

        let weak = Rc::downgrade(&b);
        b.up.connect_clicked(move |_| {
            if let Some(b) = weak.upgrade() {
                let parent = b.state.borrow().listing.as_ref().and_then(|l| l.parent.clone());
                if let Some(p) = parent {
                    b.request(p, None);
                }
            }
        });
        let weak = Rc::downgrade(&b);
        b.places.connect_selected_notify(move |d| {
            let Some(b) = weak.upgrade() else { return };
            if b.quiet.get() || d.selected() == 0 {
                return;
            }
            let path = b.state.borrow().places.get(d.selected() as usize - 1).cloned();
            if let Some(p) = path {
                b.request(p, None);
            }
            b.reset_places();
        });
        let weak = Rc::downgrade(&b);
        b.list.connect_row_activated(move |_, row| {
            let Some(b) = weak.upgrade() else { return };
            let entry = b.state.borrow().shown.get(row.index() as usize).cloned();
            match entry {
                Some(e) if e.dir => {
                    let dir = b.state.borrow().listing.as_ref().map(|l| l.path.clone()).unwrap_or_default();
                    b.request(dir, Some(e.name));
                }
                Some(e) => {
                    let on = !b.state.borrow().picked.contains(&e.name);
                    b.pick(&e.name, on);
                    if let Some(check) = row.child().and_then(|c| c.last_child()).and_then(|t| t.first_child()).and_downcast::<gtk::CheckButton>() {
                        check.set_active(on);
                    }
                }
                None => {}
            }
        });
        let weak = Rc::downgrade(&b);
        b.show_hidden.connect_toggled(move |_| {
            if let Some(b) = weak.upgrade() {
                b.fill();
            }
        });
        let weak = Rc::downgrade(&b);
        b.search.connect_search_changed(move |_| {
            if let Some(b) = weak.upgrade() {
                b.fill();
            }
        });
        let weak = Rc::downgrade(&b);
        b.search.connect_activate(move |_| {
            // Enter opens the only folder left, as in a file manager.
            let Some(b) = weak.upgrade() else { return };
            let only = {
                let s = b.state.borrow();
                (s.shown.len() == 1 && s.shown[0].dir).then(|| (s.listing.as_ref().map(|l| l.path.clone()).unwrap_or_default(), s.shown[0].name.clone()))
            };
            if let Some((dir, name)) = only {
                b.request(dir, Some(name));
            }
        });
        for h in &b.headings {
            let (weak, by) = (Rc::downgrade(&b), h.by);
            h.button.connect_clicked(move |_| {
                if let Some(b) = weak.upgrade() {
                    b.sort_by(by);
                }
            });
        }
        b.show_sort();
        let weak = Rc::downgrade(&b);
        b.receive.connect_clicked(move |_| {
            let Some(b) = weak.upgrade() else { return };
            let (dir, items) = {
                let s = b.state.borrow();
                let entries = s.listing.as_ref().map(|l| l.entries.as_slice()).unwrap_or_default();
                let items: Vec<(String, bool)> =
                    s.picked.iter().filter_map(|n| entries.iter().find(|e| &e.name == n)).map(|e| (e.name.clone(), e.dir)).collect();
                (s.listing.as_ref().map(|l| l.path.clone()).unwrap_or_default(), items)
            };
            if !items.is_empty() {
                (b.ask.take)(dir, items, b.dest.borrow().clone());
                b.dialog.close();
            }
        });
        let weak = Rc::downgrade(&b);
        change.connect_clicked(move |_| {
            if let Some(b) = weak.upgrade() {
                b.choose_dest();
            }
        });
        let weak = Rc::downgrade(&b);
        b.dialog.connect_closed(move |_| {
            if let Some(b) = weak.upgrade() {
                (b.ask.closed)();
            }
        });

        b.dialog.present(Some(parent));
        // Where it was last for this PC, else home.
        let last = ac_remote::config::ClientConfig::load().ok().and_then(|c| c.receive_last.get(host_key).cloned()).unwrap_or_default();
        b.state.borrow_mut().from_last = !last.is_empty();
        b.request(last, None);
        b
    }

    /// Asks for the folder on this PC to save in, and remembers it.
    fn choose_dest(self: &Rc<Self>) {
        let dialog = gtk::FileDialog::builder().title("Save Received Files To").accept_label("Select").modal(true).build();
        let current = self.dest.borrow().clone();
        if current.is_dir() {
            dialog.set_initial_folder(Some(&gtk::gio::File::for_path(&current)));
        }
        let parent = self.dialog.root().and_downcast::<gtk::Window>();
        let weak = Rc::downgrade(self);
        dialog.select_folder(parent.as_ref(), gtk::gio::Cancellable::NONE, move |r| {
            let (Some(b), Ok(f)) = (weak.upgrade(), r) else { return };
            let Some(p) = f.path() else { return };
            b.dest_label.set_label(&p.display().to_string());
            b.dest_label.set_tooltip_text(Some(&p.display().to_string()));
            *b.dest.borrow_mut() = p.clone();
            let mut cfg = ac_remote::config::ClientConfig::load().unwrap_or_default();
            cfg.receive_dir = p.display().to_string();
            if let Err(e) = cfg.save() {
                b.toasts.add_toast(adw::Toast::new(&format!("Used this time only: {e:#}")));
            }
        });
    }

    pub fn close(&self) {
        self.dialog.close();
    }

    fn request(&self, dir: String, name: Option<String>) {
        let id = {
            let mut s = self.state.borrow_mut();
            s.next_id += 1;
            s.waiting = s.next_id;
            s.waiting
        };
        self.spinner.set_visible(true);
        (self.ask.list)(id, dir, name);
    }

    /// The PC's answer to a listing request.
    pub fn listing(self: &Rc<Self>, id: u64, result: Result<Listing, String>) {
        if id != self.state.borrow().waiting {
            return;
        }
        self.spinner.set_visible(false);
        let listing = match result {
            Ok(l) => l,
            Err(e) => {
                let first = self.state.borrow().listing.is_none();
                if first && std::mem::take(&mut self.state.borrow_mut().from_last) {
                    // The folder it was in last is gone (or out of reach): home.
                    self.request(String::new(), None);
                } else if !first {
                    self.toasts.add_toast(adw::Toast::builder().title(glib::markup_escape_text(&e)).timeout(5).build());
                } else {
                    self.status.set_icon_name(Some("dialog-warning-symbolic"));
                    self.status.set_title("Can't show this PC's files");
                    self.status.set_description(Some(&glib::markup_escape_text(&e)));
                    self.stack.set_visible_child_name("status");
                }
                return;
            }
        };
        if self.state.borrow().places.is_empty() && !listing.places.is_empty() {
            let names: Vec<&str> = std::iter::once("Go to…").chain(listing.places.iter().map(|p| p.name.as_str())).collect();
            self.quiet.set(true);
            self.places.set_model(Some(&gtk::StringList::new(&names)));
            self.quiet.set(false);
            self.state.borrow_mut().places = listing.places.iter().map(|p| p.path.clone()).collect();
        }
        self.path.set_label(&listing.path);
        self.path.set_tooltip_text(Some(&listing.path));
        self.up.set_sensitive(listing.parent.is_some());
        self.omitted.set_label(&match listing.omitted {
            0 => String::new(),
            n => format!("{n} more not shown"),
        });
        self.remember(&listing.path);
        let moved = self.state.borrow().listing.as_ref().is_some_and(|l| l.path != listing.path);
        {
            let mut s = self.state.borrow_mut();
            s.listing = Some(listing);
            s.picked.clear();
        }
        // A search is for the folder it was typed in.
        if moved && !self.search.text().is_empty() {
            self.search.set_text("");
        }
        self.fill();
    }

    /// The folder to open at next time, for this PC.
    fn remember(&self, path: &str) {
        let mut cfg = ac_remote::config::ClientConfig::load().unwrap_or_default();
        if cfg.receive_last.get(&self.host_key).map(String::as_str) == Some(path) {
            return;
        }
        cfg.receive_last.insert(self.host_key.clone(), path.to_string());
        if let Err(e) = cfg.save() {
            tracing::warn!("remembering the folder: {e:#}");
        }
    }

    /// Back to "Go to…", once the dropdown's handler has returned.
    fn reset_places(&self) {
        let d = self.places.clone();
        glib::idle_add_local_once(move || d.set_selected(0));
    }

    fn sort_by(self: &Rc<Self>, by: SortBy) {
        {
            let mut s = self.state.borrow_mut();
            if s.sort == by {
                s.ascending = !s.ascending;
            } else {
                s.sort = by;
                s.ascending = by.starts_ascending();
            }
        }
        self.show_sort();
        self.fill();
    }

    /// The arrow on the heading sorted by.
    fn show_sort(&self) {
        let (by, ascending) = {
            let s = self.state.borrow();
            (s.sort, s.ascending)
        };
        for h in &self.headings {
            let on = h.by == by;
            h.arrow.set_visible(on);
            h.arrow.set_icon_name(Some(if ascending { "pan-up-symbolic" } else { "pan-down-symbolic" }));
            h.label.set_css_classes(if on { &["caption-heading"] } else { &["caption-heading", "dim-label"] });
            let order = match (h.by, ascending) {
                (SortBy::Name, true) => "A to Z",
                (SortBy::Name, false) => "Z to A",
                (SortBy::Size, true) => "smallest first",
                (SortBy::Size, false) => "largest first",
                (SortBy::Modified, true) => "oldest first",
                (SortBy::Modified, false) => "newest first",
            };
            let tip = if on { format!("Sorted by {}, {order}: click to reverse", h.title.to_lowercase()) } else { format!("Sort by {}", h.title.to_lowercase()) };
            h.button.set_tooltip_text(Some(&tip));
        }
    }

    fn pick(&self, name: &str, on: bool) {
        {
            let mut s = self.state.borrow_mut();
            if on {
                s.picked.insert(name.to_string());
            } else {
                s.picked.remove(name);
            }
        }
        self.update_receive();
    }

    fn update_receive(&self) {
        let n = self.state.borrow().picked.len();
        self.receive.set_sensitive(n > 0);
        self.receive.set_label(&match n {
            0 | 1 => "Receive".to_string(),
            n => format!("Receive {n} items"),
        });
    }

    /// Rows for the current listing.
    fn fill(self: &Rc<Self>) {
        while let Some(row) = self.list.first_child() {
            self.list.remove(&row);
        }
        let hidden = self.show_hidden.is_active();
        let search = self.search.text().to_string();
        let shown: Vec<DirEntry> = {
            let mut s = self.state.borrow_mut();
            let visible: Vec<&DirEntry> = s.listing.iter().flat_map(|l| l.entries.iter()).filter(|e| hidden || !e.hidden).collect();
            // Ticks on hidden files no longer shown don't count; those a
            // search hides do.
            let keep: BTreeSet<String> = visible.iter().map(|e| e.name.clone()).collect();
            let mut shown: Vec<DirEntry> = visible.into_iter().filter(|e| matches(e, &search)).cloned().collect();
            shown.sort_by(|a, b| compare(a, b, s.sort, s.ascending));
            s.picked.retain(|n| keep.contains(n));
            shown
        };
        for e in &shown {
            self.list.append(&self.row(e));
        }
        let empty = shown.is_empty();
        self.state.borrow_mut().shown = shown;
        if empty {
            let searching = !search.trim().is_empty();
            self.status.set_icon_name(Some(if searching { "edit-find-symbolic" } else { "folder-symbolic" }));
            self.status.set_title(if searching { "No matches" } else { "Nothing here" });
            self.status.set_description(searching.then(|| format!("Nothing in this folder is called “{}”", glib::markup_escape_text(search.trim()))).as_deref());
            self.stack.set_visible_child_name("status");
        } else {
            self.stack.set_visible_child_name("list");
        }
        self.update_receive();
    }

    fn row(self: &Rc<Self>, e: &DirEntry) -> gtk::ListBoxRow {
        let icon = gtk::Image::from_icon_name(if e.dir { "folder-symbolic" } else { "text-x-generic-symbolic" });
        let name = gtk::Label::builder().label(&e.name).xalign(0.0).hexpand(true).ellipsize(gtk::pango::EllipsizeMode::Middle).tooltip_text(&e.name).build();
        if e.hidden {
            name.add_css_class("dim-label");
        }
        let when = e
            .modified
            .and_then(|t| glib::DateTime::from_unix_local(t as i64).ok())
            .and_then(|d| d.format("%e %b %Y  %H:%M").ok())
            .map(|s| s.trim().to_string())
            .unwrap_or_default();
        let size = if e.dir { String::new() } else { glib::format_size(e.size).to_string() };
        let size = gtk::Label::builder().label(size).xalign(1.0).css_classes(["dim-label", "numeric"]).build();
        let when = gtk::Label::builder().label(when).xalign(1.0).css_classes(["dim-label", "numeric"]).build();
        self.size_group.add_widget(&size);
        self.date_group.add_widget(&when);
        let line = gtk::Box::builder().spacing(10).margin_top(4).margin_bottom(4).margin_start(4).margin_end(4).build();
        line.append(&icon);
        line.append(&name);
        line.append(&size);
        line.append(&when);
        // Folders can be ticked too: they come with everything in them.
        let check = gtk::CheckButton::new();
        check.set_tooltip_text(Some(if e.dir { "Receive this folder and everything in it" } else { "Receive this file" }));
        check.update_property(&[gtk::accessible::Property::Label(&format!("Receive {}", e.name))]);
        check.set_active(self.state.borrow().picked.contains(&e.name));
        let file = e.name.clone();
        let weak = Rc::downgrade(self);
        check.connect_toggled(move |c| {
            if let Some(b) = weak.upgrade() {
                b.pick(&file, c.is_active());
            }
        });
        let tail = gtk::Box::builder().spacing(6).build();
        tail.append(&check);
        let chevron = gtk::Image::from_icon_name("go-next-symbolic");
        // Kept on files too, unseen, so the columns line up.
        chevron.set_opacity(if e.dir { 1.0 } else { 0.0 });
        tail.append(&chevron);
        self.tail_group.add_widget(&tail);
        line.append(&tail);
        gtk::ListBoxRow::builder().child(&line).activatable(true).build()
    }
}

/// The folder received files go to: the one chosen last, or Downloads.
pub fn receive_dir() -> PathBuf {
    let chosen = ac_remote::config::ClientConfig::load().map(|c| c.receive_dir).unwrap_or_default();
    let chosen = chosen.trim();
    if chosen.is_empty() { ac_remote::files::downloads_dir() } else { PathBuf::from(chosen) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(name: &str, dir: bool, size: u64, modified: u64) -> DirEntry {
        DirEntry { name: name.into(), dir, hidden: false, size, modified: Some(modified) }
    }

    fn sorted(by: SortBy, ascending: bool) -> Vec<String> {
        let mut v = vec![entry("b.txt", false, 10, 300), entry("Zeta", true, 0, 100), entry("a.txt", false, 99, 100), entry("alpha", true, 0, 500)];
        v.sort_by(|a, b| compare(a, b, by, ascending));
        v.into_iter().map(|e| e.name).collect()
    }

    #[test]
    fn folders_stay_first_whatever_the_column() {
        assert_eq!(sorted(SortBy::Name, true), ["alpha", "Zeta", "a.txt", "b.txt"]);
        assert_eq!(sorted(SortBy::Name, false), ["Zeta", "alpha", "b.txt", "a.txt"]);
        assert_eq!(sorted(SortBy::Size, false), ["Zeta", "alpha", "a.txt", "b.txt"]);
        assert_eq!(sorted(SortBy::Modified, false), ["alpha", "Zeta", "b.txt", "a.txt"]);
        assert_eq!(sorted(SortBy::Modified, true), ["Zeta", "alpha", "a.txt", "b.txt"]);
    }

    #[test]
    fn search_ignores_case() {
        let e = entry("Holiday Photos", true, 0, 0);
        assert!(matches(&e, "photo"));
        assert!(matches(&e, "  "));
        assert!(!matches(&e, "video"));
    }
}
