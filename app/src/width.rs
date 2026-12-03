//! How wide the window is, in bands, so bars can drop their words when the
//! window is tiled beside another app instead of pushing the window wider
//! than its tile (which cut off the header's close button).

use std::cell::RefCell;
use std::rc::Rc;

use adw::prelude::*;

/// The window's width band, widest first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Width {
    /// Room for every label.
    Wide,
    /// Up to 1300 px: a connected PC's bar loses its words.
    Narrow,
    /// Up to 1000 px (half a 1920 px screen): the phone bars lose theirs.
    Compact,
    /// Up to 720 px: the tabs too, and the entries get shorter.
    Tiny,
}

/// Calls `f` with the band now and whenever it changes. The bands don't
/// overlap: a window applies one breakpoint at a time.
pub fn watch(window: &adw::ApplicationWindow, f: impl Fn(Width) + 'static) {
    // A window with breakpoints needs a minimum size of its own.
    if window.width_request() < 0 || window.height_request() < 0 {
        window.set_size_request(480, 294);
    }
    let f: Rc<dyn Fn(Width)> = Rc::new(f);
    let current = Rc::new(RefCell::new(Width::Wide));
    for (band, condition) in [
        (Width::Narrow, "max-width: 1300px and min-width: 1001px"),
        (Width::Compact, "max-width: 1000px and min-width: 721px"),
        (Width::Tiny, "max-width: 720px"),
    ] {
        let Ok(c) = adw::BreakpointCondition::parse(condition) else { continue };
        let bp = adw::Breakpoint::new(c);
        {
            let (f, current) = (f.clone(), current.clone());
            bp.connect_apply(move |_| {
                *current.borrow_mut() = band;
                f(band);
            });
        }
        {
            // Back to Wide, unless another band was applied meanwhile.
            let (f, current) = (f.clone(), current.clone());
            bp.connect_unapply(move |_| {
                if *current.borrow() == band {
                    *current.borrow_mut() = Width::Wide;
                    f(Width::Wide);
                }
            });
        }
        window.add_breakpoint(bp);
    }
}

/// A button's words, shown only while the window is wider than `drop_at`.
#[cfg_attr(windows, allow(dead_code))] // the phone bars are Linux only
pub struct Words {
    parts: Vec<(adw::ButtonContent, String, Width)>,
}

#[cfg_attr(windows, allow(dead_code))]
impl Words {
    pub fn new() -> Self {
        Self { parts: Vec::new() }
    }

    /// `content` keeps its label while the band is wider than `drop_at`.
    pub fn add(&mut self, content: &adw::ButtonContent, drop_at: Width) {
        self.parts.push((content.clone(), content.label().to_string(), drop_at));
    }

    pub fn apply(&self, w: Width) {
        for (c, label, drop_at) in &self.parts {
            c.set_label(if w >= *drop_at { "" } else { label });
        }
    }
}
