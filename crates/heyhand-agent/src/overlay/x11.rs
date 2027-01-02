//! The indicator on X11: see-through windows that take no clicks, and a watch
//! on the raw input devices that tells a real mouse from the controller's.
//!
//! See-through windows need a compositor, which nearly every desktop runs;
//! without one there is no indicator and the agent's window stays in view.
//! X11 cannot keep a window out of screen captures, so the indicator leaves
//! the screen for the moment of each capture that asks for it. Nor can a click
//! be kept from the program beneath: a press on the message reaches that too.
//!
//! A Wayland session has no such windows of its own, and shows these through
//! its X server, above everything else. There they mark the one screen that
//! is shared, and the desktop says where the pointer is. That server hears
//! of the mouse only while it is over one of its windows, and cannot tell
//! whose hand moved it. So the message takes presses itself, and lets them
//! through where the controller has put the pointer.

use super::engine::{self, Backend, Surface};
use super::{Mouse, State};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use x11rb::connection::{Connection, RequestConnection};
use x11rb::protocol::randr::ConnectionExt as _;
use x11rb::protocol::shape::SK;
use x11rb::protocol::xfixes::ConnectionExt as _;
use x11rb::protocol::xinput::{self, ConnectionExt as _, XIEventMask};
use x11rb::protocol::xproto::{
    AtomEnum, ClientMessageEvent, ColormapAlloc, ConfigureWindowAux, ConnectionExt as _, CreateGCAux, CreateWindowAux,
    EventMask, Gcontext, ImageFormat, ImageOrder, Pixmap, PropMode, Rectangle, StackMode, VisualClass, Window,
    WindowClass,
};
use x11rb::protocol::Event;
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as _;

/// How often the watch on the mouse looks for news.
const WATCH: Duration = Duration::from_millis(8);
/// How long what the desktop says about itself is believed.
const FRESH: Duration = Duration::from_secs(1);
/// Every input device, and every pointer and keyboard that devices feed, as XInput names them.
const ALL_DEVICES: u16 = 0;
const ALL_MASTER_DEVICES: u16 = 1;
/// How long after the controller sent the pointer somewhere it counts as the
/// controller's there, before the desktop says that it arrived.
const AIMING: Duration = Duration::from_secs(1);
/// How far from where it was sent the pointer still counts as the controller's, in pixels.
const NEAR: i32 = 3;
/// How close to the message the pointer has to be for it to take presses, in pixels.
const AROUND: i32 = 48;
/// How long after the controller pressed a mouse button a press is taken for that one.
const THEIR_PRESS: Duration = Duration::from_millis(300);
/// How long the desktop gets to take the indicator's windows off the screen.
const GOING: Duration = Duration::from_millis(30);
/// How long a capture waits for a picture of the shared screen without the
/// indicator, and how long for each that it asks for.
const PICTURE_WAIT: Duration = Duration::from_secs(1);
const STIR_WAIT: Duration = Duration::from_millis(100);

/// How many times a capture asked for a new picture of the shared screen.
static STIRS: AtomicU32 = AtomicU32::new(0);

/// Starts the indicator on a thread of its own. Returns whether this desktop can show one.
pub(super) fn start(state: Arc<State>) -> bool {
    if Display::open().is_none() {
        return false;
    }
    std::thread::spawn(move || {
        if let Some(display) = Display::open() {
            let backend = X11 {
                display: Rc::new(display),
                top: None,
                watching: Arc::default(),
                spot: None,
                hand: None,
                stir: None,
                stirred: STIRS.load(Ordering::Relaxed),
            };
            engine::run(backend, state);
        }
    });
    true
}

/// A connection to the X server and what the indicator's windows are made with.
struct Display {
    conn: RustConnection,
    root: Window,
    /// A kind of window whose pixels have an opacity.
    visual: u32,
    colormap: u32,
    /// The server takes pixels lowest byte first.
    low_first: bool,
    /// Says which program composes the screen, if one does.
    compositor: u32,
    workarea: u32,
    kind: u32,
    notification: u32,
    /// Pixels to a point of text.
    scale: f32,
    /// The session is a Wayland one, and this its X server.
    wayland: bool,
    /// Where the screen that is marked begins among all of them.
    origin: Cell<(i32, i32)>,
    /// The windows there are.
    layers: RefCell<Vec<Placed>>,
}

/// One of the indicator's windows, as it is on the screen.
struct Placed {
    window: Window,
    /// Among all screens: x, y, width, height.
    rect: [i32; 4],
    mapped: bool,
    /// The part of it that takes the mouse, if any.
    takes: Option<[i32; 4]>,
}

impl Display {
    /// Connects, if this desktop can show see-through windows that take no clicks.
    fn open() -> Option<Self> {
        let (conn, index) = x11rb::connect(None).ok()?;
        let screen = conn.setup().roots.get(index)?;
        let root = screen.root;
        let visual = screen
            .allowed_depths
            .iter()
            .filter(|depth| depth.depth == 32)
            .flat_map(|depth| &depth.visuals)
            .find(|visual| visual.class == VisualClass::TRUE_COLOR)?
            .visual_id;
        let low_first = conn.setup().image_byte_order == ImageOrder::LSB_FIRST;
        conn.xfixes_query_version(5, 0).ok()?.reply().ok()?;
        let atom = |name: String| Some(conn.intern_atom(false, name.as_bytes()).ok()?.reply().ok()?.atom);
        let compositor = atom(format!("_NET_WM_CM_S{index}"))?;
        let workarea = atom("_NET_WORKAREA".into())?;
        let kind = atom("_NET_WM_WINDOW_TYPE".into())?;
        let notification = atom("_NET_WM_WINDOW_TYPE_NOTIFICATION".into())?;
        let colormap = conn.generate_id().ok()?;
        conn.create_colormap(ColormapAlloc::NONE, colormap, root, visual).ok()?;
        let scale = x11rb::resource_manager::new_from_default(&conn)
            .ok()
            .and_then(|settings| settings.get_string("Xft.dpi", "").and_then(|dpi| dpi.parse::<f32>().ok()))
            .map_or(1.0, |dpi| (dpi / 96.0).clamp(1.0, 4.0));
        let display = Self {
            conn,
            root,
            visual,
            colormap,
            low_first,
            compositor,
            workarea,
            kind,
            notification,
            scale,
            wayland: heyhand_host::asks_before_starting(),
            origin: Cell::default(),
            layers: RefCell::default(),
        };
        display.composed().then_some(display)
    }

    /// Whether a compositor is running: without one these windows are not see-through.
    fn composed(&self) -> bool {
        let owner = self.conn.get_selection_owner(self.compositor).ok().and_then(|cookie| cookie.reply().ok());
        owner.is_some_and(|reply| reply.owner != x11rb::NONE)
    }
}

/// One window and the picture it shows.
pub(super) struct Layer {
    display: Rc<Display>,
    window: Window,
    pixmap: Pixmap,
    gc: Gcontext,
    w: i32,
    h: i32,
    pixels: Vec<u32>,
    /// The picture as the server takes it.
    bytes: Vec<u8>,
}

impl Layer {
    fn new(display: &Rc<Display>, w: i32, h: i32) -> Option<Self> {
        if w <= 0 || h <= 0 || w > i32::from(u16::MAX) || h > i32::from(u16::MAX) || !display.composed() {
            return None;
        }
        let conn = &display.conn;
        let (window, pixmap, gc, nowhere) =
            (conn.generate_id().ok()?, conn.generate_id().ok()?, conn.generate_id().ok()?, conn.generate_id().ok()?);
        // The window manager is to leave it alone: no frame, no place in the task list.
        let mut made =
            CreateWindowAux::new().background_pixel(0).border_pixel(0).override_redirect(1).colormap(display.colormap);
        if display.wayland {
            // Where it takes the mouse at all, it hears what the mouse does.
            let heard = EventMask::BUTTON_PRESS
                | EventMask::BUTTON_RELEASE
                | EventMask::POINTER_MOTION
                | EventMask::LEAVE_WINDOW;
            made = made.event_mask(heard);
        }
        conn.create_window(
            32,
            window,
            display.root,
            0,
            0,
            w as u16,
            h as u16,
            0,
            WindowClass::INPUT_OUTPUT,
            display.visual,
            &made,
        )
        .ok()?;
        conn.create_pixmap(32, pixmap, window, w as u16, h as u16).ok()?;
        conn.create_gc(gc, pixmap, &CreateGCAux::new()).ok()?;
        // Nowhere on it takes the mouse: clicks go to what is beneath.
        conn.xfixes_create_region(nowhere, &[]).ok()?;
        conn.xfixes_set_window_shape_region(window, SK::INPUT, 0, 0, nowhere).ok()?;
        conn.xfixes_destroy_region(nowhere).ok()?;
        conn.change_property32(PropMode::REPLACE, window, display.kind, AtomEnum::ATOM, &[display.notification])
            .ok()?;
        let name = b"heyhand-agent-indicator";
        conn.change_property8(PropMode::REPLACE, window, AtomEnum::WM_NAME, AtomEnum::STRING, name).ok()?;
        let class = b"heyhand-agent-indicator\0heyhand-agent\0";
        conn.change_property8(PropMode::REPLACE, window, AtomEnum::WM_CLASS, AtomEnum::STRING, class).ok()?;
        // Asks the server and so learns whether all of the above went well.
        conn.get_geometry(window).ok()?.reply().ok()?;
        let count = (w * h) as usize;
        display.layers.borrow_mut().push(Placed { window, rect: [0, 0, w, h], mapped: false, takes: None });
        Some(Self {
            display: display.clone(),
            window,
            pixmap,
            gc,
            w,
            h,
            pixels: vec![0; count],
            bytes: vec![0; count * 4],
        })
    }

    fn placed(&self, change: impl FnOnce(&mut Placed)) {
        if let Some(placed) = self.display.layers.borrow_mut().iter_mut().find(|placed| placed.window == self.window) {
            change(placed);
        }
    }
}

impl Surface for Layer {
    fn pixels(&mut self) -> &mut [u32] {
        &mut self.pixels
    }

    fn present(&mut self, x: i32, y: i32, opacity: u8) {
        let (conn, low_first, opacity) = (&self.display.conn, self.display.low_first, u32::from(opacity));
        for (bytes, pixel) in self.bytes.as_chunks_mut::<4>().0.iter_mut().zip(&self.pixels) {
            let mut pixel = *pixel;
            if opacity < 255 {
                // Colours carry their opacity already, so all four parts fade alike.
                let (odd, even) = ((pixel >> 8) & 0x00FF_00FF, pixel & 0x00FF_00FF);
                pixel = ((odd * opacity) & 0xFF00_FF00) | (((even * opacity) >> 8) & 0x00FF_00FF);
            }
            *bytes = if low_first { pixel.to_le_bytes() } else { pixel.to_be_bytes() };
        }
        // The server takes only so much in one request.
        let row = self.w as usize * 4;
        let rows = (conn.maximum_request_bytes().saturating_sub(64) / row).clamp(1, self.h as usize);
        for (index, part) in self.bytes.chunks(rows * row).enumerate() {
            let (top, height) = ((index * rows) as i16, (part.len() / row) as u16);
            let _ =
                conn.put_image(ImageFormat::Z_PIXMAP, self.pixmap, self.gc, self.w as u16, height, 0, top, 0, 32, part);
        }
        // As the window's background the server itself redraws the picture
        // whenever the window comes back into view.
        let _ = conn.change_window_attributes(
            self.window,
            &x11rb::protocol::xproto::ChangeWindowAttributesAux::new().background_pixmap(self.pixmap),
        );
        let _ = conn.clear_area(false, self.window, 0, 0, 0, 0);
        let origin = self.display.origin.get();
        let (x, y) = (x + origin.0, y + origin.1);
        let _ = conn.configure_window(self.window, &ConfigureWindowAux::new().x(x).y(y));
        let _ = conn.flush();
        self.placed(|placed| placed.rect = [x, y, self.w, self.h]);
    }

    fn show(&mut self, visible: bool) {
        let conn = &self.display.conn;
        let _ = if visible { conn.map_window(self.window) } else { conn.unmap_window(self.window) };
        let _ = conn.flush();
        self.placed(|placed| placed.mapped = visible);
    }

    fn raise(&mut self) {
        let conn = &self.display.conn;
        let _ = conn.configure_window(self.window, &ConfigureWindowAux::new().stack_mode(StackMode::ABOVE));
        let _ = conn.flush();
    }
}

impl Drop for Layer {
    fn drop(&mut self) {
        let conn = &self.display.conn;
        self.display.layers.borrow_mut().retain(|placed| placed.window != self.window);
        let _ = conn.destroy_window(self.window);
        let _ = conn.free_gc(self.gc);
        let _ = conn.free_pixmap(self.pixmap);
        let _ = conn.flush();
    }
}

struct X11 {
    display: Rc<Display>,
    /// How much of the top of the screen a panel takes, and when that was read.
    top: Option<(i32, Instant)>,
    /// Whether the mouse is being watched; the watch ends when this is cleared.
    watching: Arc<AtomicBool>,
    /// In a Wayland session: the screen that is marked, among all of them, and when that was read.
    spot: Option<(Option<[i32; 4]>, Instant)>,
    /// In a Wayland session: who to tell what the mouse does on the message, while it can be pressed.
    hand: Option<Arc<State>>,
    /// In a Wayland session: a window of one clear pixel. Moving it changes
    /// the screen without changing how it looks, and so has the desktop send a picture of it.
    stir: Option<Layer>,
    /// How many of the pictures asked for were seen to.
    stirred: u32,
}

impl X11 {
    /// The screen that is shared, among all that the X server has. None
    /// outside a Wayland session, where all of them together are marked.
    fn spot(&mut self) -> Option<[i32; 4]> {
        if !self.display.wayland {
            return None;
        }
        if let Some((spot, _)) = self.spot.filter(|(_, read)| read.elapsed() < FRESH) {
            return spot;
        }
        let monitors = self.display.conn.randr_get_monitors(self.display.root, true).ok();
        let monitors = monitors.and_then(|cookie| cookie.reply().ok()).map_or(Vec::new(), |reply| reply.monitors);
        let monitors: Vec<([i32; 4], bool)> = monitors
            .iter()
            .map(|m| ([m.x.into(), m.y.into(), m.width.into(), m.height.into()], m.primary))
            .filter(|([_, _, w, h], _)| *w > 0 && *h > 0)
            .collect();
        let spot = shared(&monitors, heyhand_host::shared_screen().as_ref());
        self.spot = Some((spot, Instant::now()));
        spot
    }

    /// Has the desktop send a picture of the shared screen, if a capture asked for one.
    fn stir(&mut self) {
        let asked = STIRS.load(Ordering::Relaxed);
        if asked == self.stirred {
            return;
        }
        self.stirred = asked;
        if self.stir.is_none() {
            self.stir = Layer::new(&self.display, 1, 1);
            if let Some(layer) = &mut self.stir {
                layer.show(true);
            }
        }
        if let Some(layer) = &mut self.stir {
            layer.present((asked % 2) as i32, 0, 255);
        }
    }

    /// Has the message take the presses of the person at this computer, and
    /// lets through those of the controller.
    fn take_presses(&mut self) {
        let origin = self.display.origin.get();
        let spot = self.spot();
        let wanted = self.hand.as_ref().and_then(|state| {
            let pointing = &state.pointing;
            let [x, y, w, h] = [0, 1, 2, 3].map(|i| pointing.body[i].load(Ordering::Relaxed));
            let sight = heyhand_host::shared_screen();
            let within = |at: (i32, i32)| match (&sight, spot) {
                (Some(sight), Some([_, _, sw, sh])) => (along(at.0, sw, sight.size.0), along(at.1, sh, sight.size.1)),
                _ => at,
            };
            let aimed = sight.as_ref().and_then(|sight| sight.aimed).map(|(at, when)| (within(at), when.elapsed()));
            let pointer = sight.as_ref().and_then(|sight| sight.pointer).map(within);
            let live = pointing.live.load(Ordering::Relaxed) && w > 0 && h > 0;
            (live && a_hands([x, y, w, h], aimed, pointer)).then_some([x + origin.0, y + origin.1, w, h])
        });
        let conn = &self.display.conn;
        for placed in self.display.layers.borrow_mut().iter_mut() {
            let takes = wanted.filter(|_| placed.mapped).and_then(|wanted| overlap(wanted, placed.rect));
            if takes == placed.takes {
                continue;
            }
            let part: Vec<Rectangle> = takes
                .iter()
                .map(|[x, y, w, h]| Rectangle { x: *x as i16, y: *y as i16, width: *w as u16, height: *h as u16 })
                .collect();
            if let Ok(region) = conn.generate_id() {
                let _ = conn.xfixes_create_region(region, &part);
                let _ = conn.xfixes_set_window_shape_region(placed.window, SK::INPUT, 0, 0, region);
                let _ = conn.xfixes_destroy_region(region);
            }
            placed.takes = takes;
        }
        let _ = conn.flush();
    }
}

/// Which of `monitors`, each with its place among all of them and whether it
/// is the main one, is the screen the desktop shares.
///
/// The desktop says where the shared screen is and how large, in its own
/// units. The X server counts in those or in pixels, so a monitor is the one
/// if it is there in either. Failing that it is the only one shaped like the
/// picture, and then the main one.
fn shared(monitors: &[([i32; 4], bool)], sight: Option<&heyhand_host::Sight>) -> Option<[i32; 4]> {
    let close = |a: i32, b: f64| (f64::from(a) - b).abs() <= 2.0;
    let at = sight.and_then(|sight| {
        let ((px, py), (lw, lh)) = (sight.place?, sight.layout.filter(|(w, h)| *w > 0 && *h > 0)?);
        monitors.iter().find(|([x, y, w, h], _)| {
            let by = f64::from(*w) / f64::from(lw);
            close(*h, f64::from(lh) * by) && close(*x, f64::from(px) * by) && close(*y, f64::from(py) * by)
        })
    });
    let shaped = sight.and_then(|sight| {
        let (sw, sh) = (i64::from(sight.size.0), i64::from(sight.size.1));
        let mut alike =
            monitors.iter().filter(|([_, _, w, h], _)| (i64::from(*w) * sh - i64::from(*h) * sw).abs() < sw);
        alike.next().filter(|_| alike.next().is_none())
    });
    let main = monitors.iter().find(|(_, main)| *main);
    at.or(shaped).or(main).or(monitors.first()).map(|(rect, _)| *rect)
}

/// A place along the picture of a screen, as a place along the screen itself.
fn along(at: i32, screen: i32, picture: u32) -> i32 {
    if picture == 0 {
        return at;
    }
    (i64::from(at) * i64::from(screen) / i64::from(picture)) as i32
}

/// Whether a press on `area` would be one of the person at this computer.
///
/// `aimed` is where the controller last sent the pointer and how long ago,
/// `pointer` where the desktop says it is. The pointer is the controller's
/// for as long as it is where the controller sent it, wherever that is, and
/// a hand's once it has left that place. Sent to the area itself, it is the
/// controller's also for the moment before the desktop says that it arrived.
/// And the area takes presses only once the pointer has come close, so that
/// the controller's click goes through it even when it comes right after the move.
fn a_hands(area: [i32; 4], aimed: Option<((i32, i32), Duration)>, pointer: Option<(i32, i32)>) -> bool {
    let [ax, ay, w, h] = area;
    let on_it = |(x, y): (i32, i32), by: i32| x >= ax - by && x < ax + w + by && y >= ay - by && y < ay + h + by;
    let theirs = aimed.is_some_and(|((x, y), ago)| {
        let there = pointer.is_some_and(|at| (at.0 - x).abs() <= NEAR && (at.1 - y).abs() <= NEAR);
        there || (on_it((x, y), NEAR) && (ago < AIMING || pointer.is_none()))
    });
    !theirs && pointer.is_none_or(|at| on_it(at, AROUND))
}

/// The part of `rect` that `area` covers, counted from `rect`'s corner.
fn overlap(area: [i32; 4], rect: [i32; 4]) -> Option<[i32; 4]> {
    let (left, top) = (area[0].max(rect[0]), area[1].max(rect[1]));
    let (right, bottom) = ((area[0] + area[2]).min(rect[0] + rect[2]), (area[1] + area[3]).min(rect[1] + rect[3]));
    (right > left && bottom > top).then(|| [left - rect[0], top - rect[1], right - left, bottom - top])
}

impl Backend for X11 {
    type Surface = Layer;
    const LEFT_OUT_OF_CAPTURES: bool = false;

    fn turn(&mut self) {
        // Outside a Wayland session nothing is asked of these windows, and
        // what the server reports is only cleared away.
        let origin = self.display.origin.get();
        while let Ok(Some(event)) = self.display.conn.poll_for_event() {
            let Some(state) = &self.hand else { continue };
            let (what, x, y) = match event {
                Event::ButtonPress(event) if event.detail == 1 => (Mouse::Down, event.root_x, event.root_y),
                Event::ButtonRelease(event) if event.detail == 1 => (Mouse::Up, event.root_x, event.root_y),
                Event::MotionNotify(event) => (Mouse::Moved, event.root_x, event.root_y),
                Event::LeaveNotify(_) => (Mouse::Moved, i16::MIN, i16::MIN),
                _ => continue,
            };
            // The controller's press looks like any other, but the controller says when it presses.
            let pressed = heyhand_host::shared_screen().and_then(|sight| sight.pressed);
            let real = what != Mouse::Down || pressed.is_none_or(|at| at.elapsed() > THEIR_PRESS);
            state.pointing.mouse(what, (i32::from(x) - origin.0, i32::from(y) - origin.1), real);
        }
        if self.display.wayland {
            self.take_presses();
            self.stir();
        }
    }

    fn settle(&mut self) {
        let _ = self.display.conn.sync();
    }

    fn screen(&mut self) -> (i32, i32) {
        if let Some([x, y, w, h]) = self.spot() {
            self.display.origin.set((x, y));
            return (w, h);
        }
        let size = self.display.conn.get_geometry(self.display.root).ok().and_then(|cookie| cookie.reply().ok());
        size.map_or((0, 0), |size| (size.width.into(), size.height.into()))
    }

    fn scale(&mut self) -> f32 {
        self.display.scale
    }

    fn top(&mut self) -> i32 {
        if let Some((top, _)) = self.top.filter(|(_, read)| read.elapsed() < FRESH) {
            return top;
        }
        let spot = self.spot();
        let (conn, display) = (&self.display.conn, &self.display);
        let cardinals = |property: u32, most: u32| {
            let read = conn.get_property(false, display.root, property, AtomEnum::CARDINAL, 0, most).ok();
            read.and_then(|cookie| cookie.reply().ok())
                .and_then(|reply| Some(reply.value32()?.map(|value| value as i32).collect::<Vec<i32>>()))
                .unwrap_or_default()
        };
        let atom = |name: String| Some(conn.intern_atom(false, name.as_bytes()).ok()?.reply().ok()?.atom);
        let top = if let Some([x, y, w, h]) = spot {
            // One of several screens: the desktop says where windows may go on each, for each workspace.
            let desk = atom("_NET_CURRENT_DESKTOP".into()).and_then(|desk| cardinals(desk, 1).first().copied());
            let areas = atom(format!("_GTK_WORKAREAS_D{}", desk.unwrap_or(0))).map(|areas| cardinals(areas, 64));
            let areas = areas.unwrap_or_default();
            let within = |at: i32, from: i32, size: i32| at >= from && at < from + size;
            let here = areas.as_chunks::<4>().0.iter().find(|[ax, ay, ..]| within(*ax, x, w) && within(*ay, y, h));
            here.map_or(0, |[_, ay, ..]| (ay - y).min(400))
        } else {
            // The desktop says where windows may go: x, y, width and height.
            cardinals(display.workarea, 4).get(1).map_or(0, |top| (*top).clamp(0, 400))
        };
        self.top = Some((top, Instant::now()));
        top
    }

    fn pointer(&mut self) -> Option<(i32, i32)> {
        // In a Wayland session the X server knows where the pointer is only
        // while it is over one of its own windows. The desktop says it for the shared screen.
        if let (Some([_, _, w, h]), Some(sight)) = (self.spot(), heyhand_host::shared_screen()) {
            let (x, y) = sight.pointer.or(sight.aimed.map(|(at, _)| at))?;
            return Some((along(x, w, sight.size.0), along(y, h, sight.size.1)));
        }
        let origin = self.display.origin.get();
        pointer(&self.display.conn, self.display.root).map(|(x, y)| (x - origin.0, y - origin.1))
    }

    fn surface(&mut self, w: i32, h: i32, _grain: i32) -> Option<Layer> {
        Layer::new(&self.display, w, h)
    }

    fn watch(&mut self, state: &Arc<State>, on: bool) -> bool {
        if self.display.wayland {
            // The message's own window hears the mouse there: see `take_presses`.
            self.hand = on.then(|| state.clone());
            if !on {
                self.stir = None;
            }
            return true;
        }
        if on && !self.watching.swap(true, Ordering::Relaxed) {
            let (watching, state) = (self.watching.clone(), state.clone());
            std::thread::spawn(move || {
                watch(&watching, &state);
                state.observing.store(false, Ordering::Release);
                watching.store(false, Ordering::Relaxed);
            });
        }
        if !on {
            self.watching.store(false, Ordering::Relaxed);
        }
        true
    }
}

fn pointer(conn: &RustConnection, root: Window) -> Option<(i32, i32)> {
    let at = conn.query_pointer(root).ok()?.reply().ok()?;
    Some((at.root_x.into(), at.root_y.into()))
}

/// Tells `state.pointing` what the mouse does until `watching` is cleared.
///
/// The server reports raw input with the device it came from. What the
/// controller does arrives through the server's own test device; anything
/// else is a mouse, a touchpad or the like in someone's hand.
fn watch(watching: &AtomicBool, state: &State) -> Option<()> {
    let (conn, index) = x11rb::connect(None).ok()?;
    let root = conn.setup().roots.get(index)?.root;
    conn.xinput_xi_query_version(2, 2).ok()?.reply().ok()?;
    let devices = conn.xinput_xi_query_device(ALL_DEVICES).ok()?.reply().ok()?;
    let test: Vec<u16> = devices
        .infos
        .iter()
        .filter(|device| String::from_utf8_lossy(&device.name).contains("XTEST"))
        .map(|device| device.deviceid)
        .collect();
    let min = conn.setup().min_keycode;
    let keys = conn.get_keyboard_mapping(min, conn.setup().max_keycode - min + 1).ok()?.reply().ok()?;
    let wanted = XIEventMask::RAW_KEY_PRESS
        | XIEventMask::RAW_MOTION
        | XIEventMask::RAW_BUTTON_PRESS
        | XIEventMask::RAW_BUTTON_RELEASE;
    let mask = xinput::EventMask { deviceid: ALL_MASTER_DEVICES, mask: vec![wanted] };
    conn.xinput_xi_select_events(root, &[mask]).ok()?.check().ok()?;
    state.observing.store(true, Ordering::Release);
    let real = |device: u16, source: u16| !test.contains(&device) && !test.contains(&source);
    while watching.load(Ordering::Relaxed) {
        let mut moved = None;
        loop {
            let (what, real) = match conn.poll_for_event().ok()? {
                None => break,
                Some(Event::XinputRawKeyPress(event)) => {
                    if real(event.deviceid, event.sourceid) {
                        let index = event.detail.saturating_sub(u32::from(min)) as usize
                            * usize::from(keys.keysyms_per_keycode);
                        state.local_input(keys.keysyms.get(index) == Some(&(0xffbd + u32::from(state.key()))));
                    }
                    continue;
                }
                Some(Event::XinputRawMotion(event)) => {
                    if real(event.deviceid, event.sourceid) {
                        state.local_input(false);
                    }
                    moved = Some(real(event.deviceid, event.sourceid));
                    continue;
                }
                Some(Event::XinputRawButtonPress(event)) => {
                    if real(event.deviceid, event.sourceid) {
                        state.local_input(false);
                    }
                    if event.detail != 1 {
                        continue;
                    }
                    (Mouse::Down, real(event.deviceid, event.sourceid))
                }
                Some(Event::XinputRawButtonRelease(event)) if event.detail == 1 => {
                    (Mouse::Up, real(event.deviceid, event.sourceid))
                }
                Some(_) => continue,
            };
            if let Some(at) = pointer(&conn, root) {
                state.pointing.mouse(what, at, real);
            }
        }
        if let (Some(real), Some(at)) = (moved, moved.and_then(|_| pointer(&conn, root))) {
            state.pointing.mouse(Mouse::Moved, at, real);
        }
        std::thread::sleep(WATCH);
    }
    Some(())
}

/// Waits until a capture of the screen shows it without the indicator, which just left it.
pub(super) fn cleared() {
    let gone = Instant::now();
    if heyhand_host::shared_screen().is_none() {
        // Whatever draws the screen needs a moment to show it without them.
        return std::thread::sleep(super::CONCEAL_SETTLE);
    }
    // A Wayland session sends a picture of the screen when the screen
    // changes, though not each time. So once the windows have had time to
    // go, the screen is changed in a way nobody sees, again until a picture comes.
    std::thread::sleep(GOING);
    while gone.elapsed() < PICTURE_WAIT {
        let asked = Instant::now();
        STIRS.fetch_add(1, Ordering::Relaxed);
        while asked.elapsed() < STIR_WAIT {
            if heyhand_host::shared_screen().and_then(|sight| sight.pictured).is_none_or(|at| at > asked) {
                return;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
    }
}

/// Asks the window manager to put the window titled `title` in front again.
pub(super) fn bring_back(title: &str) -> Option<()> {
    let (conn, index) = x11rb::connect(None).ok()?;
    let root = conn.setup().roots.get(index)?.root;
    let atom = |name: &str| Some(conn.intern_atom(false, name.as_bytes()).ok()?.reply().ok()?.atom);
    let (list, name, text, active) =
        (atom("_NET_CLIENT_LIST")?, atom("_NET_WM_NAME")?, atom("UTF8_STRING")?, atom("_NET_ACTIVE_WINDOW")?);
    let windows = conn.get_property(false, root, list, AtomEnum::WINDOW, 0, 4096).ok()?.reply().ok()?;
    for window in windows.value32()? {
        let named = conn.get_property(false, window, name, text, 0, 256).ok().and_then(|cookie| cookie.reply().ok());
        if named.is_none_or(|named| named.value != title.as_bytes()) {
            continue;
        }
        let _ = conn.map_window(window);
        // As a pager would ask, which window managers act on without question.
        let event = ClientMessageEvent::new(32, window, active, [2, 0, 0, 0, 0]);
        let _ = conn.send_event(false, root, EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY, event);
    }
    conn.flush().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_shared_screen_is_found_among_several() {
        let (left, right) = ([866, 0, 3440, 1440], [0, 1440, 5120, 1440]);
        let monitors = [(left, true), (right, false)];
        let sight = |place, layout, size| heyhand_host::Sight { place, layout, size, ..Default::default() };
        // The desktop says where it is.
        let lower = sight(Some((0, 1440)), Some((5120, 1440)), (5120, 1440));
        assert_eq!(shared(&monitors, Some(&lower)), Some(right));
        // A scaled display: the desktop counts in its own units, the X server in pixels.
        let scaled = [([0, 0, 3840, 2160], true), ([3840, 0, 2560, 1440], false)];
        let second = sight(Some((1920, 0)), Some((1280, 720)), (2560, 1440));
        assert_eq!(shared(&scaled, Some(&second)), Some([3840, 0, 2560, 1440]));
        // It does not say: the only one shaped like the picture.
        let unplaced = sight(None, None, (5120, 1440));
        assert_eq!(shared(&monitors, Some(&unplaced)), Some(right));
        // Two of a shape, or nothing shared yet: the main one.
        let twins = [([0, 0, 1920, 1080], false), ([1920, 0, 1920, 1080], true)];
        assert_eq!(shared(&twins, Some(&sight(None, None, (1920, 1080)))), Some([1920, 0, 1920, 1080]));
        assert_eq!(shared(&monitors, None), Some(left));
        assert_eq!(shared(&[], None), None);
    }

    #[test]
    fn the_message_takes_a_hands_press_and_lets_the_controllers_through() {
        let area = [1500, 60, 460, 60];
        let (on_it, away) = ((1860, 90), (900, 700));
        let (now, long) = (Duration::ZERO, Duration::from_secs(60));
        // A hand brings the pointer to it.
        assert!(a_hands(area, None, Some(on_it)));
        assert!(a_hands(area, Some((away, long)), Some(on_it)));
        // While the pointer is far off nothing is taken, so a click that comes with a jump goes through.
        assert!(!a_hands(area, Some((away, long)), Some(away)));
        // The controller sends it there: before the desktop says that it arrived, and for as long as it stays.
        assert!(!a_hands(area, Some((on_it, now)), Some(away)));
        assert!(!a_hands(area, Some((on_it, long)), Some(on_it)));
        // A hand moves it from where the controller left it, to the button.
        assert!(a_hands(area, Some((on_it, long)), Some((1700, 80))));
        // The controller leaves it just beside the message: its next click there goes through too.
        let beside = (1860, 140);
        assert!(!a_hands(area, Some((beside, long)), Some(beside)));
        assert!(a_hands(area, Some((beside, long)), Some((1860, 100))));
        // A desktop that does not say where the pointer is.
        assert!(a_hands(area, Some((away, long)), None));
        assert!(!a_hands(area, Some((on_it, long)), None));
    }

    #[test]
    fn a_window_takes_presses_only_where_the_message_covers_it() {
        assert_eq!(overlap([100, 50, 200, 40], [80, 40, 400, 100]), Some([20, 10, 200, 40]));
        assert_eq!(overlap([100, 50, 200, 40], [250, 0, 400, 60]), Some([0, 50, 50, 10]));
        assert_eq!(overlap([100, 50, 200, 40], [300, 0, 400, 60]), None);
    }

    #[test]
    fn a_place_in_the_picture_is_a_place_on_the_screen() {
        assert_eq!(along(1720, 3440, 3440), 1720);
        assert_eq!(along(1920, 1920, 3840), 960);
        assert_eq!(along(7, 100, 0), 7);
    }
}
