//! What the person at this computer sees on the screen itself while it is
//! controlled: a glow around the edges of the screen, and a coloured pointer
//! where the controller's pointer is.
//!
//! Both are drawn in windows of their own that let clicks through and are left
//! out of screen captures, so the controller neither sees nor hits them.
//! Windows only; elsewhere this does nothing.

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::Arc;

#[derive(Default)]
struct State {
    controlled: AtomicBool,
    paused: AtomicBool,
    /// Counts the controller's mouse presses, so each one shows once.
    presses: AtomicU32,
    /// It was wanted and could not be put on the screen.
    failed: AtomicBool,
}

/// The switch for the on-screen indicator. Cloning gives another handle to the same one.
#[derive(Clone, Default)]
pub struct Overlay(Arc<State>);

impl Overlay {
    /// Starts the indicator, hidden until someone controls this computer.
    pub fn start() -> Self {
        let overlay = Self::default();
        #[cfg(windows)]
        {
            let state = overlay.0.clone();
            std::thread::spawn(move || windows::run(&state));
        }
        overlay
    }

    pub fn set_controlled(&self, controlled: bool) {
        self.0.controlled.store(controlled, Ordering::Relaxed);
    }

    pub fn set_paused(&self, paused: bool) {
        self.0.paused.store(paused, Ordering::Relaxed);
    }

    /// Whether this computer is controlled with nothing on its screen to say so.
    pub fn failed(&self) -> bool {
        self.0.failed.load(Ordering::Relaxed)
    }

    /// The controller pressed a mouse button: ripple around the pointer.
    pub fn pressed(&self) {
        self.0.presses.fetch_add(1, Ordering::Relaxed);
    }
}

/// The pointer's outline, tip first, in units of about a pixel at 100% scaling.
#[cfg_attr(not(any(windows, test)), allow(dead_code))]
const ARROW: [(f32, f32); 7] =
    [(0.0, 0.0), (0.0, 17.0), (3.9, 13.4), (6.6, 19.4), (9.2, 18.2), (6.6, 12.4), (11.8, 12.4)];

/// Distance from `p` to the edge of `polygon`, negative inside it.
#[cfg_attr(not(any(windows, test)), allow(dead_code))]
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
#[cfg_attr(not(any(windows, test)), allow(dead_code))]
fn premultiplied(rgb: [f32; 3], alpha: f32) -> u32 {
    let alpha = alpha.clamp(0.0, 1.0);
    let part = |v: f32| (v.clamp(0.0, 255.0) * alpha).round() as u32;
    ((alpha * 255.0).round() as u32) << 24 | part(rgb[0]) << 16 | part(rgb[1]) << 8 | part(rgb[2])
}

/// Puts `under` beneath `over`, both premultiplied.
#[cfg_attr(not(any(windows, test)), allow(dead_code))]
fn beneath(over: u32, under: u32) -> u32 {
    let keep = 255 - (over >> 24);
    let mut out = 0;
    for shift in [0, 8, 16, 24] {
        let sum = ((over >> shift) & 255) + ((under >> shift) & 255) * keep / 255;
        out |= sum.min(255) << shift;
    }
    out
}

#[cfg(windows)]
mod windows {
    use super::{beneath, premultiplied, signed_distance, State, ARROW};
    use std::mem::{size_of, zeroed};
    use std::ptr::{null, null_mut};
    use std::sync::atomic::Ordering;
    use std::time::{Duration, Instant};
    use windows_sys::Win32::Foundation::{HWND, POINT, SIZE};
    use windows_sys::Win32::Graphics::Gdi::{
        CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, SelectObject, AC_SRC_ALPHA, AC_SRC_OVER,
        BITMAPINFO, BITMAPINFOHEADER, BI_RGB, BLENDFUNCTION, DIB_RGB_COLORS, HBITMAP, HDC,
    };
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetCursorPos, GetSystemMetrics, PeekMessageW,
        RegisterClassW, SetWindowDisplayAffinity, SetWindowPos, ShowWindow, TranslateMessage, UpdateLayeredWindow,
        HWND_TOPMOST, MSG, PM_REMOVE, SM_CXSCREEN, SM_CYSCREEN, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SW_HIDE,
        SW_SHOWNOACTIVATE, ULW_ALPHA, WDA_EXCLUDEFROMCAPTURE, WNDCLASSW, WS_EX_LAYERED, WS_EX_NOACTIVATE,
        WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
    };

    const FRAME: Duration = Duration::from_millis(16);
    /// How often the glow is repainted.
    const GLOW_FRAME: Duration = Duration::from_millis(40);
    const IDLE: Duration = Duration::from_millis(150);
    /// How often the windows are put back above the others and the screen size is read.
    const UPKEEP: Duration = Duration::from_secs(1);
    /// The glow brightens and dims once in this long.
    const BREATH: f32 = 3.2;
    /// A bright stretch travels once around the screen in this long.
    const LAP: f32 = 6.0;
    const RIPPLE: Duration = Duration::from_millis(550);
    /// The drawn pointer closes most of its distance to the real one in this many seconds.
    const GLIDE: f32 = 0.035;
    // The brand's cyan and teal.
    const CYAN: [f32; 3] = [34.0, 211.0, 238.0];
    const TEAL: [f32; 3] = [14.0, 116.0, 144.0];
    const WHITE: [f32; 3] = [255.0, 255.0, 255.0];

    /// One window and the picture it shows.
    struct Layer {
        window: HWND,
        dc: HDC,
        bitmap: HBITMAP,
        previous: *mut core::ffi::c_void,
        pixels: *mut u32,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
    }

    impl Layer {
        unsafe fn new(class: *const u16, x: i32, y: i32, w: i32, h: i32) -> Option<Self> {
            let style = WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOPMOST | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW;
            let module = GetModuleHandleW(null());
            let window =
                CreateWindowExW(style, class, null(), WS_POPUP, x, y, w, h, null_mut(), null_mut(), module, null());
            if window.is_null() {
                return None;
            }
            // Out of every capture: the controller must see the screen as it is
            // without this, and where that cannot be had, nothing is shown.
            if SetWindowDisplayAffinity(window, WDA_EXCLUDEFROMCAPTURE) == 0 {
                DestroyWindow(window);
                return None;
            }
            let mut info: BITMAPINFO = zeroed();
            info.bmiHeader = BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                // Negative: rows run top to bottom.
                biHeight: -h,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB,
                ..zeroed()
            };
            let dc = CreateCompatibleDC(null_mut());
            let mut pixels = null_mut();
            let bitmap = CreateDIBSection(dc, &info, DIB_RGB_COLORS, &mut pixels, null_mut(), 0);
            if dc.is_null() || bitmap.is_null() || pixels.is_null() {
                DeleteDC(dc);
                DestroyWindow(window);
                return None;
            }
            let previous = SelectObject(dc, bitmap);
            Some(Self { window, dc, bitmap, previous, pixels: pixels.cast(), x, y, w, h })
        }

        fn pixels(&mut self) -> &mut [u32] {
            // The bitmap is `w` x `h` pixels of 32 bits and lives as long as `self`.
            unsafe { std::slice::from_raw_parts_mut(self.pixels, (self.w * self.h) as usize) }
        }

        /// Shows the picture, with the window's corner at (`x`, `y`).
        unsafe fn present(&mut self, x: i32, y: i32) {
            (self.x, self.y) = (x, y);
            let (at, size, from) = (POINT { x, y }, SIZE { cx: self.w, cy: self.h }, POINT { x: 0, y: 0 });
            let blend = BLENDFUNCTION {
                BlendOp: AC_SRC_OVER as u8,
                BlendFlags: 0,
                SourceConstantAlpha: 255,
                AlphaFormat: AC_SRC_ALPHA as u8,
            };
            UpdateLayeredWindow(self.window, null_mut(), &at, &size, self.dc, &from, 0, &blend, ULW_ALPHA);
        }

        unsafe fn show(&self, visible: bool) {
            ShowWindow(self.window, if visible { SW_SHOWNOACTIVATE } else { SW_HIDE });
        }

        unsafe fn raise(&self) {
            SetWindowPos(self.window, HWND_TOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
        }
    }

    impl Drop for Layer {
        fn drop(&mut self) {
            unsafe {
                SelectObject(self.dc, self.previous);
                DeleteObject(self.bitmap);
                DeleteDC(self.dc);
                DestroyWindow(self.window);
            }
        }
    }

    /// One strip of the glow along an edge of the screen.
    struct Strip {
        layer: Layer,
        /// For each pixel: how strong the glow is there, and how far around the screen it is.
        cells: Vec<(u8, u8)>,
    }

    impl Strip {
        unsafe fn new(class: *const u16, screen: (i32, i32), rect: [i32; 4], depth: i32) -> Option<Self> {
            let [x, y, w, h] = rect;
            let layer = Layer::new(class, x, y, w, h)?;
            let (sw, sh) = screen;
            let around = (2 * (sw + sh)) as f32;
            let line = (depth / 12).max(2);
            let mut cells = Vec::with_capacity((w * h) as usize);
            for py in y..y + h {
                for px in x..x + w {
                    // Clockwise from the top-left corner, along whichever edge is nearest.
                    let (gap, along) = [
                        (py, px),
                        (sw - 1 - px, sw + py),
                        (sh - 1 - py, sw + sh + (sw - 1 - px)),
                        (px, 2 * sw + sh + (sh - 1 - py)),
                    ]
                    .into_iter()
                    .min_by_key(|(gap, _)| *gap)
                    .unwrap_or((0, 0));
                    let fade = (1.0 - gap as f32 / depth as f32).clamp(0.0, 1.0);
                    // A soft glow, with a firm line where the screen ends.
                    let strength = if gap < line { 1.0 } else { 0.8 * fade.powf(1.7) };
                    cells.push(((strength * 255.0) as u8, (along as f32 / around * 256.0) as u8));
                }
            }
            Some(Self { layer, cells })
        }

        /// `colors` are the glow at full strength, by how far around the screen.
        unsafe fn paint(&mut self, colors: &[u32; 256]) {
            let Self { layer, cells } = self;
            for (pixel, (strength, around)) in layer.pixels().iter_mut().zip(cells.iter()) {
                // Whole numbers: this runs for every pixel of the glow, many times a second.
                let (color, strength) = (colors[*around as usize], u32::from(*strength));
                let (odd, even) = ((color >> 8) & 0x00FF_00FF, color & 0x00FF_00FF);
                *pixel = ((odd * strength) & 0xFF00_FF00) | (((even * strength) >> 8) & 0x00FF_00FF);
            }
            let (x, y) = (layer.x, layer.y);
            layer.present(x, y);
        }
    }

    /// Everything on the screen, made for one screen size.
    struct Scene {
        screen: (i32, i32),
        strips: Vec<Strip>,
        pointer: Layer,
        /// The pointer's picture without a ripple.
        arrow: Vec<u32>,
        /// Where the tip is in the pointer's picture, from both edges.
        tip: i32,
        scale: f32,
        /// Where the tip is drawn on the screen.
        at: (f32, f32),
        /// Whether the picture last drawn had a ripple in it.
        rippling: bool,
    }

    impl Scene {
        unsafe fn new(class: *const u16, screen: (i32, i32)) -> Option<Self> {
            let (w, h) = screen;
            let depth = (h / 32).clamp(16, 80);
            let strips = [
                [0, 0, w, depth],
                [0, h - depth, w, depth],
                [0, depth, depth, h - 2 * depth],
                [w - depth, depth, depth, h - 2 * depth],
            ]
            .into_iter()
            .map(|rect| Strip::new(class, screen, rect, depth))
            .collect::<Option<Vec<_>>>()?;

            let scale = (h as f32 / 1000.0).max(1.0) * 1.5;
            let tip = (26.0 * scale) as i32;
            let size = tip + (34.0 * scale) as i32;
            let pointer = Layer::new(class, 0, 0, size, size)?;
            let mut arrow = vec![0u32; (size * size) as usize];
            for (i, pixel) in arrow.iter_mut().enumerate() {
                let p = ((i as i32 % size - tip) as f32 / scale, (i as i32 / size - tip) as f32 / scale);
                // Distances in screen pixels, so edges are one pixel soft at any scale.
                let d = signed_distance(&ARROW, p) * scale;
                let shade = (p.1 / 19.0).clamp(0.0, 1.0);
                let fill_color = [0, 1, 2].map(|i| CYAN[i] + (TEAL[i] - CYAN[i]) * shade);
                let fill = premultiplied(fill_color, 0.5 - d);
                let rim = premultiplied(WHITE, 0.5 - (d - 1.6 * scale));
                let shadow = premultiplied([0.0; 3], 0.28 * (1.0 - (d - 1.6 * scale) / (3.0 * scale)));
                *pixel = beneath(beneath(fill, rim), shadow);
            }
            let mut point = POINT { x: w / 2, y: h / 2 };
            GetCursorPos(&mut point);
            Some(Self {
                screen,
                strips,
                pointer,
                arrow,
                tip,
                scale,
                at: (point.x as f32, point.y as f32),
                rippling: false,
            })
        }

        unsafe fn show(&self, visible: bool) {
            for layer in self.strips.iter().map(|s| &s.layer).chain([&self.pointer]) {
                layer.show(visible);
            }
        }

        unsafe fn raise(&self) {
            for layer in self.strips.iter().map(|s| &s.layer).chain([&self.pointer]) {
                layer.raise();
            }
        }

        unsafe fn paint_glow(&mut self, seconds: f32) {
            let breath = 0.5 + 0.5 * (seconds / BREATH * std::f32::consts::TAU).sin();
            let lap = seconds / LAP;
            let mut colors = [0u32; 256];
            for (i, color) in colors.iter_mut().enumerate() {
                let around = i as f32 / 256.0;
                // Two bright stretches, opposite each other, travelling clockwise.
                let behind = ((lap - around).rem_euclid(1.0) * 2.0).rem_euclid(1.0);
                // Rising quickly at its head and trailing off behind it.
                let bright = if behind < 0.06 { behind / 0.06 } else { (1.0 - (behind - 0.06) * 2.4).max(0.0).powi(2) };
                let mix = 0.5 + 0.5 * ((around + lap * 0.5) * std::f32::consts::TAU * 2.0).sin();
                let rgb = [0, 1, 2].map(|c| {
                    let base = CYAN[c] + (TEAL[c] - CYAN[c]) * mix;
                    base + (255.0 - base) * bright * 0.4
                });
                *color = premultiplied(rgb, (0.5 + 0.22 * breath + 0.4 * bright).min(1.0));
            }
            for strip in &mut self.strips {
                strip.paint(&colors);
            }
        }

        /// Moves the pointer toward the real one and draws it, with a ripple
        /// `ripple` of the way through (0 to 1) if a press is being shown.
        unsafe fn paint_pointer(&mut self, ripple: Option<f32>, first: bool, since_last: f32) {
            let before = (self.at, self.rippling);
            let mut real = POINT { x: 0, y: 0 };
            if GetCursorPos(&mut real) != 0 {
                let (tx, ty) = (real.x as f32, real.y as f32);
                let step = 1.0 - (-since_last / GLIDE).exp();
                self.at.0 += (tx - self.at.0) * step;
                self.at.1 += (ty - self.at.1) * step;
                if (tx - self.at.0).abs() < 0.6 && (ty - self.at.1).abs() < 0.6 {
                    self.at = (tx, ty);
                }
            }
            self.rippling = ripple.is_some();
            if !first && before == (self.at, false) && !self.rippling {
                // Nothing moved: what is on the screen is still right.
                return;
            }
            let (tip, scale, size) = (self.tip, self.scale, self.pointer.w);
            let Self { pointer, arrow, .. } = self;
            let pixels = pointer.pixels();
            pixels.copy_from_slice(arrow);
            if let Some(progress) = ripple {
                let radius = (5.0 + 19.0 * progress) * scale;
                let width = (2.6 - 1.2 * progress) * scale;
                let strength = (1.0 - progress).powf(1.5) * 0.9;
                for (i, pixel) in pixels.iter_mut().enumerate() {
                    let (dx, dy) = ((i as i32 % size - tip) as f32, (i as i32 / size - tip) as f32);
                    let off = ((dx * dx + dy * dy).sqrt() - radius).abs();
                    if off < width + 1.0 {
                        let ring = premultiplied(CYAN, strength * (width + 0.5 - off).clamp(0.0, 1.0));
                        *pixel = beneath(*pixel, ring);
                    }
                }
            }
            let (x, y) = (self.at.0.round() as i32 - tip, self.at.1.round() as i32 - tip);
            self.pointer.present(x, y);
        }
    }

    pub fn run(state: &State) {
        unsafe {
            let class: Vec<u16> = "heyhand-agent-indicator".encode_utf16().chain([0]).collect();
            let mut registered = false;
            let started = Instant::now();
            let mut scene: Option<Scene> = None;
            let mut visible = false;
            let mut upkeep = Instant::now();
            let mut presses = state.presses.load(Ordering::Relaxed);
            let mut ripple: Option<Instant> = None;
            let mut glow = Instant::now();
            let mut last = Instant::now();
            loop {
                let mut message: MSG = zeroed();
                while registered && PeekMessageW(&mut message, null_mut(), 0, 0, PM_REMOVE) != 0 {
                    TranslateMessage(&message);
                    DispatchMessageW(&message);
                }
                let wanted = state.controlled.load(Ordering::Relaxed) && !state.paused.load(Ordering::Relaxed);
                if !wanted {
                    if std::mem::take(&mut visible) {
                        if let Some(scene) = &scene {
                            scene.show(false);
                        }
                    }
                    presses = state.presses.load(Ordering::Relaxed);
                    std::thread::sleep(IDLE);
                    continue;
                }
                // Nothing above asks Windows about the screen: by the time someone
                // connects, the server has said that this program works in real pixels.
                if !std::mem::replace(&mut registered, true) {
                    let mut registration: WNDCLASSW = zeroed();
                    registration.lpfnWndProc = Some(DefWindowProcW);
                    registration.hInstance = GetModuleHandleW(null());
                    registration.lpszClassName = class.as_ptr();
                    RegisterClassW(&registration);
                }
                let screen = (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN));
                if scene.as_ref().is_none_or(|s| s.screen != screen) && upkeep.elapsed() >= UPKEEP {
                    // First use, or the screen changed size: make everything to fit.
                    scene = if screen.0 > 0 && screen.1 > 200 { Scene::new(class.as_ptr(), screen) } else { None };
                    state.failed.store(scene.is_none(), Ordering::Relaxed);
                    visible = false;
                    upkeep = Instant::now();
                }
                let Some(scene) = scene.as_mut() else {
                    std::thread::sleep(IDLE);
                    continue;
                };

                let now = state.presses.load(Ordering::Relaxed);
                if std::mem::replace(&mut presses, now) != now {
                    ripple = Some(Instant::now());
                }
                let progress = ripple.map(|at| at.elapsed().as_secs_f32() / RIPPLE.as_secs_f32());
                if progress.is_some_and(|p| p >= 1.0) {
                    ripple = None;
                }
                if glow.elapsed() >= GLOW_FRAME || !visible {
                    scene.paint_glow(started.elapsed().as_secs_f32());
                    glow = Instant::now();
                }
                let since_last = std::mem::replace(&mut last, Instant::now()).elapsed().as_secs_f32();
                scene.paint_pointer(progress.filter(|p| *p < 1.0), !visible, since_last);
                if !visible {
                    scene.show(true);
                    scene.raise();
                    visible = true;
                }
                if upkeep.elapsed() >= UPKEEP {
                    // The taskbar and other always-on-top windows climb over these.
                    scene.raise();
                    upkeep = Instant::now();
                }
                std::thread::sleep(FRAME);
            }
        }
    }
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
