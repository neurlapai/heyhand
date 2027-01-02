//! The desktop on Linux: X11, or a Wayland session through its portal.

use crate::wayland::Wayland;
use crate::x11::{self, X11};
use anyhow::Result;
use heyhand_core::Button;
use image::RgbImage;
use std::path::Path;
use std::time::Duration;

pub enum Linux {
    X11(Box<X11>),
    Wayland(Box<Wayland>),
}

/// Modifier keys held down around an action.
enum Held {
    X11(x11::Held),
    Wayland(Vec<crate::wayland::Press>),
}

/// Calls the same method on whichever desktop this is.
macro_rules! each {
    ($self:expr, $desktop:ident => $call:expr) => {
        match $self {
            Linux::X11($desktop) => $call,
            Linux::Wayland($desktop) => $call,
        }
    };
}

/// Whether this program runs in a Wayland session.
pub fn wayland_session() -> bool {
    std::env::var_os("WAYLAND_DISPLAY").is_some_and(|name| !name.is_empty())
        || std::env::var("XDG_SESSION_TYPE").is_ok_and(|kind| kind == "wayland")
}

impl Linux {
    /// Opens the Wayland session this program runs in, or else the X display.
    /// With `x11`, or a display named, it is X11 even in a Wayland session,
    /// where that reaches XWayland applications only.
    pub fn open(display: Option<&str>, x11: bool, state_dir: &Path) -> Result<Self> {
        if wayland_session() && !x11 && display.is_none() {
            Wayland::open(state_dir).map(|wayland| Self::Wayland(Box::new(wayland)))
        } else {
            X11::open(display).map(|x11| Self::X11(Box::new(x11)))
        }
    }

    pub fn name(&self) -> &'static str {
        match self {
            Self::X11(_) => X11::NAME,
            Self::Wayland(_) => Wayland::NAME,
        }
    }

    /// Tells why the screen is no longer shared, where the desktop can stop the sharing.
    pub fn watch(&self) -> Option<crate::Watch> {
        match self {
            Self::X11(_) => None,
            Self::Wayland(wayland) => Some(Box::new(wayland.watch())),
        }
    }

    pub fn size(&self) -> Result<(u32, u32)> {
        each!(self, d => d.size())
    }

    pub fn pointer(&self) -> Result<(i32, i32)> {
        each!(self, d => d.pointer())
    }

    pub fn capture(&self, x: i32, y: i32, w: u32, h: u32, cursor: bool) -> Result<RgbImage> {
        each!(self, d => d.capture(x, y, w, h, cursor))
    }

    pub fn move_to(&mut self, x: i32, y: i32) -> Result<()> {
        each!(self, d => d.move_to(x, y))
    }

    pub fn button(&mut self, button: Button, down: bool) -> Result<()> {
        each!(self, d => d.button(button, down))
    }

    pub fn click(&mut self, button: Button, count: u8) -> Result<()> {
        each!(self, d => d.click(button, count))
    }

    pub fn drag(&mut self, from: [i32; 2], to: [i32; 2], button: Button) -> Result<()> {
        each!(self, d => d.drag(from, to, button))
    }

    pub fn scroll(&mut self, dx: i32, dy: i32) -> Result<()> {
        each!(self, d => d.scroll(dx, dy))
    }

    pub fn type_text(&mut self, text: &str) -> Result<()> {
        each!(self, d => d.type_text(text))
    }

    /// Fails if `text` cannot be typed, with nothing typed yet. X11 types anything.
    pub fn check_text(&mut self, text: &str) -> Result<()> {
        match self {
            Self::X11(_) => Ok(()),
            Self::Wayland(wayland) => wayland.check_text(text),
        }
    }

    pub fn key_combo(&mut self, combo: &str, repeat: u32) -> Result<()> {
        each!(self, d => d.key_combo(combo, repeat))
    }

    pub fn hold_combo(&mut self, combo: &str, duration: Duration, guard: &crate::control::Guard<'_>) -> Result<()> {
        each!(self, d => d.hold_combo(combo, duration, guard))
    }

    /// Holds the keys of `modifiers` while `action` runs.
    pub fn with_modifiers(
        &mut self,
        modifiers: Option<&str>,
        action: impl FnOnce(&mut Self) -> Result<()>,
    ) -> Result<()> {
        let Some(combo) = modifiers.filter(|m| !m.is_empty()) else { return action(self) };
        let held = match self {
            Self::X11(x) => Held::X11(x.hold_modifiers(combo)?),
            Self::Wayland(w) => Held::Wayland(w.hold_modifiers(combo)?),
        };
        let result = action(self);
        match (self, held) {
            (Self::X11(x), Held::X11(held)) => x.release_modifiers(held)?,
            (Self::Wayland(w), Held::Wayland(held)) => w.release_modifiers(held),
            _ => {}
        }
        result
    }
}
