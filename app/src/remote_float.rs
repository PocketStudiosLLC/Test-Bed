//! Float: one window of the remote PC in a window of its own on this PC, so
//! it tiles beside local apps (on Hyprland like any other window) while the
//! PC tab goes on showing that PC's screen.
//!
//! A Hyprland host treats it as an external monitor: the window goes alone
//! onto a virtual monitor of its own, and that monitor is what shows here, so
//! nothing open on the PC's own screens covers it or takes its clicks (and
//! its menus and dialogs show too). It goes back where it was when the float
//! closes. A Windows host streams just the window, in place.
//!
//! Keys and clicks here go to the floated window: the host focuses it first,
//! and puts back the window that was in front once the PC tab's viewer is
//! used again (see `Viewer::remote_focus`). Hyprland's own
//! shortcuts stay with this PC here, unlike in the viewer.
//!
//! Its toolbar: the window's title, Fullscreen, Screenshot (of this window
//! alone) and Close, which stops the stream.

use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::rc::{Rc, Weak};
use std::sync::Arc;

use ac_input::Letterbox;
use ac_input::pc_keys::evdev_from_gtk;
use ac_media::Mailbox;
use ac_remote::proto::ClientMsg;
use adw::prelude::*;
use gtk::{gdk, glib};

use crate::remote_viewer::Viewer;
use crate::texture;

/// Touchpad scrolling: pixels per wheel notch (as in the viewer).
const PIXELS_PER_NOTCH: f64 = 20.0;
/// The window opens no larger than this; the compositor may tile it anyway.
const MAX_OPEN: (f64, f64) = (1280.0, 860.0);

pub struct FloatWindow {
    pub window: gtk::Window,
    picture: gtk::Picture,
    title: gtk::Label,
    fullscreen_button: gtk::Button,
    toasts: adw::ToastOverlay,
    pub mailbox: Arc<Mailbox>,
    viewer: Weak<Viewer>,
    /// The host's id for the window floated.
    pub id: Cell<u64>,
    seq: Cell<u64>,
    host_name: String,
    keys: RefCell<HashSet<u16>>,
    buttons: RefCell<HashSet<u16>>,
    wheel: Cell<(f64, f64)>,
    /// Where the pointer is over the picture, for a scroll.
    pointer: Cell<Option<(f64, f64)>>,
    /// Closed by the viewer (the stream ended), not by the user.
    ended: Cell<bool>,
}

impl FloatWindow {
    pub fn open(viewer: &Rc<Viewer>, mailbox: Arc<Mailbox>, app_window: &adw::ApplicationWindow, host_name: &str, offload: bool) -> Rc<Self> {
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
        offloaded.set_hexpand(true);
        offloaded.set_vexpand(true);
        // Toolbar buttons never take the focus: keys stay with the picture.
        let button = |icon: &str, tip: &str| gtk::Button::builder().icon_name(icon).tooltip_text(tip).focus_on_click(false).css_classes(["flat"]).build();
        let title = gtk::Label::builder()
            .label(host_name)
            .css_classes(["heading"])
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .hexpand(true)
            .halign(gtk::Align::Start)
            .build();
        let fullscreen_button = button("view-fullscreen-symbolic", "Fullscreen");
        let screenshot_button = button("camera-photo-symbolic", "Save a screenshot of this window to Pictures/Screenshots on this PC");
        let close_button = button("window-close-symbolic", "Close: stop floating this window");
        let bar = gtk::Box::builder().spacing(6).css_classes(["remote-bar"]).build();
        bar.append(&title);
        bar.append(&screenshot_button);
        bar.append(&fullscreen_button);
        bar.append(&close_button);
        let content = gtk::Box::builder().orientation(gtk::Orientation::Vertical).build();
        content.append(&bar);
        content.append(&offloaded);
        let toasts = adw::ToastOverlay::new();
        toasts.set_child(Some(&content));
        let window = gtk::Window::builder().title(format!("Float · {host_name}")).child(&toasts).default_width(960).default_height(640).build();
        if let Some(app) = app_window.application() {
            window.set_application(Some(&app));
        }
        let f = Rc::new(Self {
            window,
            picture,
            title,
            fullscreen_button,
            toasts,
            mailbox,
            viewer: Rc::downgrade(viewer),
            id: Cell::new(0),
            seq: Cell::new(0),
            host_name: host_name.to_string(),
            keys: RefCell::default(),
            buttons: RefCell::default(),
            wheel: Cell::new((0.0, 0.0)),
            pointer: Cell::new(None),
            ended: Cell::new(false),
        });
        {
            let weak = Rc::downgrade(&f);
            f.picture.add_tick_callback(move |_, _| match weak.upgrade() {
                Some(f) => {
                    f.present_frame();
                    glib::ControlFlow::Continue
                }
                None => glib::ControlFlow::Break,
            });
        }
        {
            let weak = Rc::downgrade(&f);
            f.fullscreen_button.connect_clicked(move |_| {
                if let Some(f) = weak.upgrade() {
                    if f.window.is_fullscreen() {
                        f.window.unfullscreen();
                    } else {
                        f.window.fullscreen();
                    }
                }
            });
        }
        {
            let weak = Rc::downgrade(&f);
            f.window.connect_fullscreened_notify(move |w| {
                if let Some(f) = weak.upgrade() {
                    let on = w.is_fullscreen();
                    f.fullscreen_button.set_icon_name(if on { "view-restore-symbolic" } else { "view-fullscreen-symbolic" });
                    f.fullscreen_button.set_tooltip_text(Some(if on { "Leave fullscreen" } else { "Fullscreen" }));
                }
            });
        }
        {
            let weak = Rc::downgrade(&f);
            screenshot_button.connect_clicked(move |_| {
                if let Some(f) = weak.upgrade() {
                    let toasts = f.toasts.downgrade();
                    let name = f.window.title().map(|t| t.to_string()).unwrap_or_else(|| f.host_name.clone());
                    crate::remote_viewer::save_screenshot(&f.picture, &name, move |text| {
                        if let Some(t) = toasts.upgrade() {
                            t.add_toast(adw::Toast::new(&text));
                        }
                    });
                }
            });
        }
        {
            let window = f.window.downgrade();
            close_button.connect_clicked(move |_| {
                if let Some(w) = window.upgrade() {
                    w.close();
                }
            });
        }
        {
            let weak = Rc::downgrade(&f);
            f.window.connect_close_request(move |_| {
                if let Some(f) = weak.upgrade() {
                    f.release_all();
                    if !f.ended.get()
                        && let Some(v) = f.viewer.upgrade()
                    {
                        v.float_closed();
                    }
                }
                glib::Propagation::Proceed
            });
        }
        {
            let weak = Rc::downgrade(&f);
            f.window.connect_is_active_notify(move |w| {
                if !w.is_active()
                    && let Some(f) = weak.upgrade()
                {
                    // Keys held when focus left would stay down on the PC.
                    f.release_all();
                }
            });
        }
        f.attach_pointer();
        f.attach_keys();
        f
    }

    /// The stream (re)started: `title` is the window's on the PC.
    pub fn floating(&self, id: u64, title: &str, width: u32, height: u32) {
        let first = self.id.replace(id) == 0;
        self.mailbox.set_size(width, height);
        let title = if title.is_empty() { "Window".to_string() } else { title.to_string() };
        let full = format!("{title} — {}", self.host_name);
        self.window.set_title(Some(&full));
        self.title.set_label(&full);
        self.title.set_tooltip_text(Some(&full));
        if first {
            let scale = (MAX_OPEN.0 / width.max(1) as f64).min(MAX_OPEN.1 / height.max(1) as f64).min(1.0);
            self.window.set_default_size((width as f64 * scale).round() as i32, (height as f64 * scale).round() as i32);
            self.window.present();
        }
    }

    /// The stream ended: closes without asking the host to stop it.
    pub fn end(&self) {
        self.ended.set(true);
        self.window.close();
    }

    fn present_frame(&self) {
        let seq = self.mailbox.seq();
        if seq == self.seq.replace(seq) {
            return;
        }
        let Some(frame) = self.mailbox.take() else { return };
        match texture::build(&WidgetExt::display(&self.picture), frame) {
            Ok(t) => self.picture.set_paintable(Some(&t)),
            Err(e) => tracing::warn!("float {}: could not build a texture: {e}", self.host_name),
        }
    }

    fn send(&self, m: ClientMsg) {
        if let Some(v) = self.viewer.upgrade() {
            v.float_send(m);
        }
    }

    fn release_all(&self) {
        let keys: Vec<u16> = self.keys.borrow_mut().drain().collect();
        let buttons: Vec<u16> = self.buttons.borrow_mut().drain().collect();
        for code in keys {
            self.send(ClientMsg::Key { code, pressed: false });
        }
        for code in buttons {
            self.send(ClientMsg::Button { code, pressed: false });
        }
    }

    /// Widget position → normalised position in the window on the PC.
    fn to_stream(&self, x: f64, y: f64) -> Option<(f32, f32)> {
        let (fw, fh) = self.mailbox.size()?;
        let lb = Letterbox::new(self.picture.width() as f64, self.picture.height() as f64, fw, fh)?;
        let (rx, ry, rw, rh) = lb.rect();
        Some((((x - rx) / rw).clamp(0.0, 1.0) as f32, ((y - ry) / rh).clamp(0.0, 1.0) as f32))
    }

    fn motion(&self, x: f64, y: f64) {
        if let (Some((nx, ny)), Some(v)) = (self.to_stream(x, y), self.viewer.upgrade()) {
            v.float_motion(nx, ny);
        }
    }

    /// Keys and clicks from here on are for the floated window.
    fn take_focus(&self) {
        if let Some(v) = self.viewer.upgrade() {
            v.remote_focus(true);
        }
    }

    fn attach_pointer(self: &Rc<Self>) {
        let motion = gtk::EventControllerMotion::new();
        {
            let weak = Rc::downgrade(self);
            // Hovering doesn't move the PC's pointer, so watching this window
            // doesn't fight whoever (or whatever) is using the PC: it moves
            // there for a click, a drag or a scroll.
            motion.connect_motion(move |_, x, y| {
                if let Some(f) = weak.upgrade() {
                    f.pointer.set(Some((x, y)));
                    if f.window.is_active() && !f.buttons.borrow().is_empty() {
                        f.motion(x, y);
                    }
                }
            });
        }
        {
            let weak = Rc::downgrade(self);
            motion.connect_leave(move |_| {
                if let Some(f) = weak.upgrade() {
                    f.pointer.set(None);
                }
            });
        }
        self.picture.add_controller(motion);

        let click = gtk::GestureClick::builder().button(0).build();
        {
            let weak = Rc::downgrade(self);
            click.connect_pressed(move |g, _, x, y| {
                let Some(f) = weak.upgrade() else { return };
                let Some(code) = evdev_button(g.current_button()) else { return };
                f.picture.grab_focus();
                f.take_focus();
                f.motion(x, y);
                f.buttons.borrow_mut().insert(code);
                f.send(ClientMsg::Button { code, pressed: true });
                g.set_state(gtk::EventSequenceState::Claimed);
            });
        }
        {
            let weak = Rc::downgrade(self);
            click.connect_released(move |g, _, x, y| {
                let Some(f) = weak.upgrade() else { return };
                let Some(code) = evdev_button(g.current_button()) else { return };
                if f.buttons.borrow_mut().remove(&code) {
                    f.motion(x, y);
                    f.send(ClientMsg::Button { code, pressed: false });
                }
            });
        }
        {
            // A drag that ends outside the window still lets go on the PC.
            let weak = Rc::downgrade(self);
            click.connect_unpaired_release(move |g, _, _, _, _| {
                let Some(f) = weak.upgrade() else { return };
                if let Some(code) = evdev_button(g.current_button())
                    && f.buttons.borrow_mut().remove(&code)
                {
                    f.send(ClientMsg::Button { code, pressed: false });
                }
            });
        }
        self.picture.add_controller(click);

        let scroll = gtk::EventControllerScroll::new(gtk::EventControllerScrollFlags::BOTH_AXES);
        {
            let weak = Rc::downgrade(self);
            scroll.connect_scroll(move |c, dx, dy| {
                let Some(f) = weak.upgrade() else { return glib::Propagation::Proceed };
                let Some((x, y)) = f.pointer.get() else { return glib::Propagation::Proceed };
                f.take_focus();
                f.motion(x, y);
                let per_notch = if c.unit() == gdk::ScrollUnit::Wheel { 1.0 } else { PIXELS_PER_NOTCH };
                let (mut wx, mut wy) = f.wheel.get();
                wx += dx / per_notch * 120.0;
                wy += dy / per_notch * 120.0;
                let (ix, iy) = (wx.trunc(), wy.trunc());
                f.wheel.set((wx - ix, wy - iy));
                if ix != 0.0 || iy != 0.0 {
                    f.send(ClientMsg::Scroll { v120_x: ix as i32, v120_y: iy as i32 });
                }
                glib::Propagation::Stop
            });
        }
        self.picture.add_controller(scroll);
    }

    fn attach_keys(self: &Rc<Self>) {
        let keys = gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        {
            let weak = Rc::downgrade(self);
            keys.connect_key_pressed(move |_, keyval, keycode, _| {
                let Some(f) = weak.upgrade() else { return glib::Propagation::Proceed };
                if crate::remote_viewer::desktop_key(keyval) {
                    return glib::Propagation::Stop;
                }
                let Some(code) = evdev_from_gtk(keycode) else { return glib::Propagation::Proceed };
                f.take_focus();
                // Held keys repeat on the PC itself.
                if f.keys.borrow_mut().insert(code) {
                    f.send(ClientMsg::Key { code, pressed: true });
                }
                glib::Propagation::Stop
            });
        }
        {
            let weak = Rc::downgrade(self);
            keys.connect_key_released(move |_, keyval, keycode, _| {
                let Some(f) = weak.upgrade() else { return };
                if crate::remote_viewer::desktop_key(keyval) {
                    return;
                }
                if let Some(code) = evdev_from_gtk(keycode)
                    && f.keys.borrow_mut().remove(&code)
                {
                    f.send(ClientMsg::Key { code, pressed: false });
                }
            });
        }
        self.window.add_controller(keys);
    }
}

fn evdev_button(gtk_button: u32) -> Option<u16> {
    crate::remote_viewer::evdev_button(gtk_button)
}
