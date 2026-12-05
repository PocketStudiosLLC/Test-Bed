//! One device slot in the dashboard: header, live mirror (or a placeholder
//! while not streaming), telemetry and actions.

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::rc::Rc;

use ac_core::{DeviceStats, SlotId, TransportKind};
use ac_device::transfer::human_bytes;
use ac_device::{AppKind, CrashView, DisplayView, PerfSample, PhaseView, SlotView, StreamView, TransferView};
use adw::prelude::*;
use gtk::glib;

/// Samples kept for a tile's graph.
const PERF_HISTORY: usize = 90;
/// An app action's result stays on the tile this long.
const RESULT_SHOWN_S: u32 = 10;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CardAction {
    AddDevice,
    Reconnect,
    Cancel,
    Disconnect,
    Forget,
    Focus,
    RetryStream,
    /// The Mirror clicks checkbox changed.
    BroadcastTarget(bool),
    /// The "keep screen on" toggle changed.
    StayAwake(bool),
    /// Use this phone as a monitor for the PC.
    Monitor(bool),
    /// Its touches control the PC's pointer.
    MonitorTouch(bool),
    MonitorPortrait(bool),
    SendFiles,
    SendFolder,
    /// The PC's clipboard onto this phone, pasted into the focused field.
    PasteClipboard,
    /// The PC's clipboard typed out, for fields that refuse a paste.
    TypeClipboard,
    /// This phone's clipboard onto the PC's.
    CopyPhoneClipboard,
    /// Pick the folder on the phone that sent files go to.
    ChooseSendDir,
    /// Browse the phone and copy files and folders from it to this PC.
    Receive,
    CancelTransfers,
    /// A new name typed over the title; empty = the phone's model name.
    Rename(String),
    UpdateHelper,
}

pub struct SlotCard {
    pub root: gtk::Box,
    title: gtk::Label,
    /// The title, or the entry that renames the phone.
    title_stack: gtk::Stack,
    /// The phone is saved, so it can be renamed.
    renameable: Rc<Cell<bool>>,
    badge: gtk::Label,
    frame_icon: gtk::Image,
    spinner: gtk::Spinner,
    status: gtk::Label,
    /// "Android 11 · address · TLS · 30 fps · … · 720×1600" on one line.
    detail: gtk::Label,
    detail_text: RefCell<String>,
    video_text: RefCell<String>,
    serial: RefCell<String>,
    show_video: Cell<bool>,
    stats_row: gtk::Box,
    battery_icon: gtk::Image,
    battery: gtk::Label,
    wifi_icon: gtk::Image,
    wifi: gtk::Label,
    rtt: gtk::Label,
    primary: gtk::Button,
    forget: gtk::Button,
    focus: gtk::Button,
    retry: gtk::Button,
    frame_stack: gtk::Stack,
    pub picture: gtk::Picture,
    target: gtk::CheckButton,
    target_warning: gtk::Image,
    send: gtk::MenuButton,
    clipboard: gtk::MenuButton,
    /// "Saves to /sdcard/Download" in the send menu.
    send_dir: gtk::Label,
    stay_awake: gtk::ToggleButton,
    monitor: gtk::ToggleButton,
    monitor_touch: gtk::ToggleButton,
    monitor_portrait: gtk::ToggleButton,
    warning: gtk::Label,
    helper_row: gtk::Box,
    helper_label: gtk::Label,
    /// Set while `update` moves the toggle, so it doesn't echo a command.
    syncing: Rc<Cell<bool>>,
    drop_hint: gtk::Label,
    transfer_row: gtk::Box,
    transfer_label: gtk::Label,
    transfer_bar: gtk::ProgressBar,
    phase: Rc<Cell<PhaseView>>,
    /// "Pixel 8, streaming" for the accessible description.
    a11y: RefCell<String>,
    // ---- app testing ----
    rec: gtk::Label,
    crash_button: gtk::MenuButton,
    crash_list: gtk::Box,
    crashes: RefCell<Vec<CrashView>>,
    result: gtk::Label,
    result_gen: Rc<Cell<u64>>,
    perf_row: gtk::Box,
    perf_label: gtk::Label,
    perf_graph: gtk::DrawingArea,
    perf: Rc<RefCell<VecDeque<PerfSample>>>,
}

const MONITOR_TIP: &str = "Use this phone as a monitor for this PC";

fn monitor_status(d: &DisplayView) -> String {
    match d {
        DisplayView::Live { width, height, fps, kbps, encoder } => {
            format!("Monitor · {width}×{height} · {fps} fps · {:.1} Mbit/s · {encoder}", f64::from(*kbps) / 1000.0)
        }
        DisplayView::Waiting => "Monitor: waiting for the phone".into(),
        _ => "Starting the monitor…".into(),
    }
}

fn dim_label(text: &str) -> gtk::Label {
    let l = gtk::Label::builder().label(text).xalign(0.0).ellipsize(gtk::pango::EllipsizeMode::End).build();
    l.add_css_class("dim-label");
    l
}

impl SlotCard {
    pub fn new(slot: SlotId, on_action: Rc<dyn Fn(SlotId, CardAction)>, picture: gtk::Picture, video: gtk::Widget) -> Self {
        let root = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(8)
            .hexpand(true)
            .accessible_role(gtk::AccessibleRole::Group)
            .build();
        root.add_css_class("card");
        root.add_css_class("slot-card");

        // Header: slot number, name, state badge.
        let header = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        let number = gtk::Label::new(Some(&slot.to_string()));
        number.add_css_class("slot-number");
        // Mirror clicks (spec §4.10): ticked phones repeat each other's input.
        let target = gtk::CheckButton::builder()
            .tooltip_text("Mirror clicks: repeat input between this phone and the other ticked phones")
            .active(true)
            .visible(false)
            .build();
        target.update_property(&[gtk::accessible::Property::Label(&format!("Mirror clicks on slot {slot}"))]);
        let target_warning = gtk::Image::builder().icon_name("dialog-warning-symbolic").visible(false).build();
        target_warning.add_css_class("warning");
        let title = gtk::Label::builder().xalign(0.0).hexpand(true).ellipsize(gtk::pango::EllipsizeMode::End).build();
        title.add_css_class("heading");
        // Double-click the name to rename the phone.
        let title_entry = gtk::Entry::builder()
            .hexpand(true)
            .placeholder_text("Model name")
            .tooltip_text("Enter renames, Escape cancels; empty shows the phone's model name")
            .build();
        let title_stack = gtk::Stack::builder().hexpand(true).hhomogeneous(false).build();
        title_stack.add_named(&title, Some("label"));
        title_stack.add_named(&title_entry, Some("entry"));
        let renameable = Rc::new(Cell::new(false));
        {
            let (stack, entry, label, renameable) = (title_stack.clone(), title_entry.clone(), title.clone(), renameable.clone());
            let dbl = gtk::GestureClick::new();
            dbl.connect_pressed(move |g, n, _, _| {
                if n == 2 && renameable.get() {
                    // Not the header's double-click (focus view).
                    g.set_state(gtk::EventSequenceState::Claimed);
                    entry.set_text(&label.label());
                    stack.set_visible_child_name("entry");
                    entry.grab_focus();
                }
            });
            title.add_controller(dbl);
        }
        {
            // Enter or leaving the field renames; Escape cancels.
            let (stack, label) = (title_stack.clone(), title.clone());
            let on_action = on_action.clone();
            let commit = Rc::new(move |entry: &gtk::Entry| {
                if stack.visible_child_name().as_deref() != Some("entry") {
                    return;
                }
                stack.set_visible_child_name("label");
                let alias = entry.text().trim().to_owned();
                if alias != label.label().as_str() {
                    on_action(slot, CardAction::Rename(alias));
                }
            });
            let c = commit.clone();
            title_entry.connect_activate(move |e| c(e));
            let focus = gtk::EventControllerFocus::new();
            let (c, entry) = (commit, title_entry.clone());
            focus.connect_leave(move |_| c(&entry));
            title_entry.add_controller(focus);
            let stack = title_stack.clone();
            let keys = gtk::EventControllerKey::new();
            keys.connect_key_pressed(move |_, key, _, _| {
                if key == gtk::gdk::Key::Escape {
                    stack.set_visible_child_name("label");
                    return glib::Propagation::Stop;
                }
                glib::Propagation::Proceed
            });
            title_entry.add_controller(keys);
        }
        let badge = gtk::Label::new(None);
        badge.add_css_class("badge");
        header.append(&number);
        header.append(&target);
        header.append(&target_warning);
        header.append(&title_stack);
        // Recording indicator and the crash/ANR badge (app testing).
        let rec = gtk::Label::builder().label("● REC").tooltip_text("Recording this phone's screen").visible(false).build();
        rec.add_css_class("rec-badge");
        let crash_list = gtk::Box::new(gtk::Orientation::Vertical, 6);
        let crash_scroll = gtk::ScrolledWindow::builder()
            .child(&crash_list)
            .hscrollbar_policy(gtk::PolicyType::Never)
            .propagate_natural_height(true)
            .max_content_height(420)
            .min_content_width(420)
            .build();
        let crash_popover = gtk::Popover::builder().child(&crash_scroll).build();
        let crash_button = gtk::MenuButton::builder().popover(&crash_popover).visible(false).build();
        crash_button.add_css_class("crash-badge");
        crash_button.add_css_class("flat");
        header.append(&rec);
        header.append(&crash_button);
        header.append(&badge);
        let focus = gtk::Button::from_icon_name("view-fullscreen-symbolic");
        focus.set_tooltip_text(Some("Focus this phone (Alt+F)"));
        focus.add_css_class("flat");
        focus.set_visible(false);
        // Send Files… / Send Folder… (spec §5.1 internal picker), where they
        // go on the phone, and receiving from it.
        let send_popover = gtk::Popover::new();
        let send_menu = gtk::Box::new(gtk::Orientation::Vertical, 0);
        let item = |child: &gtk::Widget, action: CardAction| {
            let b = gtk::Button::builder().child(child).build();
            b.add_css_class("flat");
            let (on_action, popover) = (on_action.clone(), send_popover.clone());
            b.connect_clicked(move |_| {
                popover.popdown();
                on_action(slot, action.clone());
            });
            b
        };
        let text = |label: &str| gtk::Label::builder().label(label).xalign(0.0).build().upcast::<gtk::Widget>();
        send_menu.append(&item(&text("Send Files…"), CardAction::SendFiles));
        send_menu.append(&item(&text("Send Folder…"), CardAction::SendFolder));
        let send_dir = dim_label("");
        send_dir.add_css_class("caption");
        send_dir.set_max_width_chars(28);
        let dir_box = gtk::Box::new(gtk::Orientation::Vertical, 2);
        dir_box.append(&text("Folder on the Phone…"));
        dir_box.append(&send_dir);
        let dir_item = item(dir_box.upcast_ref(), CardAction::ChooseSendDir);
        dir_item.set_tooltip_text(Some("Choose where files sent to this phone are saved"));
        send_menu.append(&dir_item);
        send_menu.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
        let receive_item = item(&text("Receive from Phone…"), CardAction::Receive);
        receive_item.set_tooltip_text(Some("Copy files and folders from this phone to this PC"));
        send_menu.append(&receive_item);
        send_popover.set_child(Some(&send_menu));
        let send = gtk::MenuButton::builder()
            .icon_name("document-send-symbolic")
            .tooltip_text("Send or receive files (or drop files on the phone)")
            .popover(&send_popover)
            .visible(false)
            .build();
        send.add_css_class("flat");
        // Copy and paste between the PC and this phone.
        let clip_popover = gtk::Popover::new();
        let clip_menu = gtk::Box::new(gtk::Orientation::Vertical, 0);
        for (label, action) in [
            ("Paste PC clipboard here (Alt+V)", CardAction::PasteClipboard),
            ("Type PC clipboard (Alt+Shift+V)", CardAction::TypeClipboard),
            ("Copy phone clipboard to PC", CardAction::CopyPhoneClipboard),
        ] {
            let b = gtk::Button::builder().label(label).build();
            b.add_css_class("flat");
            b.child().and_downcast::<gtk::Label>().inspect(|l| l.set_xalign(0.0));
            let (on_action, popover) = (on_action.clone(), clip_popover.clone());
            b.connect_clicked(move |_| {
                popover.popdown();
                on_action(slot, action.clone());
            });
            clip_menu.append(&b);
        }
        clip_popover.set_child(Some(&clip_menu));
        let clipboard = gtk::MenuButton::builder()
            .icon_name("edit-paste-symbolic")
            .tooltip_text("Copy and paste between the PC and this phone. Copying on the PC also puts it on every mirrored phone")
            .popover(&clip_popover)
            .visible(false)
            .build();
        clipboard.add_css_class("flat");
        let stay_awake = gtk::ToggleButton::builder()
            .icon_name("display-brightness-symbolic")
            .tooltip_text("Keep screen on: the phone's screen never turns off by itself")
            .visible(false)
            .build();
        stay_awake.add_css_class("flat");
        stay_awake.add_css_class("stay-awake");
        stay_awake.update_property(&[gtk::accessible::Property::Label("Keep screen on")]);
        let syncing = Rc::new(Cell::new(false));
        {
            let (on_action, syncing) = (on_action.clone(), syncing.clone());
            stay_awake.connect_toggled(move |b| {
                if !syncing.get() {
                    on_action(slot, CardAction::StayAwake(b.is_active()));
                }
            });
        }
        // Monitor mode (spec2 §5), and two options shown while it is on.
        let toggle = |icon: &str, tip: &str, name: &str, action: fn(bool) -> CardAction| {
            let b = gtk::ToggleButton::builder().icon_name(icon).tooltip_text(tip).visible(false).build();
            b.add_css_class("flat");
            b.update_property(&[gtk::accessible::Property::Label(name)]);
            let (on_action, syncing) = (on_action.clone(), syncing.clone());
            b.connect_toggled(move |b| {
                if !syncing.get() {
                    on_action(slot, action(b.is_active()));
                }
            });
            b
        };
        let monitor = toggle("video-display-symbolic", MONITOR_TIP, "Use as a monitor for this PC", CardAction::Monitor);
        let monitor_touch = toggle(
            "input-mouse-symbolic",
            "Touch controls this PC's pointer on this monitor: tap to click, drag, hold to right-click, two fingers to scroll",
            "Touch controls this PC",
            CardAction::MonitorTouch,
        );
        let monitor_portrait = toggle("object-rotate-right-symbolic", "Portrait monitor", "Portrait monitor", CardAction::MonitorPortrait);
        header.append(&stay_awake);
        header.append(&monitor_portrait);
        header.append(&monitor_touch);
        header.append(&monitor);
        header.append(&clipboard);
        header.append(&send);
        header.append(&focus);

        // The mirror, or a placeholder while not streaming.
        let frame = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(10).vexpand(true).valign(gtk::Align::Fill).build();
        let inner = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(10).vexpand(true).valign(gtk::Align::Center).build();
        let frame_icon = gtk::Image::from_icon_name("phone-symbolic");
        frame_icon.set_pixel_size(56);
        frame_icon.add_css_class("dim-label");
        let spinner = gtk::Spinner::new();
        let status = gtk::Label::builder().wrap(true).justify(gtk::Justification::Center).max_width_chars(22).build();
        inner.append(&frame_icon);
        inner.append(&spinner);
        inner.append(&status);
        let retry = gtk::Button::builder().label("Retry mirroring").halign(gtk::Align::Center).visible(false).build();
        inner.append(&retry);
        frame.append(&inner);
        frame.add_css_class("phone-frame");
        let frame_stack = gtk::Stack::builder().vexpand(true).transition_type(gtk::StackTransitionType::Crossfade).build();
        frame_stack.add_named(&frame, Some("placeholder"));
        video.add_css_class("video-frame");
        frame_stack.add_named(&video, Some("video"));
        // Shown while files are dragged over the tile.
        let drop_hint = gtk::Label::builder()
            .wrap(true)
            .justify(gtk::Justification::Center)
            .halign(gtk::Align::Center)
            .valign(gtk::Align::Center)
            .can_target(false)
            .visible(false)
            .build();
        drop_hint.add_css_class("drop-hint");
        let frame_overlay = gtk::Overlay::builder().child(&frame_stack).vexpand(true).build();
        frame_overlay.add_overlay(&drop_hint);

        // Transfer progress (spec §5.7): never covers the mirror.
        let transfer_row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        transfer_row.add_css_class("transfer-row");
        let transfer_col = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(3).hexpand(true).valign(gtk::Align::Center).build();
        let transfer_label = dim_label("");
        transfer_label.add_css_class("caption");
        transfer_label.add_css_class("numeric");
        let transfer_bar = gtk::ProgressBar::new();
        transfer_col.append(&transfer_label);
        transfer_col.append(&transfer_bar);
        let transfer_cancel = gtk::Button::from_icon_name("window-close-symbolic");
        transfer_cancel.set_tooltip_text(Some("Cancel transfers"));
        transfer_cancel.add_css_class("flat");
        transfer_cancel.add_css_class("circular");
        transfer_cancel.set_valign(gtk::Align::Center);
        {
            let on_action = on_action.clone();
            transfer_cancel.connect_clicked(move |_| on_action(slot, CardAction::CancelTransfers));
        }
        transfer_row.append(&transfer_col);
        transfer_row.append(&transfer_cancel);
        transfer_row.set_visible(false);

        // How the last app action went (Install, Launch, …).
        let result = gtk::Label::builder().wrap(true).xalign(0.0).visible(false).build();
        result.add_css_class("caption");
        result.add_css_class("result-chip");

        // Performance graph: frame rate (accent) and CPU (orange).
        let perf: Rc<RefCell<VecDeque<PerfSample>>> = Rc::default();
        let perf_graph = gtk::DrawingArea::builder().content_height(34).hexpand(true).build();
        perf_graph.add_css_class("perf-graph");
        {
            let perf = perf.clone();
            perf_graph.set_draw_func(move |area, cr, w, h| draw_perf(area, cr, w, h, &perf.borrow()));
        }
        let perf_label = dim_label("");
        perf_label.add_css_class("caption");
        perf_label.add_css_class("numeric");
        let perf_row = gtk::Box::new(gtk::Orientation::Vertical, 2);
        perf_row.append(&perf_graph);
        perf_row.append(&perf_label);
        perf_row.set_visible(false);

        let detail = dim_label("");
        detail.add_css_class("caption");
        let warning = gtk::Label::builder().wrap(true).xalign(0.0).visible(false).build();
        warning.add_css_class("caption");
        warning.add_css_class("warning");
        // An older helper app on the phone: offer the shipped one.
        let helper_row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        let helper_label = gtk::Label::builder().wrap(true).xalign(0.0).hexpand(true).build();
        helper_label.add_css_class("caption");
        let helper_button = gtk::Button::builder().label("Update").valign(gtk::Align::Center).build();
        helper_button.add_css_class("pill");
        {
            let on_action = on_action.clone();
            helper_button.connect_clicked(move |_| on_action(slot, CardAction::UpdateHelper));
        }
        helper_row.append(&helper_label);
        helper_row.append(&helper_button);
        helper_row.set_visible(false);

        // Telemetry.
        let stats_row = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        stats_row.add_css_class("caption");
        let battery_icon = gtk::Image::from_icon_name("battery-level-50-symbolic");
        let battery = gtk::Label::new(None);
        let wifi_icon = gtk::Image::from_icon_name("network-wireless-signal-none-symbolic");
        wifi_icon.set_margin_start(8);
        let wifi = gtk::Label::new(None);
        let rtt = gtk::Label::builder().hexpand(true).xalign(1.0).build();
        rtt.add_css_class("numeric");
        for w in [
            battery_icon.upcast_ref::<gtk::Widget>(),
            battery.upcast_ref(),
            wifi_icon.upcast_ref(),
            wifi.upcast_ref(),
            rtt.upcast_ref(),
        ] {
            stats_row.append(w);
        }
        stats_row.set_visible(false);

        // Actions.
        let buttons = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        let primary = gtk::Button::builder().hexpand(true).build();
        primary.add_css_class("pill");
        let forget = gtk::Button::from_icon_name("user-trash-symbolic");
        forget.set_tooltip_text(Some("Forget this device"));
        forget.add_css_class("flat");
        buttons.append(&primary);
        buttons.append(&forget);

        let phase = Rc::new(Cell::new(PhaseView::Empty));
        {
            let (phase, on_action) = (phase.clone(), on_action.clone());
            primary.connect_clicked(move |_| {
                let action = match phase.get() {
                    PhaseView::Empty => CardAction::AddDevice,
                    PhaseView::Disconnected => CardAction::Reconnect,
                    PhaseView::Pairing | PhaseView::Connecting => CardAction::Cancel,
                    PhaseView::Online | PhaseView::Reconnecting => CardAction::Disconnect,
                };
                on_action(slot, action);
            });
        }
        {
            let on_action = on_action.clone();
            focus.connect_clicked(move |_| on_action(slot, CardAction::Focus));
        }
        {
            let on_action = on_action.clone();
            retry.connect_clicked(move |_| on_action(slot, CardAction::RetryStream));
        }
        {
            let on_action = on_action.clone();
            target.connect_toggled(move |b| on_action(slot, CardAction::BroadcastTarget(b.is_active())));
        }
        {
            // Double-clicking the header focuses the phone (spec §6.2).
            let on_action = on_action.clone();
            let dbl = gtk::GestureClick::new();
            dbl.connect_pressed(move |_, n, _, _| {
                if n == 2 {
                    on_action(slot, CardAction::Focus);
                }
            });
            header.add_controller(dbl);
        }
        forget.connect_clicked(move |_| on_action(slot, CardAction::Forget));

        root.append(&header);
        root.append(&frame_overlay);
        root.append(&transfer_row);
        root.append(&result);
        root.append(&perf_row);
        root.append(&warning);
        root.append(&helper_row);
        root.append(&detail);
        root.append(&stats_row);
        root.append(&buttons);

        let card = Self {
            root,
            title,
            title_stack,
            renameable,
            badge,
            frame_icon,
            spinner,
            status,
            detail,
            detail_text: RefCell::default(),
            video_text: RefCell::default(),
            serial: RefCell::default(),
            show_video: Cell::new(false),
            stats_row,
            battery_icon,
            battery,
            wifi_icon,
            wifi,
            rtt,
            primary,
            forget,
            focus,
            retry,
            frame_stack,
            picture,
            target,
            target_warning,
            send,
            clipboard,
            send_dir,
            stay_awake,
            monitor,
            monitor_touch,
            monitor_portrait,
            warning,
            helper_row,
            helper_label,
            syncing,
            drop_hint,
            transfer_row,
            transfer_label,
            transfer_bar,
            phase,
            a11y: RefCell::default(),
            rec,
            crash_button,
            crash_list,
            crashes: RefCell::default(),
            result,
            result_gen: Rc::default(),
            perf_row,
            perf_label,
            perf_graph,
            perf,
        };
        card.update(&SlotView {
            slot,
            phase: PhaseView::Empty,
            title: String::new(),
            device_id: None,
            model: None,
            manufacturer: None,
            sdk: None,
            addr: None,
            transport: TransportKind::Tls,
            detail: String::new(),
            error: None,
            stay_awake: None,
            warning: None,
            helper_update: None,
            stream: StreamView::Off,
            display: DisplayView::Off,
            display_blocked: None,
            display_view_only: false,
            display_portrait: false,
        });
        card
    }

    pub fn update(&self, v: &SlotView) {
        self.phase.set(v.phase);
        // A failed start has gone back to mirroring.
        let monitor_on = !matches!(v.display, DisplayView::Off | DisplayView::Failed(_));
        let (badge, class, primary, status) = match v.phase {
            PhaseView::Empty => ("Empty", "empty", "Add device", v.error.clone().unwrap_or_else(|| "No device".into())),
            PhaseView::Disconnected => (
                "Offline",
                "disconnected",
                "Connect",
                // While the Reconnect button searches, the step; then the result.
                if v.detail.is_empty() { v.error.clone().unwrap_or_else(|| "Disconnected".into()) } else { v.detail.clone() },
            ),
            PhaseView::Pairing => ("Pairing", "pairing", "Cancel", v.detail.clone()),
            PhaseView::Connecting => ("Connecting", "connecting", "Cancel", v.detail.clone()),
            PhaseView::Online if monitor_on => ("Monitor", "online", "Disconnect", monitor_status(&v.display)),
            PhaseView::Online => ("Online", "online", "Disconnect", match &v.stream {
                StreamView::Off | StreamView::Starting => "Starting mirroring…".into(),
                StreamView::Live { .. } => String::new(),
                StreamView::Failed(e) => format!("Mirroring failed: {e}"),
                StreamView::Unavailable(e) if e.starts_with("Mirroring unavailable") => e.clone(),
                StreamView::Unavailable(e) => format!("Mirroring unavailable: {e}"),
            }),
            PhaseView::Reconnecting if monitor_on => {
                ("Reconnecting", "reconnecting", "Stop", format!("{}\nThe monitor resumes when the phone is back.", v.detail))
            }
            PhaseView::Reconnecting => ("Reconnecting", "reconnecting", "Stop", v.detail.clone()),
        };
        for c in ["empty", "disconnected", "pairing", "connecting", "online", "reconnecting"] {
            self.badge.remove_css_class(c);
        }
        self.badge.add_css_class(class);
        self.badge.set_label(badge);

        self.title.set_label(if v.phase == PhaseView::Empty { "" } else { &v.title });
        self.status.set_label(&status);
        self.primary.set_label(primary);
        if v.phase == PhaseView::Online || v.phase == PhaseView::Empty {
            self.primary.remove_css_class("suggested-action");
        } else if v.phase == PhaseView::Disconnected {
            self.primary.add_css_class("suggested-action");
        }
        self.forget.set_visible(v.device_id.is_some());
        let renameable = v.device_id.is_some() && v.phase != PhaseView::Empty;
        self.renameable.set(renameable);
        if !renameable {
            self.title_stack.set_visible_child_name("label");
        }
        self.title.set_tooltip_text(renameable.then_some("Double-click to rename"));
        self.warning.set_label(v.warning.as_deref().unwrap_or_default());
        self.warning.set_visible(v.warning.is_some());
        self.helper_label.set_label(v.helper_update.as_deref().unwrap_or_default());
        self.helper_row.set_visible(v.helper_update.is_some());

        let online = v.phase == PhaseView::Online;
        let starting = online
            && if monitor_on {
                v.display == DisplayView::Starting
            } else {
                matches!(v.stream, StreamView::Off | StreamView::Starting)
            };
        // Keep the last frame on screen across a restart (profile switch, rotation retry).
        let show_video = online
            && !monitor_on
            && match v.stream {
                StreamView::Live { .. } => true,
                StreamView::Starting => self.picture.paintable().is_some(),
                _ => false,
            };
        if !online || monitor_on {
            self.picture.set_paintable(None::<&gtk::gdk::Paintable>);
        }
        self.frame_icon.set_icon_name(Some(if monitor_on { "video-display-symbolic" } else { "phone-symbolic" }));
        self.frame_stack.set_visible_child_name(if show_video { "video" } else { "placeholder" });
        self.focus.set_visible(online && matches!(v.stream, StreamView::Live { .. } | StreamView::Starting));
        self.retry.set_visible(online && matches!(v.stream, StreamView::Failed(_)));
        self.send.set_visible(online);
        // Clipboard messages travel with the mirror.
        self.clipboard.set_visible(online && matches!(v.stream, StreamView::Live { .. }));
        self.stay_awake.set_visible(online);
        // Insensitive until the phone's current state is known.
        self.stay_awake.set_sensitive(v.stay_awake.is_some());
        self.syncing.set(true);
        self.stay_awake.set_active(v.stay_awake == Some(true));
        self.monitor.set_active(monitor_on);
        self.monitor_touch.set_active(!v.display_view_only);
        self.monitor_portrait.set_active(v.display_portrait);
        self.syncing.set(false);
        self.monitor.set_visible(online || monitor_on);
        self.monitor.set_sensitive(v.display_blocked.is_none());
        self.monitor.set_tooltip_text(Some(v.display_blocked.as_deref().unwrap_or(MONITOR_TIP)));
        self.monitor_touch.set_visible(monitor_on);
        self.monitor_portrait.set_visible(monitor_on);
        self.show_video.set(show_video);

        let busy = starting || matches!(v.phase, PhaseView::Pairing | PhaseView::Connecting | PhaseView::Reconnecting);
        self.spinner.set_visible(busy);
        self.spinner.set_spinning(busy);
        self.frame_icon.set_opacity(if v.phase == PhaseView::Online { 1.0 } else { 0.5 });

        let mut detail = Vec::new();
        if let Some(sdk) = v.sdk {
            detail.push(format!("Android {}", android_version(sdk)));
        }
        if let Some(addr) = &v.addr {
            detail.push(addr.clone());
        }
        if v.phase != PhaseView::Empty {
            detail.push(match v.transport {
                TransportKind::Tls => "TLS".into(),
                TransportKind::Legacy => "tcpip".into(),
                TransportKind::Direct => "no ADB".into(),
            });
        }
        *self.detail_text.borrow_mut() = detail.join(" · ");
        self.render_detail();
        *self.serial.borrow_mut() = v.device_id.clone().unwrap_or_default();

        if v.phase != PhaseView::Online {
            self.stats_row.set_visible(false);
            self.perf_row.set_visible(false);
            self.perf.borrow_mut().clear();
            self.rec.set_visible(false);
        }

        let state = match (v.phase, &v.stream) {
            (PhaseView::Online, _) if monitor_on => "used as a monitor",
            (PhaseView::Online, StreamView::Live { .. }) => "streaming",
            (PhaseView::Online, StreamView::Failed(_) | StreamView::Unavailable(_)) => "connected, not mirroring",
            (PhaseView::Online, _) => "starting",
            _ => badge,
        };
        let who = if v.phase == PhaseView::Empty { format!("Slot {}", v.slot) } else { v.title.clone() };
        *self.a11y.borrow_mut() = format!("{who}, {}", state.to_lowercase());
        self.root.update_property(&[gtk::accessible::Property::Description(&self.a11y.borrow())]);
    }

    /// The phone folder sent files go to, shown in the send menu.
    pub fn set_send_dir(&self, dir: &str) {
        self.send_dir.set_label(&format!("Saves to {dir}"));
        self.send_dir.set_tooltip_text(Some(dir));
    }

    /// Text over the tile while files are dragged onto it; `None` hides it.
    pub fn set_drop_hint(&self, hint: Option<&str>) {
        self.drop_hint.set_label(hint.unwrap_or_default());
        self.drop_hint.set_visible(hint.is_some());
        if hint.is_some() {
            self.root.add_css_class("drop-hover");
        } else {
            self.root.remove_css_class("drop-hover");
        }
    }

    pub fn set_transfer(&self, v: &TransferView) {
        self.transfer_row.set_visible(v.active);
        if !v.active {
            return;
        }
        let verb = match (v.installing, v.receiving) {
            (true, _) => "Installing",
            (_, true) => "Receiving",
            _ => "Sending",
        };
        let mut parts = vec![if v.file.is_empty() { format!("{verb}…") } else { format!("{verb} {}", v.file) }];
        if v.count > 1 {
            parts.push(format!("{} of {}", v.index, v.count));
        }
        if v.waiting {
            parts.push("Paused — waiting for the phone".into());
        } else {
            parts.push(format!("{} / {}", human_bytes(v.sent), human_bytes(v.total)));
            if v.rate_bps > 0 {
                parts.push(format!("{}/s", human_bytes(v.rate_bps)));
            }
            parts.push(match v.eta_s {
                Some(s) if s >= 3600 => format!("{}h {:02}m left", s / 3600, s / 60 % 60),
                Some(s) => format!("{}:{:02} left", s / 60, s % 60),
                None => "—".into(),
            });
        }
        let text = parts.join(" · ");
        self.transfer_label.set_label(&text);
        self.transfer_label.set_tooltip_text(Some(&text));
        self.transfer_bar.set_fraction(if v.total == 0 { 0.0 } else { v.sent as f64 / v.total as f64 });
    }

    /// An empty slot: shrinks to the narrow "Add" column (spec §6.1).
    pub fn set_compact(&self, compact: bool) {
        if compact {
            self.root.add_css_class("compact");
        } else {
            self.root.remove_css_class("compact");
        }
        self.frame_icon.set_pixel_size(if compact { 32 } else { 56 });
    }

    /// The Mirror clicks checkbox (`shown` on online phones while Mirror
    /// clicks is on), its ⚠
    /// (with the reason as tooltip) while Mirror clicks is `on`, and the red
    /// border on phones it reaches (spec §4.10).
    pub fn set_broadcast(&self, shown: bool, on: bool, ticked: bool, receives: bool, warning: Option<&str>) {
        self.target.set_visible(shown);
        if self.target.is_active() != ticked {
            self.target.set_active(ticked);
        }
        self.target_warning.set_visible(on && ticked && warning.is_some());
        self.target_warning.set_tooltip_text(warning);
        if on && receives {
            self.root.add_css_class("broadcast-target");
        } else {
            self.root.remove_css_class("broadcast-target");
        }
    }

    /// `fps · backend · lag` under the mirror, refreshed once a second.
    pub fn set_video_info(&self, text: &str) {
        *self.video_text.borrow_mut() = text.to_owned();
        self.render_detail();
    }

    /// The phone's details and, while mirroring, the video's, on one line.
    fn render_detail(&self) {
        let detail = self.detail_text.borrow();
        let video = self.video_text.borrow();
        let text = if self.show_video.get() && !video.is_empty() {
            if detail.is_empty() { video.clone() } else { format!("{detail} · {video}") }
        } else {
            detail.clone()
        };
        if self.detail.label() != text.as_str() {
            self.detail.set_label(&text);
            // In full, for when the card is too narrow for the line.
            let serial = self.serial.borrow();
            let tip = if serial.is_empty() { text.clone() } else { format!("{text}\nSerial: {serial}") };
            self.detail.set_tooltip_text((!tip.is_empty()).then_some(tip.as_str()));
        }
    }

    pub fn update_stats(&self, s: &DeviceStats) {
        if self.phase.get() != PhaseView::Online {
            return;
        }
        self.stats_row.set_visible(true);
        match s.battery_pct {
            Some(pct) => {
                let level = (pct as u32 + 5) / 10 * 10;
                let suffix = if s.charging { "-charging" } else { "" };
                self.battery_icon.set_icon_name(Some(&format!("battery-level-{level}{suffix}-symbolic")));
                self.battery.set_label(&format!("{pct}%"));
            }
            None => self.battery.set_label("—"),
        }
        let mut desc = self.a11y.borrow().clone();
        if let Some(pct) = s.battery_pct {
            desc.push_str(&format!(", battery {pct} percent"));
        }
        self.root.update_property(&[gtk::accessible::Property::Description(&desc)]);
        let icon = match s.wifi_bars() {
            Some(4) => "network-wireless-signal-excellent-symbolic",
            Some(3) => "network-wireless-signal-good-symbolic",
            Some(2) => "network-wireless-signal-ok-symbolic",
            Some(_) => "network-wireless-signal-weak-symbolic",
            None => "network-wireless-signal-none-symbolic",
        };
        self.wifi_icon.set_icon_name(Some(icon));
        self.wifi.set_label(&s.wifi_rssi_dbm.map(|r| format!("{r} dBm")).unwrap_or_default());
        self.rtt.set_label(&s.rtt_ms.map(|ms| format!("{ms} ms")).unwrap_or_else(|| "—".into()));
    }
}

impl SlotCard {
    // ---- app testing -----------------------------------------------------------------

    pub fn set_recording(&self, on: bool) {
        self.rec.set_visible(on);
    }

    /// A crash or ANR: the red badge counts them; its popover lists them.
    pub fn add_crash(&self, c: &CrashView) {
        self.crashes.borrow_mut().push(c.clone());
        let n = self.crashes.borrow().len();
        self.crash_button.set_label(&format!("⚠ {n}"));
        self.crash_button.set_tooltip_text(Some(&format!("{} in {}: {}", c.kind.label(), c.package, c.summary)));
        self.crash_button.set_visible(true);
        let row = gtk::Box::new(gtk::Orientation::Vertical, 2);
        let head = gtk::Label::builder()
            .label(format!("{}  {} in {}", c.time, c.kind.label(), c.package))
            .xalign(0.0)
            .wrap(true)
            .selectable(true)
            .build();
        head.add_css_class("heading");
        let summary = gtk::Label::builder().label(&c.summary).xalign(0.0).wrap(true).selectable(true).build();
        row.append(&head);
        row.append(&summary);
        if !c.detail.is_empty() {
            let detail = gtk::Label::builder().label(&c.detail).xalign(0.0).wrap(true).selectable(true).build();
            detail.add_css_class("monospace");
            detail.add_css_class("caption");
            let exp = gtk::Expander::builder().label("Details").child(&detail).build();
            row.append(&exp);
        }
        let copy = gtk::Button::builder().label("Copy").halign(gtk::Align::Start).build();
        copy.add_css_class("flat");
        let text = format!("{} {} in {}\n{}\n{}", c.time, c.kind.label(), c.package, c.summary, c.detail);
        copy.connect_clicked(move |b| b.clipboard().set_text(&text));
        row.append(&copy);
        // Newest first.
        self.crash_list.prepend(&gtk::Separator::new(gtk::Orientation::Horizontal));
        self.crash_list.prepend(&row);
    }

    pub fn clear_crashes(&self) {
        self.crashes.borrow_mut().clear();
        while let Some(c) = self.crash_list.first_child() {
            self.crash_list.remove(&c);
        }
        self.crash_button.set_visible(false);
    }

    /// How an app action went; fades after a few seconds unless it failed.
    pub fn set_app_result(&self, kind: AppKind, ok: bool, message: &str) {
        let what = match kind {
            AppKind::Install => "Install",
            AppKind::Launch => "Launch",
            AppKind::Stop => "Stop",
            AppKind::ClearData => "Clear data",
            AppKind::Uninstall => "Uninstall",
        };
        let text = if message.is_empty() { format!("{what}: {}", if ok { "done" } else { "failed" }) } else { message.to_owned() };
        self.result.set_label(&format!("{} {text}", if ok { "✓" } else { "✗" }));
        self.result.remove_css_class(if ok { "error" } else { "success" });
        self.result.add_css_class(if ok { "success" } else { "error" });
        self.result.set_visible(true);
        // A newer result keeps its own time on screen.
        let generation = self.result_gen.get() + 1;
        self.result_gen.set(generation);
        if ok {
            let (label, gen_now) = (self.result.clone(), self.result_gen.clone());
            glib::timeout_add_seconds_local_once(RESULT_SHOWN_S, move || {
                if gen_now.get() == generation {
                    label.set_visible(false);
                }
            });
        }
    }

    pub fn clear_app_result(&self) {
        self.result_gen.set(self.result_gen.get() + 1);
        self.result.set_visible(false);
    }

    pub fn set_perf(&self, p: &PerfSample) {
        if self.phase.get() != PhaseView::Online {
            return;
        }
        {
            let mut h = self.perf.borrow_mut();
            if h.len() == PERF_HISTORY {
                h.pop_front();
            }
            h.push_back(p.clone());
        }
        self.perf_label.set_label(&perf_text(p));
        self.perf_row.set_visible(true);
        self.perf_graph.queue_draw();
    }

    pub fn hide_perf(&self) {
        self.perf_row.set_visible(false);
        self.perf.borrow_mut().clear();
    }
}

/// `58 fps · CPU 34% · RAM 2.1/3.8 GB · app 412 MB · 41 °C`
pub fn perf_text(p: &PerfSample) -> String {
    let mut parts = Vec::new();
    if let Some(f) = p.fps {
        parts.push(format!("{f:.0} fps"));
    }
    if let Some(c) = p.cpu_pct {
        parts.push(format!("CPU {c:.0}%"));
    }
    if let (Some(u), Some(t)) = (p.mem_used_mb, p.mem_total_mb) {
        parts.push(format!("RAM {:.1}/{:.1} GB", u as f32 / 1024.0, t as f32 / 1024.0));
    }
    if let Some(a) = p.app_mem_mb {
        parts.push(format!("app {a} MB"));
    }
    match (p.cpu_temp_c, p.battery_temp_c) {
        (Some(c), _) => parts.push(format!("{c:.0} °C")),
        (None, Some(b)) => parts.push(format!("battery {b:.0} °C")),
        _ => {}
    }
    if parts.is_empty() { "Measuring…".into() } else { parts.join(" · ") }
}

fn draw_perf(area: &gtk::DrawingArea, cr: &gtk::cairo::Context, w: i32, h: i32, hist: &VecDeque<PerfSample>) {
    let (w, h) = (w as f64, h as f64);
    let fg = area.color();
    cr.set_source_rgba(fg.red() as f64, fg.green() as f64, fg.blue() as f64, 0.06);
    cr.rectangle(0.0, 0.0, w, h);
    let _ = cr.fill();
    if hist.len() < 2 {
        return;
    }
    let step = w / (PERF_HISTORY - 1) as f64;
    let x0 = w - step * (hist.len() - 1) as f64;
    // Frame rate scaled to 60 (or the highest seen, for 90/120 Hz phones).
    let top = hist.iter().filter_map(|p| p.fps).fold(60.0f32, f32::max) as f64;
    let line = |vals: Vec<Option<f64>>, (r, g, b): (f64, f64, f64)| {
        cr.set_source_rgb(r, g, b);
        cr.set_line_width(1.5);
        let mut drawing = false;
        for (i, v) in vals.iter().enumerate() {
            let x = x0 + step * i as f64;
            match v {
                Some(v) => {
                    let y = h - 1.0 - v.clamp(0.0, 1.0) * (h - 2.0);
                    if drawing { cr.line_to(x, y) } else { cr.move_to(x, y) }
                    drawing = true;
                }
                None => drawing = false,
            }
        }
        let _ = cr.stroke();
    };
    line(hist.iter().map(|p| p.cpu_pct.map(|c| c as f64 / 100.0)).collect(), (0.90, 0.55, 0.10));
    line(hist.iter().map(|p| p.fps.map(|f| f as f64 / top)).collect(), (0.21, 0.52, 0.89));
}

pub fn android_version(sdk: u32) -> String {
    match sdk {
        36 => "16".into(),
        35 => "15".into(),
        34 => "14".into(),
        33 => "13".into(),
        32 => "12L".into(),
        31 => "12".into(),
        30 => "11".into(),
        29 => "10".into(),
        28 => "9".into(),
        27 => "8.1".into(),
        26 => "8".into(),
        25 => "7.1".into(),
        24 => "7".into(),
        23 => "6".into(),
        22 => "5.1".into(),
        21 => "5".into(),
        s => format!("(API {s})"),
    }
}
