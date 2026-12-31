//! The indicator on X11: see-through windows that take no clicks, and a watch
//! on the raw input devices that tells a real mouse from the controller's.
//!
//! See-through windows need a compositor, which nearly every desktop runs;
//! without one there is no indicator and the agent's window stays in view.
//! X11 cannot keep a window out of screen captures, so the indicator leaves
//! the screen for the moment of each capture that asks for it. Nor can a click
//! be kept from the program beneath: a press on the message reaches that too.

use super::engine::{self, Backend, Surface};
use super::{Mouse, State};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use x11rb::connection::{Connection, RequestConnection};
use x11rb::protocol::shape::SK;
use x11rb::protocol::xfixes::ConnectionExt as _;
use x11rb::protocol::xinput::{self, ConnectionExt as _, XIEventMask};
use x11rb::protocol::xproto::{
    AtomEnum, ClientMessageEvent, ColormapAlloc, ConfigureWindowAux, ConnectionExt as _, CreateGCAux, CreateWindowAux,
    EventMask, Gcontext, ImageFormat, ImageOrder, Pixmap, PropMode, StackMode, VisualClass, Window, WindowClass,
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

/// Starts the indicator on a thread of its own. Returns whether this desktop can show one.
pub(super) fn start(state: Arc<State>) -> bool {
    if Display::open().is_none() {
        return false;
    }
    std::thread::spawn(move || {
        if let Some(display) = Display::open() {
            let backend = X11 { display: Rc::new(display), top: None, watching: Arc::default() };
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
        let display = Self { conn, root, visual, colormap, low_first, compositor, workarea, kind, notification, scale };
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
        let made =
            CreateWindowAux::new().background_pixel(0).border_pixel(0).override_redirect(1).colormap(display.colormap);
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
        let _ = conn.configure_window(self.window, &ConfigureWindowAux::new().x(x).y(y));
        let _ = conn.flush();
    }

    fn show(&mut self, visible: bool) {
        let conn = &self.display.conn;
        let _ = if visible { conn.map_window(self.window) } else { conn.unmap_window(self.window) };
        let _ = conn.flush();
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
}

impl Backend for X11 {
    type Surface = Layer;
    const LEFT_OUT_OF_CAPTURES: bool = false;

    fn turn(&mut self) {
        // Nothing is asked of these windows; what the server reports is only cleared away.
        while let Ok(Some(_)) = self.display.conn.poll_for_event() {}
    }

    fn settle(&mut self) {
        let _ = self.display.conn.sync();
    }

    fn screen(&mut self) -> (i32, i32) {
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
        let (conn, display) = (&self.display.conn, &self.display);
        // The desktop says where windows may go: x, y, width and height.
        let area = conn.get_property(false, display.root, display.workarea, AtomEnum::CARDINAL, 0, 4).ok();
        let area = area.and_then(|cookie| cookie.reply().ok());
        let top = area.and_then(|area| area.value32()?.nth(1)).map_or(0, |top| top.min(400) as i32);
        self.top = Some((top, Instant::now()));
        top
    }

    fn pointer(&mut self) -> Option<(i32, i32)> {
        pointer(&self.display.conn, self.display.root)
    }

    fn surface(&mut self, w: i32, h: i32, _grain: i32) -> Option<Layer> {
        Layer::new(&self.display, w, h)
    }

    fn watch(&mut self, state: &Arc<State>, on: bool) -> bool {
        if on && !self.watching.swap(true, Ordering::Relaxed) {
            let (watching, state) = (self.watching.clone(), state.clone());
            std::thread::spawn(move || {
                watch(&watching, &state);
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
    let wanted = XIEventMask::RAW_MOTION | XIEventMask::RAW_BUTTON_PRESS | XIEventMask::RAW_BUTTON_RELEASE;
    let mask = xinput::EventMask { deviceid: ALL_MASTER_DEVICES, mask: vec![wanted] };
    conn.xinput_xi_select_events(root, &[mask]).ok()?.check().ok()?;
    let real = |device: u16, source: u16| !test.contains(&device) && !test.contains(&source);
    while watching.load(Ordering::Relaxed) {
        let mut moved = None;
        loop {
            let (what, real) = match conn.poll_for_event().ok()? {
                None => break,
                Some(Event::XinputRawMotion(event)) => {
                    moved = Some(real(event.deviceid, event.sourceid));
                    continue;
                }
                Some(Event::XinputRawButtonPress(event)) if event.detail == 1 => {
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
