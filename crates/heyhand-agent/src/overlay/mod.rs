//! What the person at this computer sees on the screen itself while it is
//! controlled: a glow around the edges of the screen, a coloured pointer where
//! the controller's pointer is, and a small message that says who controls it,
//! with a button to pause.
//!
//! All are drawn in windows of their own that let clicks through and are left
//! out of screen captures, so the controller neither sees nor hits them. The
//! button answers only to the mouse of the person at this computer.
//!
//! What is shown and when is the same on every system and lives in `engine`;
//! each system has a small backend that makes the windows and watches the mouse.

mod engine;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(windows)]
mod windows;
#[cfg(all(unix, not(target_os = "macos")))]
mod x11;

use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, AtomicU8, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// How long a screen capture waits for the indicator to leave the screen.
const CONCEAL_WAIT: Duration = Duration::from_millis(300);
/// How long after the indicator's windows are gone the screen is drawn without them.
const CONCEAL_SETTLE: Duration = Duration::from_millis(60);

/// What a press on the message asks for.
type Pressed = Box<dyn Fn() + Send + Sync>;

#[derive(Default)]
pub(crate) struct State {
    controlled: AtomicBool,
    paused: AtomicBool,
    /// The computers in control, as the message names them.
    who: Mutex<String>,
    /// Counts the controller's mouse presses, so each one shows once.
    presses: AtomicU32,
    /// It was wanted and could not be put on the screen.
    failed: AtomicBool,
    /// This system has a way to put it on the screen at all.
    able: AtomicBool,
    /// Run when the person at this computer presses the message's button.
    on_pause: Mutex<Option<Pressed>>,
    /// Run when they press the rest of the message.
    on_open: Mutex<Option<Pressed>>,
    pointing: Pointing,
    /// How many screen captures under way must not have the indicator in them.
    concealing: AtomicU32,
    /// Some of the indicator is on the screen.
    showing: AtomicBool,
    /// The system leaves the indicator out of screen captures by itself.
    left_out: AtomicBool,
}

/// What the message and the watch on the mouse tell each other.
#[derive(Default)]
pub(crate) struct Pointing {
    /// The message is on the screen and can be pressed.
    live: AtomicBool,
    /// Where on the screen the message's body is, and its button: x, y, width, height.
    body: [AtomicI32; 4],
    button: [AtomicI32; 4],
    /// Which part the person's pointer is over, went down on, and has pressed:
    /// one of the `ZONE_` values.
    hover: AtomicU8,
    held: AtomicU8,
    pressed: AtomicU8,
}

const ZONE_NONE: u8 = 0;
const ZONE_BODY: u8 = 1;
const ZONE_BUTTON: u8 = 2;

/// What the mouse did, as a backend's watch on it reports.
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Mouse {
    Moved,
    Down,
    Up,
}

impl Pointing {
    /// Takes one event of the mouse at `at`, in screen pixels. `real` says
    /// that it came from the mouse of the person at this computer and not
    /// from the controller. Returns whether to keep the event from the
    /// program beneath the pointer.
    ///
    /// The message's windows let all clicks through, so that what the
    /// controller clicks reaches what is beneath them and the controller can
    /// never press Pause. Only a real mouse may press the message, and those
    /// presses are kept from what is beneath.
    pub(crate) fn mouse(&self, what: Mouse, at: (i32, i32), real: bool) -> bool {
        let over = if real && self.live.load(Ordering::Relaxed) {
            let rect = |slots: &[AtomicI32; 4]| [0, 1, 2, 3].map(|i| slots[i].load(Ordering::Relaxed));
            zone(at, rect(&self.body), rect(&self.button))
        } else {
            ZONE_NONE
        };
        match what {
            Mouse::Moved => self.hover.store(over, Ordering::Relaxed),
            Mouse::Down if over != ZONE_NONE => {
                self.held.store(over, Ordering::Relaxed);
                return true;
            }
            Mouse::Up if real && self.held.load(Ordering::Relaxed) != ZONE_NONE => {
                // A press counts when the button comes up where it went down.
                if self.held.swap(ZONE_NONE, Ordering::Relaxed) == over {
                    self.pressed.store(over, Ordering::Relaxed);
                }
                return true;
            }
            _ => {}
        }
        false
    }
}

/// The switch for the on-screen indicator. Cloning gives another handle to the same one.
#[derive(Clone, Default)]
pub struct Overlay(Arc<State>);

impl Overlay {
    /// Starts the indicator, hidden until someone controls this computer.
    pub fn start() -> Self {
        let overlay = Self::default();
        #[cfg(windows)]
        let able = windows::start(overlay.0.clone());
        #[cfg(target_os = "macos")]
        let able = macos::start(overlay.0.clone());
        #[cfg(all(unix, not(target_os = "macos")))]
        let able = x11::start(overlay.0.clone());
        overlay.0.able.store(able, Ordering::Relaxed);
        overlay.0.left_out.store(cfg!(any(windows, target_os = "macos")), Ordering::Relaxed);
        overlay
    }

    /// Whether this computer says on its screen that it is controlled, so the
    /// agent's window need not stay in view to say it.
    pub fn shows_message(&self) -> bool {
        self.0.able.load(Ordering::Relaxed) && !self.failed()
    }

    /// Who controls this computer now; nobody, if `who` is empty.
    pub fn set_controllers(&self, who: &str) {
        if !who.is_empty() {
            *self.0.who.lock().unwrap_or_else(|e| e.into_inner()) = who.to_owned();
        }
        self.0.controlled.store(!who.is_empty(), Ordering::Relaxed);
    }

    pub fn set_paused(&self, paused: bool) {
        self.0.paused.store(paused, Ordering::Relaxed);
    }

    /// What to do when the person at this computer presses the message's
    /// button, and when they press the rest of it.
    pub fn on_press(&self, pause: impl Fn() + Send + Sync + 'static, open: impl Fn() + Send + Sync + 'static) {
        *self.0.on_pause.lock().unwrap_or_else(|e| e.into_inner()) = Some(Box::new(pause));
        *self.0.on_open.lock().unwrap_or_else(|e| e.into_inner()) = Some(Box::new(open));
    }

    /// Whether this computer is controlled with nothing on its screen to say so.
    pub fn failed(&self) -> bool {
        self.0.failed.load(Ordering::Relaxed)
    }

    /// Brackets a screen capture that must show the screen without the
    /// indicator: `true` before it, `false` after. Where the system leaves
    /// the indicator out of captures by itself this does nothing; elsewhere
    /// it takes the indicator off the screen until the capture is done.
    pub fn conceal(&self, on: bool) {
        let state = &self.0;
        if state.left_out.load(Ordering::Relaxed) {
            return;
        }
        if !on {
            if state.concealing.load(Ordering::Relaxed) > 0 {
                state.concealing.fetch_sub(1, Ordering::Relaxed);
            }
            return;
        }
        state.concealing.fetch_add(1, Ordering::Relaxed);
        let asked = Instant::now();
        let mut waited = false;
        while state.showing.load(Ordering::Relaxed) && asked.elapsed() < CONCEAL_WAIT {
            std::thread::sleep(Duration::from_millis(2));
            waited = true;
        }
        if waited {
            // The windows are gone; whatever draws the screen needs a moment to show it without them.
            std::thread::sleep(CONCEAL_SETTLE);
        }
    }

    /// The controller pressed a mouse button: ripple around the pointer.
    pub fn pressed(&self) {
        self.0.presses.fetch_add(1, Ordering::Relaxed);
    }
}

/// Puts the agent's window, titled `title`, in front again after it was
/// minimized, by asking the system: a minimized window may not be listening.
#[cfg(not(windows))]
pub fn bring_back(title: &str) {
    #[cfg(target_os = "macos")]
    {
        let _ = title;
        macos::bring_back();
    }
    #[cfg(not(target_os = "macos"))]
    x11::bring_back(title);
}

/// Which part of the message a point of the screen is on.
fn zone(point: (i32, i32), body: [i32; 4], button: [i32; 4]) -> u8 {
    let within = |[x, y, w, h]: [i32; 4]| w > 0 && point.0 >= x && point.0 < x + w && point.1 >= y && point.1 < y + h;
    if within(button) {
        ZONE_BUTTON
    } else if within(body) {
        ZONE_BODY
    } else {
        ZONE_NONE
    }
}

/// The pointer's outline, tip first, in units of about a pixel at 100% scaling.
const ARROW: [(f32, f32); 7] =
    [(0.0, 0.0), (0.0, 17.0), (3.9, 13.4), (6.6, 19.4), (9.2, 18.2), (6.6, 12.4), (11.8, 12.4)];

/// Distance from `p` to the edge of `polygon`, negative inside it.
fn signed_distance(polygon: &[(f32, f32)], p: (f32, f32)) -> f32 {
    let mut nearest = f32::MAX;
    let mut inside = false;
    for (i, &a) in polygon.iter().enumerate() {
        let b = polygon[(i + 1) % polygon.len()];
        let (ex, ey) = (b.0 - a.0, b.1 - a.1);
        let along = (((p.0 - a.0) * ex + (p.1 - a.1) * ey) / (ex * ex + ey * ey)).clamp(0.0, 1.0);
        let (dx, dy) = (p.0 - a.0 - ex * along, p.1 - a.1 - ey * along);
        nearest = nearest.min((dx * dx + dy * dy).sqrt());
        if (a.1 > p.1) != (b.1 > p.1) && p.0 < a.0 + (p.1 - a.1) / ey * ex {
            inside = !inside;
        }
    }
    if inside {
        -nearest
    } else {
        nearest
    }
}

/// A colour with its opacity already multiplied in, as layered windows want it.
fn premultiplied(rgb: [f32; 3], alpha: f32) -> u32 {
    let alpha = alpha.clamp(0.0, 1.0);
    let part = |v: f32| (v.clamp(0.0, 255.0) * alpha).round() as u32;
    ((alpha * 255.0).round() as u32) << 24 | part(rgb[0]) << 16 | part(rgb[1]) << 8 | part(rgb[2])
}

/// Puts `under` beneath `over`, both premultiplied.
fn beneath(over: u32, under: u32) -> u32 {
    let keep = 255 - (over >> 24);
    let mut out = 0;
    for shift in [0, 8, 16, 24] {
        let sum = ((over >> shift) & 255) + ((under >> shift) & 255) * keep / 255;
        out |= sum.min(255) << shift;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_arrow_has_an_inside_and_an_outside() {
        assert!(signed_distance(&ARROW, (2.0, 8.0)) < 0.0, "in the body");
        assert!(signed_distance(&ARROW, (6.5, 16.0)) < 0.0, "in the tail");
        assert!(signed_distance(&ARROW, (10.0, 4.0)) > 0.0, "right of the tip");
        assert!(signed_distance(&ARROW, (-3.0, 5.0)) > 2.9, "left of the edge");
        assert_eq!(signed_distance(&ARROW, (0.0, 0.0)), 0.0, "the tip is on the edge");
    }

    #[test]
    fn the_button_is_told_from_the_rest_of_the_message() {
        let (body, button) = ([100, 10, 300, 34], [330, 15, 60, 24]);
        assert_eq!(zone((340, 20), body, button), ZONE_BUTTON);
        assert_eq!(zone((120, 20), body, button), ZONE_BODY);
        assert_eq!(zone((99, 20), body, button), ZONE_NONE);
        assert_eq!(zone((120, 44), body, button), ZONE_NONE, "just below it");
        assert_eq!(zone((340, 20), body, [0; 4]), ZONE_BODY, "with no button, all of it is body");
    }

    #[test]
    fn only_a_real_mouse_presses_the_message() {
        let pointing = Pointing::default();
        for (slot, value) in pointing.body.iter().zip([100, 10, 300, 34]) {
            slot.store(value, Ordering::Relaxed);
        }
        for (slot, value) in pointing.button.iter().zip([330, 15, 60, 24]) {
            slot.store(value, Ordering::Relaxed);
        }
        pointing.live.store(true, Ordering::Relaxed);
        let on_button = (340, 20);
        // The controller's click goes through to what is beneath.
        assert!(!pointing.mouse(Mouse::Down, on_button, false));
        assert!(!pointing.mouse(Mouse::Up, on_button, false));
        assert_eq!(pointing.pressed.load(Ordering::Relaxed), ZONE_NONE);
        // The click of the person at the computer is taken, and counts.
        assert!(pointing.mouse(Mouse::Down, on_button, true));
        assert!(pointing.mouse(Mouse::Up, on_button, true));
        assert_eq!(pointing.pressed.swap(ZONE_NONE, Ordering::Relaxed), ZONE_BUTTON);
        // Going down on it and coming up elsewhere presses nothing.
        assert!(pointing.mouse(Mouse::Down, on_button, true));
        assert!(pointing.mouse(Mouse::Up, (900, 500), true));
        assert_eq!(pointing.pressed.load(Ordering::Relaxed), ZONE_NONE);
        // While the message is not there, nothing is taken.
        pointing.live.store(false, Ordering::Relaxed);
        assert!(!pointing.mouse(Mouse::Down, on_button, true));
    }

    #[test]
    fn colours_are_multiplied_by_their_opacity() {
        assert_eq!(premultiplied([255.0, 128.0, 0.0], 1.0), 0xFF_FF_80_00);
        assert_eq!(premultiplied([255.0, 255.0, 255.0], 0.0), 0);
        assert_eq!(premultiplied([200.0, 100.0, 50.0], 0.5), 0x80_64_32_19);
    }

    #[test]
    fn what_is_on_top_hides_what_is_beneath() {
        let (red, blue) = (0xFF_FF_00_00, 0xFF_00_00_FF);
        assert_eq!(beneath(red, blue), red, "opaque covers");
        assert_eq!(beneath(0, blue), blue, "clear shows through");
        assert_eq!(beneath(0x80_80_00_00, blue), 0xFF_80_00_7F, "half and half");
    }
}
