//! The indicator on macOS: borderless windows that let clicks through and are
//! left out of screen captures, and an event tap that watches the mouse.
//!
//! AppKit works on the main thread only, so the indicator is driven from
//! there: a thread of its own asks the main queue for each frame, which keeps
//! it going while the agent's window is minimized and not drawing.

use super::engine::{Backend, Engine, Surface};
use super::{Mouse, State};
use objc2::rc::autoreleasepool;
use objc2::runtime::AnyObject;
use objc2::{class, msg_send, Encode, Encoding};
use std::cell::RefCell;
use std::ffi::c_void;
use std::ptr::{addr_of, null, null_mut};
use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicU32, Ordering};
use std::sync::Arc;
use std::time::Duration;

type Id = *mut AnyObject;

#[repr(C)]
#[derive(Clone, Copy, Default, PartialEq)]
struct Point {
    x: f64,
    y: f64,
}

#[repr(C)]
#[derive(Clone, Copy, Default, PartialEq)]
struct Size {
    width: f64,
    height: f64,
}

#[repr(C)]
#[derive(Clone, Copy, Default, PartialEq)]
struct Rect {
    origin: Point,
    size: Size,
}

unsafe impl Encode for Point {
    const ENCODING: Encoding = Encoding::Struct("CGPoint", &[f64::ENCODING, f64::ENCODING]);
}

unsafe impl Encode for Size {
    const ENCODING: Encoding = Encoding::Struct("CGSize", &[f64::ENCODING, f64::ENCODING]);
}

unsafe impl Encode for Rect {
    const ENCODING: Encoding = Encoding::Struct("CGRect", &[Point::ENCODING, Size::ENCODING]);
}

#[link(name = "AppKit", kind = "framework")]
extern "C" {}

#[link(name = "QuartzCore", kind = "framework")]
extern "C" {}

type Tapped = extern "C" fn(*mut c_void, u32, *mut c_void, *mut c_void) -> *mut c_void;

#[link(name = "CoreGraphics", kind = "framework")]
extern "C" {
    static kCGColorSpaceSRGB: *const c_void;
    fn CGColorSpaceCreateWithName(name: *const c_void) -> *mut c_void;
    fn CGDataProviderCreateWithCFData(data: *const c_void) -> *mut c_void;
    fn CGImageCreate(
        width: usize,
        height: usize,
        bits_per_component: usize,
        bits_per_pixel: usize,
        bytes_per_row: usize,
        space: *const c_void,
        bitmap_info: u32,
        provider: *const c_void,
        decode: *const f64,
        interpolate: bool,
        intent: i32,
    ) -> *mut c_void;
    fn CGShieldingWindowLevel() -> i32;
    fn CGEventCreate(source: *const c_void) -> *mut c_void;
    fn CGEventGetLocation(event: *const c_void) -> Point;
    fn CGEventGetIntegerValueField(event: *const c_void, field: u32) -> i64;
    fn CGEventTapCreate(
        tap: u32,
        place: u32,
        options: u32,
        events: u64,
        callback: Tapped,
        info: *mut c_void,
    ) -> *mut c_void;
    fn CGEventTapEnable(tap: *mut c_void, enable: bool);
}

#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    static kCFRunLoopCommonModes: *const c_void;
    fn CFRelease(object: *const c_void);
    fn CFDataCreate(allocator: *const c_void, bytes: *const u8, length: isize) -> *mut c_void;
    fn CFMachPortCreateRunLoopSource(allocator: *const c_void, port: *mut c_void, order: isize) -> *mut c_void;
    fn CFRunLoopGetCurrent() -> *mut c_void;
    fn CFRunLoopAddSource(run_loop: *mut c_void, source: *mut c_void, mode: *const c_void);
    fn CFRunLoopRun();
}

extern "C" {
    static _dispatch_main_q: c_void;
    fn dispatch_async_f(queue: *const c_void, context: *mut c_void, work: extern "C" fn(*mut c_void));
    fn dispatch_sync_f(queue: *const c_void, context: *mut c_void, work: extern "C" fn(*mut c_void));
    fn pthread_main_np() -> i32;
}

/// Pixels whose colours carry their opacity, alpha in the highest byte of a
/// 32-bit number stored lowest byte first.
const PREMULTIPLIED_ARGB: u32 = 2 | (2 << 12);
// Kinds of event, as Core Graphics numbers them.
const LEFT_DOWN: u32 = 1;
const LEFT_UP: u32 = 2;
const MOVED: u32 = 5;
const LEFT_DRAGGED: u32 = 6;
const TAP_DISABLED_BY_TIMEOUT: u32 = 0xFFFF_FFFE;
const TAP_DISABLED_BY_USER: u32 = 0xFFFF_FFFF;
/// The fields of an event that say which process posted it, if one did, and
/// what that process wrote on it.
const SOURCE_PROCESS: u32 = 41;
const SOURCE_USER_DATA: u32 = 42;

/// Starts the indicator. Returns whether this system can show one.
pub(super) fn start(state: Arc<State>) -> bool {
    std::thread::spawn(move || {
        let frame = Box::into_raw(Box::new(Frame { state, wait: Duration::ZERO }));
        loop {
            // Waits here until the main thread has done it.
            unsafe { dispatch_sync_f(addr_of!(_dispatch_main_q), frame.cast(), tick) };
            std::thread::sleep(unsafe { (*frame).wait });
        }
    });
    true
}

/// What one frame is given and gives back.
struct Frame {
    state: Arc<State>,
    wait: Duration,
}

thread_local! {
    /// Lives on the main thread, where its windows have to.
    static ENGINE: RefCell<Option<Engine<Mac>>> = const { RefCell::new(None) };
}

extern "C" fn tick(frame: *mut c_void) {
    // The thread that asked is waiting, so nothing else touches this.
    let frame = unsafe { &mut *frame.cast::<Frame>() };
    frame.wait = autoreleasepool(|_| {
        ENGINE.with(|engine| match engine.try_borrow_mut() {
            Ok(mut engine) => engine.get_or_insert_with(|| Engine::new(Mac, frame.state.clone())).tick(),
            // A frame is being drawn further up this very thread.
            Err(_) => Duration::from_millis(16),
        })
    });
}

/// AppKit must restore the windows on the main queue, even on a second launch.
pub(crate) fn bring_back() {
    extern "C" fn restore(_: *mut c_void) {
        bring_back();
    }
    unsafe {
        if pthread_main_np() == 0 {
            dispatch_async_f(addr_of!(_dispatch_main_q), std::ptr::null_mut(), restore);
            return;
        }
        let app: Id = msg_send![class!(NSApplication), sharedApplication];
        let windows: Id = msg_send![app, windows];
        let count: usize = msg_send![windows, count];
        for index in 0..count {
            let window: Id = msg_send![windows, objectAtIndex: index];
            let minimized: bool = msg_send![window, isMiniaturized];
            if minimized {
                let _: () = msg_send![window, deminiaturize: null_mut::<AnyObject>()];
                let _: () = msg_send![window, makeKeyAndOrderFront: null_mut::<AnyObject>()];
            }
        }
        let _: () = msg_send![app, activateIgnoringOtherApps: true];
    }
}

/// One window and the picture it shows.
pub(super) struct Layer {
    window: Id,
    /// What draws the window's content.
    layer: Id,
    /// The size on the screen, in pixels.
    w: i32,
    h: i32,
    /// The size of the picture.
    columns: usize,
    rows: usize,
    pixels: Vec<u32>,
    frame: Rect,
    opacity: u8,
}

impl Layer {
    unsafe fn new(w: i32, h: i32, grain: i32) -> Option<Self> {
        let (columns, rows) = ((w / grain).max(1) as usize, (h / grain).max(1) as usize);
        let window: Id = msg_send![class!(NSWindow), alloc];
        // No title bar or border; drawn into a buffer; made at once.
        let window: Id =
            msg_send![window, initWithContentRect: Rect::default(), styleMask: 0usize, backing: 2usize, defer: false];
        if window.is_null() {
            return None;
        }
        let clear: Id = msg_send![class!(NSColor), clearColor];
        let _: () = msg_send![window, setReleasedWhenClosed: false];
        let _: () = msg_send![window, setOpaque: false];
        let _: () = msg_send![window, setBackgroundColor: clear];
        let _: () = msg_send![window, setHasShadow: false];
        let _: () = msg_send![window, setIgnoresMouseEvents: true];
        // Stays when the agent is hidden, and does not animate in or out.
        let _: () = msg_send![window, setCanHide: false];
        let _: () = msg_send![window, setHidesOnDeactivate: false];
        let _: () = msg_send![window, setAnimationBehavior: 2isize];
        let _: () = msg_send![window, setLevel: CGShieldingWindowLevel() as isize];
        // On every Space, over full-screen apps, left out of window cycling and of Mission Control.
        let _: () = msg_send![window, setCollectionBehavior: (1usize | 1 << 4 | 1 << 6 | 1 << 8)];
        // Out of every capture: the controller must see the screen as it is without this.
        let _: () = msg_send![window, setSharingType: 0usize];
        let content: Id = msg_send![window, contentView];
        let _: () = msg_send![content, setWantsLayer: true];
        let layer: Id = msg_send![content, layer];
        if layer.is_null() {
            let _: () = msg_send![window, close];
            let _: () = msg_send![window, release];
            return None;
        }
        Some(Self {
            window,
            layer,
            w,
            h,
            columns,
            rows,
            pixels: vec![0; columns * rows],
            frame: Rect::default(),
            opacity: 255,
        })
    }
}

impl Surface for Layer {
    fn pixels(&mut self) -> &mut [u32] {
        &mut self.pixels
    }

    fn present(&mut self, x: i32, y: i32, opacity: u8) {
        unsafe {
            let data = CFDataCreate(null(), self.pixels.as_ptr().cast(), (self.pixels.len() * 4) as isize);
            let provider = CGDataProviderCreateWithCFData(data);
            let space = CGColorSpaceCreateWithName(kCGColorSpaceSRGB);
            let (columns, rows) = (self.columns, self.rows);
            let image =
                CGImageCreate(columns, rows, 8, 32, columns * 4, space, PREMULTIPLIED_ARGB, provider, null(), true, 0);
            if !image.is_null() {
                // At once: by default a change of picture is faded in.
                let _: () = msg_send![class!(CATransaction), begin];
                let _: () = msg_send![class!(CATransaction), setDisableActions: true];
                let _: () = msg_send![self.layer, setContents: image.cast::<AnyObject>()];
                let _: () = msg_send![class!(CATransaction), commit];
                CFRelease(image);
            }
            CFRelease(space);
            CFRelease(provider);
            CFRelease(data);

            // AppKit counts in points, upward from the bottom of the main screen.
            let (scale, height) = main_screen().map_or((1.0, 0.0), |(frame, _, scale)| (scale, frame.size.height));
            let size = Size { width: f64::from(self.w) / scale, height: f64::from(self.h) / scale };
            let origin = Point { x: f64::from(x) / scale, y: height - f64::from(y) / scale - size.height };
            let frame = Rect { origin, size };
            if frame != self.frame {
                let _: () = msg_send![self.window, setFrame: frame, display: false];
                self.frame = frame;
            }
            if opacity != self.opacity {
                let _: () = msg_send![self.window, setAlphaValue: f64::from(opacity) / 255.0];
                self.opacity = opacity;
            }
        }
    }

    fn show(&mut self, visible: bool) {
        unsafe {
            if visible {
                // In front without making the agent the active app.
                let _: () = msg_send![self.window, orderFrontRegardless];
            } else {
                let _: () = msg_send![self.window, orderOut: null_mut::<AnyObject>()];
            }
        }
    }

    fn raise(&mut self) {
        unsafe {
            let _: () = msg_send![self.window, orderFrontRegardless];
        }
    }
}

impl Drop for Layer {
    fn drop(&mut self) {
        unsafe {
            let _: () = msg_send![self.window, orderOut: null_mut::<AnyObject>()];
            let _: () = msg_send![self.window, close];
            let _: () = msg_send![self.window, release];
        }
    }
}

/// The screen with the menu bar: its frame and the part of it left to
/// windows, in points, and how many pixels a point is.
unsafe fn main_screen() -> Option<(Rect, Rect, f64)> {
    let screens: Id = msg_send![class!(NSScreen), screens];
    let count: usize = msg_send![screens, count];
    if count == 0 {
        return None;
    }
    let screen: Id = msg_send![screens, objectAtIndex: 0usize];
    let frame: Rect = msg_send![screen, frame];
    let visible: Rect = msg_send![screen, visibleFrame];
    let scale: f64 = msg_send![screen, backingScaleFactor];
    Some((frame, visible, scale.max(1.0)))
}

struct Mac;

impl Backend for Mac {
    type Surface = Layer;
    const LEFT_OUT_OF_CAPTURES: bool = true;

    fn screen(&mut self) -> (i32, i32) {
        let Some((frame, _, scale)) = (unsafe { main_screen() }) else { return (0, 0) };
        SCALE.store((scale as f32).to_bits(), Ordering::Relaxed);
        ((frame.size.width * scale).round() as i32, (frame.size.height * scale).round() as i32)
    }

    fn scale(&mut self) -> f32 {
        unsafe { main_screen() }.map_or(1.0, |(_, _, scale)| scale as f32)
    }

    fn top(&mut self) -> i32 {
        let Some((frame, visible, scale)) = (unsafe { main_screen() }) else { return 0 };
        // What the menu bar takes; the Dock is at another edge.
        let bar = frame.origin.y + frame.size.height - (visible.origin.y + visible.size.height);
        (bar.clamp(0.0, 200.0) * scale).round() as i32
    }

    fn grain(&mut self) -> i32 {
        (self.scale().round() as i32).max(1)
    }

    fn pointer(&mut self) -> Option<(i32, i32)> {
        unsafe {
            let event = CGEventCreate(null());
            if event.is_null() {
                return None;
            }
            let at = CGEventGetLocation(event);
            CFRelease(event);
            Some(in_pixels(at))
        }
    }

    fn surface(&mut self, w: i32, h: i32, grain: i32) -> Option<Layer> {
        unsafe { Layer::new(w, h, grain.max(1)) }
    }

    fn watch(&mut self, state: &Arc<State>, on: bool) -> bool {
        WATCHED.store(Arc::as_ptr(state).cast_mut(), Ordering::Relaxed);
        WANTED.store(on, Ordering::Relaxed);
        let tap = TAP.load(Ordering::Relaxed);
        if !tap.is_null() {
            unsafe { CGEventTapEnable(tap, on) };
        } else if on && !TAPPING.swap(true, Ordering::Relaxed) {
            std::thread::spawn(tap_the_mouse);
        }
        true
    }
}

/// Pixels to a point on the main screen, as the bits of an `f32`.
static SCALE: AtomicU32 = AtomicU32::new(0);
/// What the watch on the mouse reads: the indicator's state, which lives as long as the program.
static WATCHED: AtomicPtr<State> = AtomicPtr::new(null_mut());
/// The tap on the mouse, once there is one, and whether it is wanted now.
static TAP: AtomicPtr<c_void> = AtomicPtr::new(null_mut());
static WANTED: AtomicBool = AtomicBool::new(false);
/// A thread for the tap has been started.
static TAPPING: AtomicBool = AtomicBool::new(false);

/// Core Graphics says where the pointer is in points from the top-left corner.
fn in_pixels(at: Point) -> (i32, i32) {
    let scale = f64::from(f32::from_bits(SCALE.load(Ordering::Relaxed))).max(1.0);
    ((at.x * scale).round() as i32, (at.y * scale).round() as i32)
}

/// Sees every mouse event before the program under the pointer does. Events
/// that a program posted name that program, and the agent's own carry its
/// mark as well; an event from a mouse in someone's hand has neither.
extern "C" fn tapped(_proxy: *mut c_void, kind: u32, event: *mut c_void, _info: *mut c_void) -> *mut c_void {
    let what = match kind {
        LEFT_DOWN => Mouse::Down,
        LEFT_UP => Mouse::Up,
        MOVED | LEFT_DRAGGED | 3 | 7 | 22 | 25 | 27 => Mouse::Moved,
        // Only compare the stop shortcut. Discard all other key identities.
        10 => {
            let state = WATCHED.load(Ordering::Acquire);
            if !state.is_null() && !event.is_null() {
                unsafe {
                    if CGEventGetIntegerValueField(event, SOURCE_PROCESS) == 0
                        && CGEventGetIntegerValueField(event, SOURCE_USER_DATA) != heyhand_host::POSTED_MARK
                    {
                        let code = match (*state).key() {
                            6 => 97,
                            7 => 98,
                            _ => 100,
                        };
                        (*state).local_input(CGEventGetIntegerValueField(event, 9) == code);
                    }
                }
            }
            return event;
        }
        TAP_DISABLED_BY_TIMEOUT | TAP_DISABLED_BY_USER => {
            // The system turns a tap off when it was slow to answer.
            let tap = TAP.load(Ordering::Relaxed);
            if !tap.is_null() && WANTED.load(Ordering::Relaxed) {
                unsafe { CGEventTapEnable(tap, true) };
            }
            return event;
        }
        _ => return event,
    };
    let state = WATCHED.load(Ordering::Relaxed);
    if state.is_null() || event.is_null() {
        return event;
    }
    unsafe {
        let real = CGEventGetIntegerValueField(event, SOURCE_PROCESS) == 0
            && CGEventGetIntegerValueField(event, SOURCE_USER_DATA) != heyhand_host::POSTED_MARK;
        if real && what != Mouse::Up {
            (*state).local_input(false);
        }
        if (*state).pointing.mouse(what, in_pixels(CGEventGetLocation(event)), real) {
            // Kept from what is beneath.
            return null_mut();
        }
    }
    event
}

/// Watches the mouse for as long as the program runs; the tap is switched
/// off while there is nothing to press. It does nothing else, because the
/// system holds every mouse event until this thread has seen it.
fn tap_the_mouse() {
    unsafe {
        let events = 1u64 << LEFT_DOWN
            | 1 << LEFT_UP
            | 1 << MOVED
            | 1 << LEFT_DRAGGED
            | 1 << 3
            | 1 << 7
            | 1 << 10
            | 1 << 22
            | 1 << 25
            | 1 << 27;
        // For this login session, ahead of other taps, and able to keep events back.
        let tap = CGEventTapCreate(1, 0, 0, events, tapped, null_mut());
        if tap.is_null() {
            // Not allowed to: the message shows but cannot be pressed. Try again next time.
            TAPPING.store(false, Ordering::Relaxed);
            return;
        }
        let source = CFMachPortCreateRunLoopSource(null(), tap, 0);
        CFRunLoopAddSource(CFRunLoopGetCurrent(), source, kCFRunLoopCommonModes);
        TAP.store(tap, Ordering::Relaxed);
        let state = WATCHED.load(Ordering::Acquire);
        if !state.is_null() {
            (*state).observing.store(true, Ordering::Release);
        }
        CGEventTapEnable(tap, WANTED.load(Ordering::Relaxed));
        CFRunLoopRun();
    }
}
