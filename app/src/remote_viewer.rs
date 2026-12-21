//! A remote PC shown in the PC tab: the picture, its toolbar (one button per
//! remote monitor, Fullscreen) and keyboard and mouse forwarding. The
//! connection is RemoteLinux's (`ac_remote::connection`); frames are decoded
//! like a phone's (VA-API when available) and drawn with graphics offload.
//!
//! Chords (Ctrl+Alt+Shift with): Q releases or takes back keyboard and mouse,
//! F fullscreen, D disconnect, S switch sides, R reconnect, W float the
//! window in front, 1–9 switch monitor. They never reach the PC.
//!
//! Float shows the PC's window in front in a window of its own here
//! (`remote_float`), streamed beside the screen on the same connection.
//!
//! Switch sides hands control the other way: this PC is shared (sharing is
//! turned on if it was off), the two PCs trust each other's sharing over this
//! already paired connection, and the other PC's share service opens Test
//! Bed there, connected back to this PC. Then this viewer closes.

use std::cell::{Cell, RefCell};
use std::collections::{HashSet, VecDeque};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use ac_input::Letterbox;
use ac_input::pc_keys::evdev_from_gtk;
use ac_media::{Backend, Decoder, HwOutput, Mailbox, MediaContext};
use ac_remote::connection::{self, NetEvent, NetHandle, Outgoing};
use ac_remote::proto::{ClientMsg, MonitorInfo, Motion, StreamSettings};
use crate::remote_float::FloatWindow;
use ac_remote::hostctl;
use ac_remote::trust::{AuthorizedClient, AuthorizedClients, KnownHost};
use ac_remote::video::FrameMeta;
use ac_scrcpy::VideoCodec;
use adw::prelude::*;
use gtk::{gdk, glib};

use crate::texture;

/// Decode errors within this window that make hardware decoding give up.
const ERROR_WINDOW: Duration = Duration::from_secs(2);
const ERROR_BURST: usize = 8;
const KEYFRAME_MIN_INTERVAL: Duration = Duration::from_millis(250);
/// Touchpad scrolling: pixels per wheel notch.
/// evdev codes for the Task Manager chord.
const KEY_ESC: u16 = 1;
const KEY_LEFTCTRL: u16 = 29;
const KEY_LEFTSHIFT: u16 = 42;
const PIXELS_PER_NOTCH: f64 = 20.0;
/// A PC that hasn't answered a switch by then can't switch (RemoteLinux).
const SWITCH_TIMEOUT: Duration = Duration::from_secs(5);
const CHORD: gdk::ModifierType =
    gdk::ModifierType::CONTROL_MASK.union(gdk::ModifierType::ALT_MASK).union(gdk::ModifierType::SHIFT_MASK);

/// What the viewer asks of the PC tab. `fingerprint` names the viewer: the
/// tab can show several PCs at once, one of which has the keyboard and mouse.
pub trait ViewerHost {
    fn viewer_closed(&self, fingerprint: &str);
    fn viewer_fullscreen(&self, fingerprint: &str, on: bool);
    /// This viewer was clicked: it takes the keyboard and mouse.
    fn viewer_select(&self, fingerprint: &str);
    /// Show only this PC (`on`), or all of them again.
    fn viewer_focus(&self, fingerprint: &str, on: bool);
    /// Keyboard and mouse go to the remote PC: Test Bed's own shortcuts
    /// must let keys through.
    fn viewer_grabbing(&self, on: bool);
    /// A message for the PC tab's toasts.
    fn viewer_message(&self, text: &str);
}

#[derive(Default)]
struct State {
    connected: bool,
    fatal: bool,
    forwarding: bool,
    monitors: Vec<MonitorInfo>,
    monitor: String,
    stream: (u32, u32),
    motion_seq: u32,
    /// evdev codes held down on the PC.
    keys: HashSet<u16>,
    /// evdev mouse buttons held down on the PC.
    buttons: HashSet<u16>,
    /// GTK keycodes whose release belongs to a chord.
    swallowed: HashSet<u32>,
    /// Mouse buttons whose release must not reach the PC.
    swallowed_buttons: HashSet<u32>,
    wheel: (f64, f64),
    /// Host clock minus ours, for the latency figure.
    offset_us: Option<i64>,
    rtt_us: u64,
    frames: u32,
    latency_us: u64,
    latency_n: u32,
    stats_at: Option<Instant>,
    seq: u64,
    grabbing: bool,
    fullscreen: bool,
    /// Switching sides, since.
    switching: Option<Instant>,
    /// Files handed to the connection and not yet saved or failed.
    files_pending: u32,
    /// Files asked of the PC and not yet saved or failed.
    takes_pending: u32,
    /// The host's last answer on the control stream (a pong).
    last_clock: Option<Instant>,
    /// Keys, buttons and scrolls sent since the last log line.
    inputs_sent: u32,
    logged_at: Option<Instant>,
    /// The host can float a window (Test Bed 2.6+).
    float_supported: bool,
    /// Float asked for, not yet answered.
    float_pending: bool,
    /// The host lists its windows and folders for Float's picker (2.10+).
    float_picker: bool,
    /// The host takes Sharp text (Test Bed 2.6+).
    sharp_supported: bool,
    /// Sharp text as clicked; `None` until then, and it follows the route
    /// (on over the internet).
    sharp_choice: Option<bool>,
    /// The stream asked for: client.toml's settings, and the monitor chosen.
    settings: StreamSettings,
}

const SHARP_OFF_TIP: &str = "Sharp text: clearer text for office work, at up to 30 fps and a little more delay. On by itself over the internet";
const SHARP_ON_TIP: &str = "Sharp text is on: clearer text, at up to 30 fps. Click for smoother motion";

pub struct Viewer {
    pub root: gtk::Box,
    host: KnownHost,
    net: NetHandle,
    mailbox: Arc<Mailbox>,
    media: Option<Arc<MediaContext>>,
    window: adw::ApplicationWindow,
    picture: gtk::Picture,
    overlay_status: gtk::Label,
    overlay_detail: gtk::Label,
    overlay_box: gtk::Box,
    hint: gtk::Label,
    monitors_box: gtk::Box,
    stats: gtk::Label,
    fullscreen_button: gtk::Button,
    /// Windows PCs only: Ctrl+Shift+Esc there.
    task_manager_button: gtk::Button,
    /// Drops the connection and dials again: for input that stopped working.
    reconnect_button: gtk::Button,
    switch_button: gtk::Button,
    switch_content: adw::ButtonContent,
    send_button: gtk::Button,
    send_content: adw::ButtonContent,
    receive_button: gtk::Button,
    receive_content: adw::ButtonContent,
    screenshot_button: gtk::Button,
    /// Sharp text: legible text over speed, for slow links.
    sharp_button: gtk::ToggleButton,
    sharp_content: adw::ButtonContent,
    float_button: gtk::Button,
    float_content: adw::ButtonContent,
    /// The floated window's newest decoded frame.
    float_mailbox: Arc<Mailbox>,
    float: RefCell<Option<Rc<FloatWindow>>>,
    /// The PC's front window is the floated one, for the float window's
    /// keys and clicks; the viewer's own put back the one before.
    remote_float: Cell<bool>,
    offload: bool,
    /// Receive files: the PC's folders, while open.
    browser: RefCell<Option<Rc<crate::remote_files::Browser>>>,
    /// Float's picker, while open.
    picker: RefCell<Option<Rc<crate::float_picker::Picker>>>,
    focus_button: gtk::ToggleButton,
    transfer: gtk::Label,
    /// The one viewer of several that gets the keyboard and mouse.
    selected: Cell<bool>,
    /// Other PCs are connected too.
    multi: Cell<bool>,
    state: RefCell<State>,
    keys: RefCell<Option<gtk::EventControllerKey>>,
    window_active: RefCell<Option<glib::SignalHandlerId>>,
    tab: Rc<dyn ViewerHost>,
    closed: Cell<bool>,
}

impl Viewer {
    pub fn open(
        host: KnownHost,
        client_name: String,
        window: &adw::ApplicationWindow,
        media: Option<Arc<MediaContext>>,
        offload: bool,
        tab: Rc<dyn ViewerHost>,
    ) -> anyhow::Result<Rc<Self>> {
        let mailbox = Arc::new(Mailbox::default());
        let (ui_tx, ui_rx) = async_channel::unbounded::<NetEvent>();
        let (frame_tx, frame_rx) = mpsc::channel::<(FrameMeta, Vec<u8>)>();
        let float_mailbox = Arc::new(Mailbox::default());
        let (float_tx, float_rx) = mpsc::channel::<(FrameMeta, Vec<u8>)>();
        // Muted until asked: the sound stays on the PC being controlled.
        let muted = Arc::new(AtomicBool::new(true));
        let audio_muted = muted.clone();
        let audio = ac_remote::playback::spawn(&host.name).map_err(|e| tracing::warn!("remote audio: {e:#}")).ok();
        // client.toml's resolution, frame rate and bitrate, when it sets them.
        let settings = ac_remote::config::ClientConfig::load()
            .unwrap_or_else(|e| {
                tracing::warn!("remote: {e:#}; using the host's stream settings");
                Default::default()
            })
            .stream_settings();
        let net = connection::spawn(host.clone(), settings.clone(), client_name, move |ev| match ev {
            NetEvent::Frame { meta, data } => {
                let _ = frame_tx.send((meta, data));
            }
            NetEvent::FloatFrame { meta, data } => {
                let _ = float_tx.send((meta, data));
            }
            NetEvent::Audio { seq, data } => {
                if let Some(a) = audio.as_ref().filter(|_| !audio_muted.load(Ordering::Relaxed)) {
                    // Full: the player is behind, and this packet would only add delay.
                    let _ = a.try_send((seq, data));
                }
            }
            other => {
                let _ = ui_tx.try_send(other);
            }
        })?;
        {
            let (mailbox, media, tx) = (mailbox.clone(), media.clone(), net.tx.clone());
            std::thread::Builder::new().name("remote-decode".into()).spawn(move || decode_loop(frame_rx, &mailbox, media.as_deref(), &tx))?;
        }
        {
            let (mailbox, media, tx) = (float_mailbox.clone(), media.clone(), net.tx.clone());
            std::thread::Builder::new().name("remote-float-decode".into()).spawn(move || decode_loop(float_rx, &mailbox, media.as_deref(), &tx))?;
        }

        let picture = gtk::Picture::builder()
            .content_fit(gtk::ContentFit::Contain)
            .can_shrink(true)
            .hexpand(true)
            .vexpand(true)
            .focusable(true)
            .build();
        let offloaded = gtk::GraphicsOffload::new(Some(&picture));
        offloaded.set_black_background(true);
        offloaded.set_enabled(if offload { gtk::GraphicsOffloadEnabled::Enabled } else { gtk::GraphicsOffloadEnabled::Disabled });
        offloaded.add_css_class("remote-video");

        let overlay_status = gtk::Label::builder().css_classes(["title-2"]).wrap(true).justify(gtk::Justification::Center).build();
        let overlay_detail = gtk::Label::builder().wrap(true).justify(gtk::Justification::Center).max_width_chars(60).build();
        overlay_detail.add_css_class("dim-label");
        let back = gtk::Button::builder().label("Close").halign(gtk::Align::Center).visible(false).build();
        back.add_css_class("pill");
        let overlay_box = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(8)
            .halign(gtk::Align::Center)
            .valign(gtk::Align::Center)
            .css_classes(["remote-panel"])
            .build();
        overlay_box.append(&overlay_status);
        overlay_box.append(&overlay_detail);
        overlay_box.append(&back);
        let hint = gtk::Label::builder()
            .label("Click to control this PC · Ctrl+Alt+Shift+Q releases it")
            .halign(gtk::Align::Center)
            .valign(gtk::Align::Start)
            .margin_top(12)
            .visible(false)
            .css_classes(["remote-panel"])
            .can_target(false)
            .build();
        let overlay = gtk::Overlay::builder().child(&offloaded).hexpand(true).vexpand(true).build();
        overlay.add_overlay(&overlay_box);
        overlay.add_overlay(&hint);

        let disconnect = gtk::Button::builder().icon_name("window-close-symbolic").tooltip_text("Disconnect (Ctrl+Alt+Shift+D)").build();
        disconnect.add_css_class("flat");
        let title = gtk::Label::builder()
            .label(&host.name)
            .css_classes(["heading"])
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .width_chars(4)
            .tooltip_text(&host.name)
            .build();
        let monitors_box = gtk::Box::builder().spacing(4).margin_start(12).build();
        let stats = gtk::Label::builder().hexpand(true).halign(gtk::Align::End).css_classes(["dim-label", "numeric"]).build();
        let switch_content = adw::ButtonContent::builder().icon_name("object-flip-horizontal-symbolic").label("Switch sides").build();
        let switch_button = gtk::Button::builder()
            .child(&switch_content)
            .tooltip_text(format!("Let {} control this PC instead (Ctrl+Alt+Shift+S)", host.name))
            .sensitive(false)
            // Switching sides works on the local network only (spec3 §6).
            .visible(!host.internet)
            .build();
        let send_content = adw::ButtonContent::builder().icon_name("document-send-symbolic").label("Send file").build();
        let send_button = gtk::Button::builder()
            .child(&send_content)
            .tooltip_text(format!("Send files to the Downloads folder on {}. You can also drop files on its screen.", host.name))
            .sensitive(false)
            .build();
        let receive_content = adw::ButtonContent::builder().icon_name("folder-download-symbolic").label("Receive files").build();
        let receive_button = gtk::Button::builder()
            .child(&receive_content)
            .tooltip_text(format!("Copy files and folders from {} to this PC", host.name))
            .sensitive(false)
            .build();
        let screenshot_button = gtk::Button::builder()
            .icon_name("camera-photo-symbolic")
            .tooltip_text(format!("Save a screenshot of {} to Pictures/Screenshots on this PC", host.name))
            .sensitive(false)
            .build();
        let sharp_content = adw::ButtonContent::builder().icon_name("font-select-symbolic").label("Sharp text").build();
        // Shown once the PC says it can.
        let sharp_button = gtk::ToggleButton::builder()
            .child(&sharp_content)
            .tooltip_text(SHARP_OFF_TIP)
            .sensitive(false)
            .visible(false)
            .build();
        let float_content = adw::ButtonContent::builder().icon_name("window-new-symbolic").label("Float").build();
        let float_button = gtk::Button::builder()
            .child(&float_content)
            .tooltip_text(format!(
                "Open the window in front on {} in a window of its own on this PC, to use beside other apps (Ctrl+Alt+Shift+W)",
                host.name
            ))
            .sensitive(false)
            .visible(false)
            .build();
        let transfer = gtk::Label::builder().visible(false).css_classes(["dim-label", "numeric"]).build();
        let mute_button = gtk::ToggleButton::builder()
            .icon_name("audio-volume-muted-symbolic")
            .tooltip_text("Sound muted: click to hear this PC")
            .active(true)
            .build();
        mute_button.connect_toggled(move |b| {
            let on = b.is_active();
            muted.store(on, Ordering::Relaxed);
            b.set_icon_name(if on { "audio-volume-muted-symbolic" } else { "audio-volume-high-symbolic" });
            b.set_tooltip_text(Some(if on { "Sound muted: click to hear this PC" } else { "Mute this PC's sound" }));
        });
        // Shown once the PC says it runs Windows.
        let task_manager_button = gtk::Button::builder()
            .icon_name("utilities-system-monitor-symbolic")
            .tooltip_text("Open Task Manager on this PC (Ctrl+Shift+Esc)")
            .sensitive(false)
            .visible(false)
            .build();
        let reconnect_button = gtk::Button::builder()
            .icon_name("view-refresh-symbolic")
            .tooltip_text("Reconnect, if the keyboard or mouse stopped working (Ctrl+Alt+Shift+R)")
            .build();
        let fullscreen_button = gtk::Button::builder().icon_name("view-fullscreen-symbolic").tooltip_text("Fullscreen (Ctrl+Alt+Shift+F)").build();
        let focus_button = gtk::ToggleButton::builder().icon_name("zoom-fit-best-symbolic").tooltip_text("Show only this PC").visible(false).build();
        // The name and Disconnect stay put; the rest scrolls sideways when
        // the tile is narrower than its buttons (a window tiled beside
        // another), instead of making the whole window wider than its tile.
        let tools = gtk::Box::builder().spacing(6).build();
        tools.append(&monitors_box);
        tools.append(&stats);
        tools.append(&transfer);
        tools.append(&send_button);
        tools.append(&receive_button);
        tools.append(&sharp_button);
        tools.append(&screenshot_button);
        tools.append(&float_button);
        tools.append(&switch_button);
        tools.append(&task_manager_button);
        tools.append(&mute_button);
        tools.append(&reconnect_button);
        tools.append(&fullscreen_button);
        tools.append(&focus_button);
        let tools_scroll = gtk::ScrolledWindow::builder()
            .child(&tools)
            .hscrollbar_policy(gtk::PolicyType::External)
            .vscrollbar_policy(gtk::PolicyType::Never)
            .propagate_natural_width(true)
            .hexpand(true)
            .build();
        let bar = gtk::Box::builder().spacing(6).css_classes(["remote-bar"]).build();
        bar.append(&title);
        bar.append(&tools_scroll);
        bar.append(&disconnect);
        let root = gtk::Box::builder().orientation(gtk::Orientation::Vertical).hexpand(true).vexpand(true).css_classes(["card", "pc-tile"]).build();
        root.append(&bar);
        root.append(&overlay);

        let v = Rc::new(Self {
            root,
            host,
            net,
            mailbox,
            media,
            window: window.clone(),
            picture,
            overlay_status,
            overlay_detail,
            overlay_box,
            hint,
            monitors_box,
            stats,
            fullscreen_button,
            task_manager_button,
            reconnect_button,
            switch_button,
            switch_content,
            send_button,
            send_content,
            receive_button,
            receive_content,
            screenshot_button,
            sharp_button,
            sharp_content,
            float_button,
            float_content,
            float_mailbox,
            float: RefCell::default(),
            remote_float: Cell::new(false),
            offload,
            browser: RefCell::default(),
            picker: RefCell::default(),
            focus_button,
            transfer,
            selected: Cell::new(true),
            multi: Cell::new(false),
            state: RefCell::new(State { forwarding: true, settings, ..Default::default() }),
            keys: RefCell::default(),
            window_active: RefCell::default(),
            tab,
            closed: Cell::new(false),
        });
        v.show_status(&format!("Connecting to {}…", v.host.name), "");

        for b in [&disconnect, &back] {
            let weak = Rc::downgrade(&v);
            b.connect_clicked(move |_| {
                if let Some(v) = weak.upgrade() {
                    v.close();
                }
            });
        }
        {
            let weak = Rc::downgrade(&v);
            v.switch_button.connect_clicked(move |_| {
                if let Some(v) = weak.upgrade() {
                    v.switch_sides();
                }
            });
        }
        {
            let weak = Rc::downgrade(&v);
            v.send_button.connect_clicked(move |_| {
                if let Some(v) = weak.upgrade() {
                    v.choose_files();
                }
            });
        }
        {
            let weak = Rc::downgrade(&v);
            v.receive_button.connect_clicked(move |_| {
                if let Some(v) = weak.upgrade() {
                    v.browse_files();
                }
            });
        }
        {
            let weak = Rc::downgrade(&v);
            v.float_button.connect_clicked(move |_| {
                if let Some(v) = weak.upgrade() {
                    if v.state.borrow().float_picker {
                        v.open_picker();
                    } else {
                        v.float_front();
                    }
                }
            });
        }
        {
            // Clicked, not toggled: the route sets the button too.
            let weak = Rc::downgrade(&v);
            v.sharp_button.connect_clicked(move |b| {
                if let Some(v) = weak.upgrade() {
                    v.state.borrow_mut().sharp_choice = Some(b.is_active());
                    v.set_sharp(b.is_active());
                }
            });
        }
        {
            let weak = Rc::downgrade(&v);
            v.screenshot_button.connect_clicked(move |_| {
                if let Some(v) = weak.upgrade() {
                    v.screenshot();
                }
            });
        }
        v.attach_drop();
        {
            let weak = Rc::downgrade(&v);
            v.fullscreen_button.connect_clicked(move |_| {
                if let Some(v) = weak.upgrade() {
                    v.tab.viewer_select(&v.host.fingerprint);
                    v.toggle_fullscreen();
                }
            });
        }
        {
            let weak = Rc::downgrade(&v);
            v.task_manager_button.connect_clicked(move |_| {
                if let Some(v) = weak.upgrade() {
                    v.tab.viewer_select(&v.host.fingerprint);
                    v.open_task_manager();
                }
            });
        }
        {
            let weak = Rc::downgrade(&v);
            v.reconnect_button.connect_clicked(move |_| {
                if let Some(v) = weak.upgrade() {
                    v.tab.viewer_select(&v.host.fingerprint);
                    v.reconnect();
                }
            });
        }
        {
            // Clicked, not toggled: the tab sets the button to match its layout.
            let weak = Rc::downgrade(&v);
            v.focus_button.connect_clicked(move |b| {
                if let Some(v) = weak.upgrade() {
                    v.tab.viewer_focus(&v.host.fingerprint, b.is_active());
                }
            });
        }
        {
            let weak = Rc::downgrade(&v);
            glib::spawn_future_local(async move {
                while let Ok(ev) = ui_rx.recv().await {
                    let Some(v) = weak.upgrade() else { break };
                    if let NetEvent::Fatal(_) = &ev {
                        back.set_visible(true);
                    }
                    v.on_net(ev);
                }
            });
        }
        {
            let weak = Rc::downgrade(&v);
            v.picture.add_tick_callback(move |_, _| match weak.upgrade() {
                Some(v) => {
                    v.present_frame();
                    glib::ControlFlow::Continue
                }
                None => glib::ControlFlow::Break,
            });
        }
        v.attach_pointer();
        v.attach_keys();
        Ok(v)
    }

    pub fn host_name(&self) -> &str {
        &self.host.name
    }

    pub fn fingerprint(&self) -> &str {
        &self.host.fingerprint
    }

    fn send(&self, m: ClientMsg) {
        if matches!(m, ClientMsg::Key { .. } | ClientMsg::Button { .. } | ClientMsg::Scroll { .. }) {
            self.state.borrow_mut().inputs_sent += 1;
        }
        let _ = self.net.tx.send(Outgoing::Msg(m));
    }

    /// Keyboard and mouse go to the PC.
    fn active(&self) -> bool {
        let s = self.state.borrow();
        s.connected
            && s.forwarding
            && self.selected.get()
            && self.window.is_active()
            && !self.closed.get()
            // Typing in Receive files or Float's picker stays on this PC.
            && self.browser.borrow().is_none()
            && self.picker.borrow().is_none()
    }

    /// Gives this viewer the keyboard and mouse, or takes them away.
    pub fn set_selected(&self, on: bool) {
        if !on && self.active() {
            self.release_all();
            self.state.borrow_mut().swallowed.clear();
        }
        self.selected.set(on);
        self.update_grab();
        self.mark_selected();
    }

    fn mark_selected(&self) {
        if self.multi.get() && self.selected.get() && !self.state.borrow().fullscreen {
            self.root.add_css_class("selected");
        } else {
            self.root.remove_css_class("selected");
        }
    }

    /// How the tab shows this viewer: `multi` when other PCs are connected
    /// too, `focused` when it's the only one shown of several.
    /// `narrow`: the window is too narrow for the bar's words.
    pub fn arrange(&self, multi: bool, focused: bool, narrow: bool) {
        self.multi.set(multi);
        let fullscreen = self.state.borrow().fullscreen;
        let compact = !fullscreen && (narrow || (multi && !focused));
        self.focus_button.set_visible(multi && !fullscreen);
        self.focus_button.set_active(focused);
        self.focus_button.set_tooltip_text(Some(if focused { "Show all PCs" } else { "Show only this PC" }));
        // Small tiles: buttons without words, no figures.
        self.stats.set_visible(!compact);
        self.send_content.set_label(if compact { "" } else { "Send file" });
        self.receive_content.set_label(if compact { "" } else { "Receive files" });
        self.sharp_content.set_label(if compact { "" } else { "Sharp text" });
        self.switch_content.set_label(if compact { "" } else { "Switch sides" });
        self.float_content.set_label(if compact { "" } else { "Float" });
        if fullscreen {
            self.root.remove_css_class("card");
        } else {
            self.root.add_css_class("card");
        }
        self.mark_selected();
    }

    /// Grabs or lets go of the keyboard to match [`Self::active`]: Hyprland's
    /// own shortcuts are inhibited while the PC has the keyboard.
    fn update_grab(&self) {
        let on = self.active();
        let was = std::mem::replace(&mut self.state.borrow_mut().grabbing, on);
        if on != was {
            if let Some(top) = self.window.surface().and_downcast::<gdk::Toplevel>() {
                if on {
                    top.inhibit_system_shortcuts(None::<&gdk::Event>);
                } else {
                    top.restore_system_shortcuts();
                }
            }
            self.tab.viewer_grabbing(on);
        }
        let s = self.state.borrow();
        self.hint.set_visible(s.connected && (!s.forwarding || !self.selected.get()));
    }

    fn release_all(&self) {
        let had = {
            let mut s = self.state.borrow_mut();
            let had = !s.keys.is_empty() || s.connected;
            s.keys.clear();
            s.buttons.clear();
            had
        };
        if had {
            self.send(ClientMsg::ReleaseAll);
        }
    }

    fn set_forwarding(&self, on: bool) {
        if !on && self.active() {
            self.release_all();
        }
        self.state.borrow_mut().forwarding = on;
        self.update_grab();
    }

    fn show_status(&self, title: &str, detail: &str) {
        self.overlay_status.set_label(title);
        self.overlay_detail.set_label(detail);
        self.overlay_detail.set_visible(!detail.is_empty());
        self.overlay_box.set_visible(!title.is_empty());
    }

    fn on_net(self: &Rc<Self>, ev: NetEvent) {
        match ev {
            NetEvent::Connecting { .. } => {
                if !self.state.borrow().connected {
                    self.show_status(&format!("Connecting to {}…", self.host.name), "");
                }
            }
            NetEvent::Connected { mut monitors, host_os, float_window, sharp_text, float_picker, .. } => {
                tracing::info!("remote {}: connected ({})", self.host.name, host_os.as_deref().unwrap_or("os unknown"));
                monitors.sort_by_key(|m| (m.y, m.x));
                {
                    let mut s = self.state.borrow_mut();
                    s.connected = true;
                    s.monitors = monitors;
                    s.float_supported = float_window;
                    s.float_picker = float_window && float_picker;
                    s.float_pending = false;
                    s.sharp_supported = sharp_text;
                }
                self.sharp_button.set_visible(sharp_text);
                self.sharp_button.set_sensitive(true);
                // A new session starts with it off: say it again. Not yet
                // clicked, the route that follows decides.
                if let Some(on) = self.state.borrow().sharp_choice.filter(|_| sharp_text) {
                    self.set_sharp(on);
                }
                self.float_button.set_visible(float_window);
                self.float_button.set_sensitive(true);
                // A new session: the PC's front window is its own again.
                self.remote_float.set(false);
                let floated = self.float.borrow().as_ref().map(|f| f.id.get()).filter(|&id| id != 0);
                match floated {
                    Some(id) if float_window => self.send(ClientMsg::Float { window: Some(id) }),
                    _ => self.end_float(None),
                }
                self.show_status("", "");
                self.switch_button.set_sensitive(true);
                self.send_button.set_sensitive(true);
                self.receive_button.set_sensitive(true);
                self.screenshot_button.set_sensitive(true);
                self.task_manager_button.set_visible(host_os.as_deref() == Some("windows"));
                self.task_manager_button.set_sensitive(true);
                self.rebuild_monitors();
                self.update_grab();
            }
            NetEvent::Stream { monitor, width, height, .. } => {
                {
                    let mut s = self.state.borrow_mut();
                    s.monitor = monitor;
                    s.stream = (width, height);
                }
                self.mailbox.set_size(width, height);
                self.rebuild_monitors();
            }
            NetEvent::Clock { rtt_us, offset_us } => {
                let mut s = self.state.borrow_mut();
                s.rtt_us = rtt_us;
                s.last_clock = Some(Instant::now());
                if offset_us != i64::MIN {
                    s.offset_us = Some(offset_us);
                }
            }
            NetEvent::FramesDropped(_) => {}
            // Only the phone app subscribes to the host's clipboard.
            NetEvent::Clipboard(_) => {}
            NetEvent::Notice(text) => {
                tracing::info!("remote {}: notice: {text}", self.host.name);
                self.flash(&text);
            }
            NetEvent::Disconnected { reason } => {
                tracing::info!("remote {}: disconnected: {reason}", self.host.name);
                self.switch_failed(&format!("{} needs Test Bed to switch sides", self.host.name));
                self.state.borrow_mut().connected = false;
                self.update_grab();
                self.transfers_lost();
                self.show_status("Disconnected", &reason);
            }
            NetEvent::Reconnecting { retry_in, reason, .. } => {
                tracing::info!("remote {}: reconnecting in {retry_in:?}: {reason}", self.host.name);
                self.switch_failed(&format!("{} needs Test Bed to switch sides", self.host.name));
                self.state.borrow_mut().connected = false;
                self.update_grab();
                self.transfers_lost();
                self.show_status(&format!("Reconnecting in {:.0} s…", retry_in.as_secs_f32().ceil()), &reason);
            }
            NetEvent::Fatal(msg) => {
                self.switch_failed(&msg);
                {
                    let mut s = self.state.borrow_mut();
                    s.connected = false;
                    s.fatal = true;
                }
                self.update_grab();
                self.transfers_lost();
                tracing::warn!("remote {}: {msg}", self.host.name);
                // The connection gave up for good: nothing to reconnect.
                self.reconnect_button.set_sensitive(false);
                self.show_status("Can't connect", &msg);
            }
            NetEvent::SwitchReady { client_name, client_fingerprint } => self.switch_ready(client_name, client_fingerprint),
            NetEvent::FileProgress { name, sent, total } => {
                let pct = (sent * 100).checked_div(total).unwrap_or(100);
                let waiting = self.state.borrow().files_pending.saturating_sub(1);
                let more = if waiting > 0 { format!(" (+{waiting})") } else { String::new() };
                self.transfer.set_label(&format!("Sending {name} · {pct}%{more}"));
                self.transfer.set_visible(true);
            }
            NetEvent::FileSent { name, path } => {
                self.file_done();
                self.tab.viewer_message(&format!("Sent {name} to {}: {path}", self.host.name));
            }
            NetEvent::FileFailed { name, error } => {
                self.file_done();
                self.tab.viewer_message(&format!("Couldn't send {name}: {error}"));
            }
            NetEvent::Listing { id, result } => {
                let browser = self.browser.borrow().clone();
                if let Some(b) = browser {
                    b.listing(id, result);
                }
            }
            NetEvent::TakeProgress { name, got, total } => {
                let pct = (got * 100).checked_div(total).unwrap_or(100);
                let waiting = self.state.borrow().takes_pending.saturating_sub(1);
                let more = if waiting > 0 { format!(" (+{waiting})") } else { String::new() };
                self.transfer.set_label(&format!("Receiving {name} · {pct}%{more}"));
                self.transfer.set_visible(true);
            }
            NetEvent::Taken { name, path } => {
                self.take_done();
                tracing::info!("remote {}: received {}", self.host.name, path.display());
                self.tab.viewer_message(&format!("Received {name} from {}: {}", self.host.name, path.display()));
            }
            NetEvent::TakeFailed { name, error } => {
                self.take_done();
                self.tab.viewer_message(&format!("Couldn't receive {name}: {error}"));
            }
            NetEvent::SwitchRefused(text) => {
                if self.state.borrow().switching.is_some() {
                    self.switch_failed(&text);
                } else {
                    self.tab.viewer_message(&format!("{} couldn't open Test Bed: {text}", self.host.name));
                }
            }
            NetEvent::Floating { window, title, width, height } => self.floating(window, &title, width, height),
            NetEvent::Windows { windows, folders } => {
                let picker = self.picker.borrow().clone();
                if let Some(p) = picker {
                    p.fill(windows, folders);
                }
            }
            NetEvent::FloatEnded { window, text } => {
                let ours = self.float.borrow().as_ref().map(|f| f.id.get());
                let pending = std::mem::take(&mut self.state.borrow_mut().float_pending);
                if ours == Some(window) || (window == 0 && pending) || (pending && ours == Some(0)) {
                    self.end_float(Some(&format!("Couldn't float a window of {}: {text}", self.host.name)));
                } else if pending {
                    self.tab.viewer_message(&format!("Couldn't float a window of {}: {text}", self.host.name));
                }
            }
            NetEvent::Frame { .. } | NetEvent::FloatFrame { .. } | NetEvent::Audio { .. } => {}
            NetEvent::Route { internet } => {
                let s = self.state.borrow();
                if s.sharp_supported && s.sharp_choice.is_none() {
                    drop(s);
                    tracing::info!("remote {}: sharp text {} over the {}", self.host.name, if internet { "on" } else { "off" }, if internet { "internet" } else { "LAN" });
                    self.set_sharp(internet);
                }
            }
            // Only the phone app links LAN PCs for the internet.
            NetEvent::InternetLinked(_) => {}
        }
        if !self.state.borrow().connected {
            self.switch_button.set_sensitive(false);
            self.send_button.set_sensitive(false);
            self.receive_button.set_sensitive(false);
            self.screenshot_button.set_sensitive(false);
            self.sharp_button.set_sensitive(false);
            self.task_manager_button.set_sensitive(false);
            self.float_button.set_sensitive(false);
            let picker = self.picker.borrow_mut().take();
            if let Some(p) = picker {
                p.close();
            }
        }
    }

    /// Float's picker: the PC's open apps and recent folders.
    fn open_picker(self: &Rc<Self>) {
        {
            let s = self.state.borrow();
            if !s.connected || !s.float_supported || s.float_pending || self.picker.borrow().is_some() {
                return;
            }
        }
        let refresh = {
            let weak = Rc::downgrade(self);
            Box::new(move || {
                if let Some(v) = weak.upgrade() {
                    v.send(ClientMsg::ListWindows);
                }
            })
        };
        let pick = {
            let weak = Rc::downgrade(self);
            Box::new(move |p: crate::float_picker::Pick| {
                if let Some(v) = weak.upgrade() {
                    v.float_pick(p);
                }
            })
        };
        let closed = {
            let weak = Rc::downgrade(self);
            Box::new(move || {
                if let Some(v) = weak.upgrade() {
                    v.picker.borrow_mut().take();
                    v.update_grab();
                    v.picture.grab_focus();
                }
            })
        };
        self.release_all();
        let ask = crate::float_picker::Ask { refresh, pick, closed };
        let p = crate::float_picker::Picker::open(&self.window, &self.host.name, &self.host.fingerprint, ask);
        *self.picker.borrow_mut() = Some(p);
        self.update_grab();
    }

    /// Floats what was picked in Float's picker.
    fn float_pick(self: &Rc<Self>, pick: crate::float_picker::Pick) {
        use crate::float_picker::Pick;
        let (msg, text) = match pick {
            Pick::Front => return self.float_front(),
            Pick::Window { id, title } => (ClientMsg::Float { window: Some(id) }, format!("Floating {title}…")),
            Pick::Folder(path) => {
                let text = format!("Opening {path} to float it…");
                (ClientMsg::FloatFolder { path }, text)
            }
        };
        {
            let s = self.state.borrow();
            if !s.connected || !s.float_supported || s.float_pending {
                return;
            }
        }
        self.state.borrow_mut().float_pending = true;
        self.remote_float.set(false);
        self.send(msg);
        self.flash(&text);
    }

    /// Floats the PC's window in front: the host streams it beside the
    /// screen, and it opens here in a window of its own.
    pub fn float_front(self: &Rc<Self>) {
        {
            let s = self.state.borrow();
            if !s.connected || !s.float_supported || s.float_pending {
                return;
            }
        }
        // A float already open shows the new window instead.
        self.state.borrow_mut().float_pending = true;
        self.remote_float.set(false);
        self.send(ClientMsg::Float { window: None });
        self.flash("Floating the window in front…");
    }

    fn floating(self: &Rc<Self>, window: u64, title: &str, width: u32, height: u32) {
        self.state.borrow_mut().float_pending = false;
        let existing = self.float.borrow().clone();
        let f = match existing {
            Some(f) => f,
            None => {
                let f = FloatWindow::open(self, self.float_mailbox.clone(), &self.window, &self.host.name, self.offload);
                *self.float.borrow_mut() = Some(f.clone());
                f
            }
        };
        tracing::info!("remote {}: floating {title:?} ({width}×{height})", self.host.name);
        f.floating(window, title, width, height);
    }

    /// Closes the float window, if open, saying `why`.
    fn end_float(&self, why: Option<&str>) {
        let f = self.float.borrow_mut().take();
        if let Some(f) = f {
            f.end();
            if let Some(why) = why {
                self.tab.viewer_message(why);
            }
        }
        self.remote_float.set(false);
    }

    /// The user closed the float window: the host stops streaming it, and
    /// the window in front before it comes back.
    pub(crate) fn float_closed(&self) {
        self.float.borrow_mut().take();
        self.state.borrow_mut().float_pending = false;
        if self.state.borrow().connected {
            self.remote_focus(false);
            self.send(ClientMsg::Unfloat);
        }
    }

    /// Input from the float window.
    pub(crate) fn float_send(&self, m: ClientMsg) {
        if self.state.borrow().connected && !self.closed.get() {
            self.send(m);
        }
    }

    pub(crate) fn float_motion(&self, x: f32, y: f32) {
        if !self.state.borrow().connected {
            return;
        }
        // One pointer, one sequence: the host drops motion older than the last.
        let seq = {
            let mut s = self.state.borrow_mut();
            s.motion_seq = s.motion_seq.wrapping_add(1);
            s.motion_seq
        };
        let _ = self.net.tx.send(Outgoing::Motion(Motion::Float { seq, x, y }));
    }

    /// The PC's front window should be the floated one (`true`) or the one
    /// in front before (`false`), for the keys and clicks about to be sent.
    pub(crate) fn remote_focus(&self, float: bool) {
        if self.remote_float.get() == float || self.float.borrow().is_none() || !self.state.borrow().connected {
            return;
        }
        self.remote_float.set(float);
        self.send(ClientMsg::FocusFloat { on: float });
    }

    /// Lets the PC on the other end control this one instead.
    pub fn switch_sides(self: &Rc<Self>) {
        {
            let mut s = self.state.borrow_mut();
            if !s.connected || s.switching.is_some() {
                return;
            }
            s.switching = Some(Instant::now());
        }
        let started = self.state.borrow().switching;
        self.switch_button.set_sensitive(false);
        self.show_status("Switching sides…", "");
        let weak = Rc::downgrade(self);
        crate::remote::share_now(move |r| {
            let Some(v) = weak.upgrade() else { return };
            if v.state.borrow().switching != started {
                return;
            }
            let me = match r {
                Ok(me) => me,
                Err(e) => return v.switch_failed(&format!("couldn't share this PC: {e:#}")),
            };
            v.send(ClientMsg::SwitchSides { host_name: me.name, host_fingerprint: me.fingerprint, port: me.port });
            let weak = Rc::downgrade(&v);
            glib::timeout_add_local_once(SWITCH_TIMEOUT, move || {
                if let Some(v) = weak.upgrade()
                    && v.state.borrow().switching == started
                {
                    v.switch_failed(&format!("{} didn't answer; it needs Test Bed to switch sides", v.host.name));
                }
            });
        });
    }

    /// The other PC agreed: let its viewer in, tell it to connect, and close.
    fn switch_ready(&self, client_name: String, client_fingerprint: String) {
        if self.state.borrow().switching.is_none() {
            return;
        }
        let trusted = AuthorizedClients::load().and_then(|mut store| {
            store.upsert(AuthorizedClient { name: client_name, fingerprint: client_fingerprint, paired_at: ac_remote::unix_now() });
            store.save()
        });
        if let Err(e) = trusted {
            return self.switch_failed(&format!("couldn't let {} in: {e:#}", self.host.name));
        }
        self.send(ClientMsg::SwitchNow);
        let mut text = format!("Switched sides: {} is connecting to this PC", self.host.name);
        if !hostctl::uinput_writable() {
            text.push_str(". Finish setup in the PC tab so it can use the keyboard and mouse");
        }
        self.tab.viewer_message(&text);
        self.close();
    }

    fn switch_failed(&self, why: &str) {
        if self.state.borrow_mut().switching.take().is_none() {
            return;
        }
        self.show_status("", "");
        self.switch_button.set_sensitive(self.state.borrow().connected);
        self.tab.viewer_message(&format!("Couldn't switch sides: {why}"));
    }

    /// A short message over the picture.
    /// Queues files for the PC; `drop_at` is where on its screen they were dropped.
    fn send_files(&self, paths: Vec<std::path::PathBuf>, drop_at: Option<(f32, f32)>) {
        if !self.state.borrow().connected {
            self.tab.viewer_message(&format!("Connect to {} to send files", self.host.name));
            return;
        }
        for path in paths {
            if path.is_dir() {
                let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                self.tab.viewer_message(&format!("{name} is a folder: only files can be sent"));
                continue;
            }
            self.state.borrow_mut().files_pending += 1;
            let _ = self.net.tx.send(Outgoing::SendFile { path, drop_at });
        }
        if self.state.borrow().files_pending > 0 && !self.transfer.is_visible() {
            self.transfer.set_label("Sending…");
            self.transfer.set_visible(true);
        }
    }

    fn file_done(&self) {
        let left = {
            let mut s = self.state.borrow_mut();
            s.files_pending = s.files_pending.saturating_sub(1);
            s.files_pending + s.takes_pending
        };
        if left == 0 {
            self.transfer.set_visible(false);
        }
    }

    fn take_done(&self) {
        let left = {
            let mut s = self.state.borrow_mut();
            s.takes_pending = s.takes_pending.saturating_sub(1);
            s.files_pending + s.takes_pending
        };
        if left == 0 {
            self.transfer.set_visible(false);
        }
    }

    /// The connection dropped: files still queued won't go either way.
    fn transfers_lost(&self) {
        let lost = {
            let mut s = self.state.borrow_mut();
            std::mem::take(&mut s.files_pending) + std::mem::take(&mut s.takes_pending)
        };
        if lost > 0 {
            self.transfer.set_visible(false);
            let what = if lost == 1 { "A file transfer".to_string() } else { format!("{lost} file transfers") };
            self.tab.viewer_message(&format!("{what} stopped: the connection to {} dropped", self.host.name));
        }
    }

    /// Saves the picture shown now as a PNG in Pictures/Screenshots.
    fn screenshot(&self) {
        let tab = self.tab.clone();
        save_screenshot(&self.picture, &self.host.name, move |text| tab.viewer_message(&text));
    }

    /// Receive files: browse the PC's folders and copy files from it.
    fn browse_files(self: &Rc<Self>) {
        if !self.state.borrow().connected || self.browser.borrow().is_some() {
            return;
        }
        let list = {
            let tx = self.net.tx.clone();
            Box::new(move |id, dir, name| {
                let _ = tx.send(Outgoing::ListFiles { id, dir, name });
            })
        };
        let take = {
            let weak = Rc::downgrade(self);
            Box::new(move |dir: String, items: Vec<(String, bool)>, dest: std::path::PathBuf| {
                if let Some(v) = weak.upgrade() {
                    v.take_files(dir, items, dest);
                }
            })
        };
        let closed = {
            let weak = Rc::downgrade(self);
            Box::new(move || {
                if let Some(v) = weak.upgrade() {
                    v.browser.borrow_mut().take();
                    v.update_grab();
                    v.picture.grab_focus();
                }
            })
        };
        // Keys held now would stay down on the PC while the dialog has them.
        self.release_all();
        let ask = crate::remote_files::Ask { list, take, closed };
        let b = crate::remote_files::Browser::open(&self.window, &self.host.name, &self.host.fingerprint, ask);
        *self.browser.borrow_mut() = Some(b);
        self.update_grab();
    }

    fn take_files(&self, dir: String, items: Vec<(String, bool)>, dest: std::path::PathBuf) {
        if !self.state.borrow().connected {
            self.tab.viewer_message(&format!("Connect to {} to receive files", self.host.name));
            return;
        }
        for (name, folder) in items {
            self.state.borrow_mut().takes_pending += 1;
            let _ = self.net.tx.send(Outgoing::TakeFile { dir: dir.clone(), name, dest: dest.clone(), folder });
        }
        if !self.transfer.is_visible() {
            self.transfer.set_label("Receiving…");
            self.transfer.set_visible(true);
        }
    }

    fn choose_files(self: &Rc<Self>) {
        let dialog = gtk::FileDialog::builder().title(format!("Send files to {}", self.host.name)).accept_label("Send").modal(true).build();
        let weak = Rc::downgrade(self);
        dialog.open_multiple(Some(&self.window), None::<&gtk::gio::Cancellable>, move |res| {
            let (Some(v), Ok(list)) = (weak.upgrade(), res) else { return };
            let paths: Vec<_> = (0..list.n_items())
                .filter_map(|i| list.item(i).and_downcast::<gtk::gio::File>())
                .filter_map(|f| f.path())
                .collect();
            v.send_files(paths, None);
        });
    }

    /// Files dropped on the PC's screen: the PC saves them in the folder
    /// open under the drop (Windows Explorer), or in Downloads.
    fn attach_drop(self: &Rc<Self>) {
        let target = gtk::DropTarget::new(gdk::FileList::static_type(), gdk::DragAction::COPY);
        let weak = Rc::downgrade(self);
        target.connect_drop(move |_, value, x, y| {
            let (Some(v), Ok(list)) = (weak.upgrade(), value.get::<gdk::FileList>()) else { return false };
            let paths: Vec<_> = list.files().iter().filter_map(|f| f.path()).collect();
            if paths.is_empty() {
                return false;
            }
            let at = v.to_stream(x, y);
            v.send_files(paths, at);
            true
        });
        self.picture.add_controller(target);
    }

    fn flash(&self, text: &str) {
        if !self.overlay_box.is_visible() {
            self.show_status(text, "");
            let weak = self.overlay_status.downgrade();
            let shown = text.to_string();
            let panel = self.overlay_box.downgrade();
            glib::timeout_add_local_once(Duration::from_secs(3), move || {
                if let (Some(l), Some(p)) = (weak.upgrade(), panel.upgrade())
                    && l.label() == shown
                {
                    p.set_visible(false);
                }
            });
        }
    }

    /// One button per remote monitor, numbered in reading order.
    fn rebuild_monitors(self: &Rc<Self>) {
        while let Some(c) = self.monitors_box.first_child() {
            self.monitors_box.remove(&c);
        }
        let s = self.state.borrow();
        if s.monitors.len() < 2 {
            return;
        }
        for (i, m) in s.monitors.iter().enumerate() {
            let b = gtk::Button::builder()
                .label((i + 1).to_string())
                .tooltip_text(format!("{} ({}×{}) · Ctrl+Alt+Shift+{}", m.name, m.width, m.height, i + 1))
                .build();
            if m.name == s.monitor {
                b.add_css_class("suggested-action");
            }
            let (weak, name) = (Rc::downgrade(self), m.name.clone());
            b.connect_clicked(move |_| {
                if let Some(v) = weak.upgrade() {
                    v.switch_monitor(&name);
                }
            });
            self.monitors_box.append(&b);
        }
    }

    fn switch_monitor(&self, name: &str) {
        if self.state.borrow().monitor == name {
            return;
        }
        self.flash(&format!("Switching to {name}…"));
        let settings = {
            let mut s = self.state.borrow_mut();
            s.settings.monitor = Some(name.to_string());
            s.settings.clone()
        };
        self.send(ClientMsg::UpdateSettings(settings));
    }

    /// Turns Sharp text on or off at the PC, and the button to match.
    fn set_sharp(&self, on: bool) {
        self.sharp_button.set_active(on);
        self.sharp_button.set_tooltip_text(Some(if on { SHARP_ON_TIP } else { SHARP_OFF_TIP }));
        let s = self.state.borrow();
        if s.connected && s.sharp_supported {
            drop(s);
            self.send(ClientMsg::SharpText { on });
        }
    }

    pub fn toggle_fullscreen(&self) {
        let on = !self.state.borrow().fullscreen;
        self.state.borrow_mut().fullscreen = on;
        if on {
            self.window.fullscreen();
        } else {
            self.window.unfullscreen();
        }
        self.fullscreen_button.set_icon_name(if on { "view-restore-symbolic" } else { "view-fullscreen-symbolic" });
        self.tab.viewer_fullscreen(&self.host.fingerprint, on);
    }

    fn present_frame(&self) {
        let seq = self.mailbox.seq();
        if seq == self.state.borrow().seq {
            self.report_stats();
            return;
        }
        self.state.borrow_mut().seq = seq;
        let Some(frame) = self.mailbox.take() else { return };
        let (dmabuf, captured) = (frame.is_dmabuf(), frame.pts_us);
        match texture::build(&WidgetExt::display(&self.picture), frame) {
            Ok(t) => {
                self.picture.set_paintable(Some(&t));
                let mut s = self.state.borrow_mut();
                s.frames += 1;
                if let Some(off) = s.offset_us {
                    let lat = ac_remote::clock::now_us() as i64 - (captured as i64 - off);
                    if (0..5_000_000).contains(&lat) {
                        s.latency_us += lat as u64;
                        s.latency_n += 1;
                    }
                }
            }
            Err(e) if dmabuf => {
                if let Some(m) = &self.media {
                    m.disable_dmabuf(&e.to_string());
                }
            }
            Err(e) => tracing::warn!("remote {}: could not build a texture: {e}", self.host.name),
        }
        self.report_stats();
    }

    fn report_stats(&self) {
        let mut s = self.state.borrow_mut();
        let at = *s.stats_at.get_or_insert_with(Instant::now);
        let dt = at.elapsed().as_secs_f64();
        if dt < 1.0 {
            return;
        }
        // Every 5 s: is the host still answering on the control stream (where
        // keys and clicks go), and was there input to answer.
        if s.connected && s.logged_at.is_none_or(|t| t.elapsed() >= Duration::from_secs(5)) {
            let pong = s.last_clock.map(|t| format!("{:.1} s ago", t.elapsed().as_secs_f32())).unwrap_or_else(|| "never".into());
            tracing::debug!(
                "remote {}: {:.0} fps, rtt {:.0} ms, last pong {pong}, {} inputs sent, forwarding {}, selected {}, window active {}",
                self.host.name,
                s.frames as f64 / dt,
                s.rtt_us as f64 / 1000.0,
                s.inputs_sent,
                s.forwarding,
                self.selected.get(),
                self.window.is_active()
            );
            if s.last_clock.is_some_and(|t| t.elapsed() > Duration::from_secs(2)) {
                tracing::warn!("remote {}: the host stopped answering on the control stream", self.host.name);
            }
            s.inputs_sent = 0;
            s.logged_at = Some(Instant::now());
        }
        let text = if s.connected {
            let lat = if s.latency_n > 0 { format!("{:.0} ms", s.latency_us as f64 / s.latency_n as f64 / 1000.0) } else { "– ms".into() };
            format!("{lat} · {:.0} fps · {}×{}", s.frames as f64 / dt, s.stream.0, s.stream.1)
        } else {
            String::new()
        };
        self.stats.set_label(&text);
        self.stats.set_tooltip_text(Some(&format!(
            "Capture to screen: {}\nNetwork round trip: {:.1} ms",
            if s.latency_n > 0 { format!("{:.1} ms", s.latency_us as f64 / s.latency_n as f64 / 1000.0) } else { "unknown".into() },
            s.rtt_us as f64 / 1000.0
        )));
        s.frames = 0;
        s.latency_us = 0;
        s.latency_n = 0;
        s.stats_at = Some(Instant::now());
    }

    /// Widget position → normalised position on the remote screen.
    fn to_stream(&self, x: f64, y: f64) -> Option<(f32, f32)> {
        let (fw, fh) = self.mailbox.size()?;
        let lb = Letterbox::new(self.picture.width() as f64, self.picture.height() as f64, fw, fh)?;
        let (rx, ry, rw, rh) = lb.rect();
        Some((((x - rx) / rw).clamp(0.0, 1.0) as f32, ((y - ry) / rh).clamp(0.0, 1.0) as f32))
    }

    fn send_motion(&self, x: f64, y: f64) {
        let Some((nx, ny)) = self.to_stream(x, y) else { return };
        let seq = {
            let mut s = self.state.borrow_mut();
            s.motion_seq = s.motion_seq.wrapping_add(1);
            s.motion_seq
        };
        let _ = self.net.tx.send(Outgoing::Motion(Motion::Abs { seq, x: nx, y: ny }));
    }

    /// An event's position in the picture's coordinates.
    fn local(&self, ev: &gdk::Event) -> Option<(f64, f64)> {
        let (x, y) = ev.position()?;
        let native = self.picture.native()?;
        let (tx, ty) = native.surface_transform();
        let p = native.compute_point(&self.picture, &gtk::graphene::Point::new((x - tx) as f32, (y - ty) as f32))?;
        Some((p.x() as f64, p.y() as f64))
    }

    /// Raw pointer events, so a drag reaches the PC whole even when it
    /// leaves the picture (the press grabs the pointer for this widget).
    fn on_pointer(self: &Rc<Self>, ev: &gdk::Event) -> glib::Propagation {
        match ev.event_type() {
            gdk::EventType::MotionNotify => {
                if self.active()
                    && let Some((x, y)) = self.local(ev)
                {
                    self.send_motion(x, y);
                }
                glib::Propagation::Proceed
            }
            gdk::EventType::ButtonPress => {
                let Some(button) = ev.downcast_ref::<gdk::ButtonEvent>().map(|b| b.button()) else { return glib::Propagation::Proceed };
                self.picture.grab_focus();
                if !self.selected.get() {
                    // The click picks this PC; it stays here.
                    self.state.borrow_mut().swallowed_buttons.insert(button);
                    self.tab.viewer_select(&self.host.fingerprint);
                    return glib::Propagation::Stop;
                }
                let (connected, forwarding) = {
                    let s = self.state.borrow();
                    (s.connected, s.forwarding)
                };
                if connected && !forwarding {
                    // Click to take back control; the click itself stays here.
                    self.state.borrow_mut().swallowed_buttons.insert(button);
                    self.set_forwarding(true);
                    return glib::Propagation::Stop;
                }
                if !self.active() {
                    return glib::Propagation::Proceed;
                }
                self.remote_focus(false);
                if let Some((x, y)) = self.local(ev) {
                    self.send_motion(x, y);
                }
                if let Some(code) = evdev_button(button) {
                    self.state.borrow_mut().buttons.insert(code);
                    self.send(ClientMsg::Button { code, pressed: true });
                }
                glib::Propagation::Stop
            }
            gdk::EventType::ButtonRelease => {
                let Some(button) = ev.downcast_ref::<gdk::ButtonEvent>().map(|b| b.button()) else { return glib::Propagation::Proceed };
                if self.state.borrow_mut().swallowed_buttons.remove(&button) {
                    return glib::Propagation::Stop;
                }
                // Sent even if control was released meanwhile: the PC saw the press.
                if let Some(code) = evdev_button(button)
                    && self.state.borrow_mut().buttons.remove(&code)
                {
                    self.send(ClientMsg::Button { code, pressed: false });
                }
                glib::Propagation::Stop
            }
            _ => glib::Propagation::Proceed,
        }
    }

    fn attach_pointer(self: &Rc<Self>) {
        let w = &self.picture;
        let legacy = gtk::EventControllerLegacy::new();
        {
            let weak = Rc::downgrade(self);
            legacy.connect_event(move |_, ev| match weak.upgrade() {
                Some(v) => v.on_pointer(ev),
                None => glib::Propagation::Proceed,
            });
        }
        w.add_controller(legacy);

        let scroll = gtk::EventControllerScroll::new(gtk::EventControllerScrollFlags::BOTH_AXES);
        {
            let weak = Rc::downgrade(self);
            scroll.connect_scroll(move |c, dx, dy| {
                let Some(v) = weak.upgrade() else { return glib::Propagation::Proceed };
                if !v.active() {
                    return glib::Propagation::Proceed;
                }
                let per_notch = if c.unit() == gdk::ScrollUnit::Wheel { 1.0 } else { PIXELS_PER_NOTCH };
                let (ix, iy) = {
                    let mut s = v.state.borrow_mut();
                    s.wheel.0 += dx / per_notch * 120.0;
                    s.wheel.1 += dy / per_notch * 120.0;
                    let (ix, iy) = (s.wheel.0.trunc(), s.wheel.1.trunc());
                    s.wheel.0 -= ix;
                    s.wheel.1 -= iy;
                    (ix as i32, iy as i32)
                };
                if ix != 0 || iy != 0 {
                    v.remote_focus(false);
                    v.send(ClientMsg::Scroll { v120_x: ix, v120_y: iy });
                }
                glib::Propagation::Stop
            });
        }
        w.add_controller(scroll);
    }

    /// Keys are caught on the window, before Test Bed's own shortcuts, and
    /// sent as evdev codes: the PC applies its own keyboard layout.
    fn attach_keys(self: &Rc<Self>) {
        let keys = gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        {
            let weak = Rc::downgrade(self);
            keys.connect_key_pressed(move |_, keyval, keycode, state| {
                let Some(v) = weak.upgrade() else { return glib::Propagation::Proceed };
                if !v.root.is_mapped() || !v.selected.get() {
                    return glib::Propagation::Proceed;
                }
                if crate::remote_viewer::desktop_key(keyval) {
                    return glib::Propagation::Stop;
                }
                if state.contains(CHORD) && v.chord(keyval) {
                    v.state.borrow_mut().swallowed.insert(keycode);
                    return glib::Propagation::Stop;
                }
                let Some(code) = evdev_from_gtk(keycode).filter(|_| v.active()) else {
                    return glib::Propagation::Proceed;
                };
                // Held keys repeat on the PC itself.
                if v.state.borrow_mut().keys.insert(code) {
                    v.remote_focus(false);
                    v.send(ClientMsg::Key { code, pressed: true });
                }
                glib::Propagation::Stop
            });
        }
        {
            let weak = Rc::downgrade(self);
            keys.connect_key_released(move |_, keyval, keycode, _| {
                let Some(v) = weak.upgrade() else { return };
                if crate::remote_viewer::desktop_key(keyval) {
                    return;
                }
                if v.state.borrow_mut().swallowed.remove(&keycode) {
                    return;
                }
                let Some(code) = evdev_from_gtk(keycode) else { return };
                if v.state.borrow_mut().keys.remove(&code) {
                    v.send(ClientMsg::Key { code, pressed: false });
                }
            });
        }
        self.window.add_controller(keys.clone());
        *self.keys.borrow_mut() = Some(keys);

        let weak = Rc::downgrade(self);
        let id = self.window.connect_is_active_notify(move |w| {
            let Some(v) = weak.upgrade() else { return };
            if !w.is_active() {
                // Keys held when focus left would stay down on the PC.
                v.release_all();
                v.state.borrow_mut().swallowed.clear();
            }
            v.update_grab();
        });
        *self.window_active.borrow_mut() = Some(id);
    }

    /// Ctrl+Alt+Shift chords; true if handled.
    fn chord(self: &Rc<Self>, keyval: gdk::Key) -> bool {
        let Some(c) = keyval.to_lower().to_unicode() else { return false };
        match c {
            'q' => {
                let f = !self.state.borrow().forwarding;
                self.set_forwarding(f);
            }
            'f' => self.toggle_fullscreen(),
            'w' => self.float_front(),
            's' => self.switch_sides(),
            'r' => {
                self.reconnect();
                return true;
            }
            'd' => {
                self.close();
                return true;
            }
            '1'..='9' => {
                let name = self.state.borrow().monitors.get(c as usize - '1' as usize).map(|m| m.name.clone());
                match name {
                    Some(n) => self.switch_monitor(&n),
                    None => return false,
                }
            }
            _ => return false,
        }
        // The chord's modifiers already reached the PC: let go of them there.
        if self.state.borrow().connected {
            self.release_all();
        }
        true
    }

    /// Ctrl+Shift+Esc on the PC, which opens Windows' Task Manager.
    fn open_task_manager(&self) {
        if !self.state.borrow().connected {
            return;
        }
        // Keys still held here would turn the chord into something else.
        self.release_all();
        const CHORD: [u16; 3] = [KEY_LEFTCTRL, KEY_LEFTSHIFT, KEY_ESC];
        for code in CHORD {
            self.send(ClientMsg::Key { code, pressed: true });
        }
        for code in CHORD.into_iter().rev() {
            self.send(ClientMsg::Key { code, pressed: false });
        }
        self.picture.grab_focus();
    }

    /// Drops the connection and dials again at once, also cutting short a
    /// wait between retries. The PC lets go of every key and button and
    /// starts input afresh: the fix for a keyboard or mouse that stopped.
    fn reconnect(&self) {
        if self.state.borrow().fatal || self.closed.get() {
            return;
        }
        if self.state.borrow().connected {
            self.release_all();
        }
        {
            let mut s = self.state.borrow_mut();
            s.connected = false;
            s.swallowed.clear();
            s.swallowed_buttons.clear();
        }
        self.update_grab();
        self.switch_button.set_sensitive(false);
        self.send_button.set_sensitive(false);
        self.receive_button.set_sensitive(false);
        self.screenshot_button.set_sensitive(false);
        self.sharp_button.set_sensitive(false);
        self.task_manager_button.set_sensitive(false);
        self.float_button.set_sensitive(false);
        self.show_status(&format!("Reconnecting to {}…", self.host.name), "");
        let _ = self.net.tx.send(Outgoing::Reconnect(Instant::now()));
        self.picture.grab_focus();
    }

    /// Disconnects and takes this PC off the tab.
    pub fn close(&self) {
        if self.closed.replace(true) {
            return;
        }
        let browser = self.browser.borrow_mut().take();
        if let Some(b) = browser {
            b.close();
        }
        let picker = self.picker.borrow_mut().take();
        if let Some(p) = picker {
            p.close();
        }
        if self.state.borrow().connected {
            self.release_all();
        }
        if self.state.borrow().fullscreen {
            self.toggle_fullscreen();
        }
        self.end_float(None);
        self.update_grab();
        let _ = self.net.tx.send(Outgoing::Quit);
        self.net.quit.store(true, std::sync::atomic::Ordering::Relaxed);
        if let Some(k) = self.keys.take() {
            self.window.remove_controller(&k);
        }
        if let Some(id) = self.window_active.take() {
            self.window.disconnect(id);
        }
        self.tab.viewer_closed(&self.host.fingerprint);
    }
}

/// Keys left to the desktop: Page Up is this PC's screenshot key, so it is
/// never sent to a phone or a remote PC (a screenshot can then be taken
/// while Test Bed has the keyboard).
pub(crate) fn desktop_key(key: gdk::Key) -> bool {
    matches!(key, gdk::Key::Page_Up)
}

/// Saves what `picture` shows now as a PNG in Pictures/Screenshots, named
/// after `name`; `said` gets the outcome, for a toast.
pub(crate) fn save_screenshot(picture: &gtk::Picture, name: &str, said: impl Fn(String) + 'static) {
    let Some(texture) = picture.paintable().and_downcast::<gdk::Texture>() else {
        return said(format!("No picture from {name} yet"));
    };
    // Read back here (a dma-buf texture needs GTK's GL); written off the main thread.
    let png = crate::texture::png_bytes(&texture);
    let pictures = glib::user_special_dir(glib::UserDirectory::Pictures).unwrap_or_else(|| glib::home_dir().join("Pictures"));
    let dir = pictures.join("Screenshots");
    let when = glib::DateTime::now_local().ok().and_then(|d| d.format("%Y-%m-%d %H-%M-%S").ok()).map(|s| s.to_string()).unwrap_or_default();
    let file = ac_remote::files::safe_name(&format!("{name} {when}.png"));
    let (tx, rx) = async_channel::bounded::<Result<std::path::PathBuf, String>>(1);
    std::thread::spawn(move || {
        let r = std::fs::create_dir_all(&dir).and_then(|()| {
            let path = ac_remote::files::unique_path(&dir, &file);
            std::fs::write(&path, &png).map(|()| path)
        });
        let _ = tx.send_blocking(r.map_err(|e| format!("{e}")));
    });
    let name = name.to_string();
    glib::spawn_future_local(async move {
        match rx.recv().await {
            Ok(Ok(path)) => said(format!("Screenshot of {name} saved: {}", path.display())),
            Ok(Err(e)) => said(format!("Couldn't save the screenshot: {e}")),
            Err(_) => {}
        }
    });
}

pub(crate) fn evdev_button(gtk_button: u32) -> Option<u16> {
    Some(match gtk_button {
        1 => 0x110, // BTN_LEFT
        2 => 0x112, // BTN_MIDDLE
        3 => 0x111, // BTN_RIGHT
        8 => 0x113, // BTN_SIDE
        9 => 0x114, // BTN_EXTRA
        _ => return None,
    })
}

fn open_decoder(media: Option<&MediaContext>, backend: &mut Backend) -> Option<Decoder> {
    if *backend != Backend::Software
        && let Some(hw) = media.and_then(|m| m.hw_device())
    {
        match Decoder::new(VideoCodec::H264, Some(hw)) {
            Ok(d) => return Some(d),
            Err(e) => tracing::warn!("remote: VA-API decoder unavailable ({e}); using software"),
        }
    }
    *backend = Backend::Software;
    Decoder::new(VideoCodec::H264, None).map_err(|e| tracing::error!("remote: no H.264 decoder: {e}")).ok()
}

/// Decodes frames as they arrive; the newest one waits in the mailbox.
fn decode_loop(rx: mpsc::Receiver<(FrameMeta, Vec<u8>)>, mailbox: &Mailbox, media: Option<&MediaContext>, net: &tokio::sync::mpsc::UnboundedSender<Outgoing>) {
    let mut backend = media.map_or(Backend::Software, |m| m.backend());
    let Some(mut decoder) = open_decoder(media, &mut backend) else { return };
    let mut errors: VecDeque<Instant> = VecDeque::new();
    let mut last_key_request = Instant::now() - KEYFRAME_MIN_INTERVAL;
    for (meta, data) in rx {
        if backend == Backend::VaapiDmabuf && media.is_some_and(|m| m.backend() != Backend::VaapiDmabuf) {
            backend = Backend::VaapiCopy;
        }
        let out = if backend == Backend::VaapiDmabuf { HwOutput::Dmabuf } else { HwOutput::Copy };
        match decoder.decode(&data, meta.capture_us, meta.keyframe, out) {
            Ok(Some(frame)) => mailbox.put(frame),
            Ok(None) => {}
            Err(e) => {
                tracing::debug!("remote decode error: {e}");
                let now = Instant::now();
                errors.push_back(now);
                while errors.front().is_some_and(|t| now.duration_since(*t) > ERROR_WINDOW) {
                    errors.pop_front();
                }
                if last_key_request.elapsed() >= KEYFRAME_MIN_INTERVAL {
                    last_key_request = now;
                    let _ = net.send(Outgoing::Msg(ClientMsg::RequestKeyframe));
                }
                if errors.len() >= ERROR_BURST && decoder.is_hw() {
                    tracing::warn!("remote: hardware decoding keeps failing ({e}); switching to software");
                    backend = Backend::Software;
                    let Some(d) = open_decoder(None, &mut backend) else { return };
                    decoder = d;
                    errors.clear();
                }
            }
        }
    }
}
