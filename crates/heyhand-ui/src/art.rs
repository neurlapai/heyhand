//! Shared artwork. Each app uploads its animation once, then changes just the UVs.
use super::*;
use egui::{pos2, Image, Rect, TextureHandle};
use std::time::{Duration, Instant};

// Row order in icons.png. Controls from Lucide, followed by client marks
// from @lobehub/icons-static-svg 1.107.0. See both licenses in assets/brand/ui.
#[derive(Clone, Copy)]
pub enum Icon {
    Monitor,
    Plus,
    Copy,
    Check,
    Pause,
    Play,
    Link,
    Settings,
    Sidebar,
    Maximize,
    Minimize,
    History,
    Action,
    Warning,
    Update,
    Cable,
    Laptop,
    Unplug,
    Close,
    Fit,
    More,
    Keyboard,
    Camera,
    Power,
    Lock,
    Down,
    Edit,
    Trash,
    External,
    Next,
    Refresh,
    Key,
    ActualSize,
    Codex,
    Claude,
    Antigravity,
    Mcp,
}

fn cell(index: usize, columns: usize, rows: usize) -> Rect {
    let x = index % columns;
    let y = index / columns;
    let point = |col: usize, row: usize| pos2(col as f32 / columns as f32, row as f32 / rows as f32);
    Rect::from_min_max(point(x, y), point(x + 1, y + 1))
}

fn load(ctx: &egui::Context, name: &str, png: &[u8]) -> TextureHandle {
    let image = image::load_from_memory(png).expect("bundled UI artwork").to_rgba8();
    let size = [image.width() as usize, image.height() as usize];
    ctx.load_texture(name, egui::ColorImage::from_rgba_unmultiplied(size, &image), egui::TextureOptions::LINEAR)
}

pub(super) struct Art {
    icons: TextureHandle,
    glow: TextureHandle,
    gesture: TextureHandle,
    product: Product,
}

impl Art {
    pub(super) fn new(ctx: &egui::Context, product: Product) -> Self {
        let mut glow = egui::ColorImage::filled([96, 96], INK);
        for (i, pixel) in glow.pixels_mut().iter_mut().enumerate() {
            let distance = Vec2::new((i % 96) as f32, (i / 96) as f32).length() / 95.0;
            let fade = (1.0 - distance).max(0.0).powi(2);
            *pixel = INK.lerp_to_gamma(Color32::from_rgb(24, 49, 53), fade);
        }
        let frames: &[u8] = match product {
            Product::App => include_bytes!("../../../assets/brand/ui/click.png"),
            Product::Agent => include_bytes!("../../../assets/brand/ui/trail.png"),
        };
        Self {
            icons: load(ctx, "controls", include_bytes!("../../../assets/brand/ui/icons.png")),
            glow: ctx.load_texture("glow", glow, egui::TextureOptions::LINEAR),
            gesture: load(ctx, "gesture", frames),
            product,
        }
    }
}

const FRAMES: usize = 84;
const FPS: f32 = 30.0;

fn frame(age: Duration) -> Option<usize> {
    let index = (age.as_secs_f32() * FPS) as usize;
    (index < FRAMES).then_some(index)
}

/// Coalesce rapid tool calls so the click can complete before another starts.
#[derive(Clone, Copy, Default)]
pub struct Gesture(Option<Instant>);

impl Gesture {
    pub fn trigger(&mut self) {
        if self.0.is_none_or(|at| frame(at.elapsed()).is_none()) {
            self.0 = Some(Instant::now());
        }
    }
    pub fn active(self) -> bool {
        self.0.is_some_and(|at| frame(at.elapsed()).is_some())
    }
}

impl Brand {
    /// Paint to the window edge and reserve the native drag area. Returns how
    /// much of the usual top padding is already provided by the title bar.
    pub fn background(&self, ui: &mut Ui, frame: &eframe::Frame) -> i8 {
        let bounds = ui.max_rect();
        ui.painter().rect_filled(bounds, 0, INK);
        let rect = Rect::from_min_size(bounds.min, Vec2::new(510.0, 460.0));
        ui.painter().image(self.art.glow.id(), rect, Rect::from_min_max(pos2(0., 0.), pos2(1., 1.)), Color32::WHITE);

        if cfg!(target_os = "macos") && !ui.input(|i| i.viewport().fullscreen.unwrap_or(false)) {
            // AppKit lays the buttons out again on resize. Keep them at a
            // constant native inset even when the user zooms the egui content.
            let zoom = ui.ctx().zoom_factor();
            let bar = egui::Rangef::new(0.0, 40.0 / zoom);
            frame.set_traffic_lights_position(ui.ctx(), bar, 16.0 / zoom);
            egui::Panel::top("native-titlebar")
                .frame(egui::Frame::new())
                .exact_size(bar.span())
                .resizable(false)
                .show_separator_line(false)
                .show(ui, |_| {});
            12
        } else {
            0
        }
    }

    pub fn glyph(&self, icon: Icon, side: f32, color: Color32) -> Image<'static> {
        Image::new((self.art.icons.id(), Vec2::splat(side))).uv(cell(icon as usize, 6, 7)).tint(color)
    }

    pub fn tool(&self, ui: &mut Ui, icon: Icon, label: &str) -> egui::Response {
        let button = egui::Button::image(self.glyph(icon, 18.0, MUTED)).frame_when_inactive(false);
        let response = ui.add_sized([34.0, 34.0], button);
        response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, response.enabled(), label));
        response.on_hover_text(label)
    }

    pub fn action(&self, icon: Icon, label: &str) -> egui::Button<'static> {
        egui::Button::image_and_text(self.glyph(icon, 17.0, ICE), text(label, Weight::SemiBold, 14.).color(ICE))
            .corner_radius(24)
            .fill(ACCENT)
            .stroke(Stroke::NONE)
    }

    /// One gesture per burst of activity. Screen mirroring alone never starts a gesture.
    pub fn indicator(&self, ui: &mut Ui, action: Gesture, paused: bool) {
        if paused {
            ui.add(Image::new((self.shape.id(), Vec2::splat(25.))).tint(FAINT));
            return;
        }
        let index = action.0.and_then(|at| frame(at.elapsed()));
        if index.is_some() {
            ui.ctx().request_repaint_after(Duration::from_secs_f32(1.0 / FPS));
        }
        let i = index.unwrap_or(0);
        let (size, uv) = match self.art.product {
            Product::App => (Vec2::splat(37.0), cell(i, 12, 7)),
            Product::Agent => (Vec2::new(122., 53.), cell(i, 7, 12)),
        };
        ui.add(Image::new((self.art.gesture.id(), size)).uv(uv));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn native_controls_have_space_only_in_windowed_macos() {
        let ctx = egui::Context::default();
        let brand = Brand::install(&ctx, Product::App);
        let frame = eframe::Frame::_new_kittest();
        for fullscreen in [false, true, false] {
            let mut input = egui::RawInput::default();
            input.viewports.get_mut(&egui::ViewportId::ROOT).unwrap().fullscreen = Some(fullscreen);
            let mut inset = 0.;
            let mut output = ctx.run_ui(input, |ui| {
                let top = ui.available_rect_before_wrap().top();
                brand.background(ui, &frame);
                inset = ui.available_rect_before_wrap().top() - top;
            });
            output.textures_delta.clear();
            let expected = if cfg!(target_os = "macos") && !fullscreen { 40. } else { 0. };
            assert_eq!(inset, expected);
        }
    }

    #[test]
    fn gesture_returns_to_rest() {
        assert_eq!(frame(Duration::ZERO), Some(0));
        assert_eq!(frame(Duration::from_millis(2799)), Some(83));
        assert_eq!(frame(Duration::from_millis(2800)), None);
        for (cols, rows) in [(7, 12), (12, 7)] {
            assert_eq!(cell(83, cols, rows).max, pos2(1., 1.));
        }
    }
}
