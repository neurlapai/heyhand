//! The look the two Heyhand apps share, taken from the brand kit in
//! `assets/brand/kit/`: its colours, its typeface (Plus Jakarta Sans), the
//! symbol, and the few widgets both windows are built from.

use eframe::egui::{
    self, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, FontTweak, RichText, Stroke, TextStyle,
    Ui, Vec2,
};
use eframe::epaint::text::VariationCoords;
use std::sync::Arc;
mod art;
mod popup;
pub use art::{Gesture, Icon};
pub use popup::{dialog, dialog_actions, popup, RowStyle};

/// Where the product lives on the web.
pub const SITE: &str = "heyhand.ai";

// The same charcoal canvas runs behind the sidebar, mirror and session controls.
pub const INK: Color32 = Color32::from_rgb(22, 24, 28);
pub const TEAL: Color32 = Color32::from_rgb(14, 116, 144);
pub const CYAN: Color32 = Color32::from_rgb(87, 220, 232);
pub const ICE: Color32 = Color32::from_rgb(121, 229, 237);
pub const WELL: Color32 = Color32::from_rgb(17, 19, 23);
pub const SURFACE: Color32 = Color32::from_rgb(32, 36, 41);
pub const RAISED: Color32 = Color32::from_rgb(40, 45, 51);
pub const SELECTED: Color32 = Color32::from_rgb(38, 55, 61);
pub const ACCENT: Color32 = Color32::from_rgb(36, 63, 69);
pub const TEXT: Color32 = Color32::from_rgb(244, 246, 248);
pub const MUTED: Color32 = Color32::from_rgb(181, 191, 201);
pub const FAINT: Color32 = Color32::from_rgb(151, 162, 174);
// What a state means keeps its usual colour; cyan is the accent only.
pub const GREEN: Color32 = Color32::from_rgb(0x34, 0xD3, 0x99);
pub const AMBER: Color32 = Color32::from_rgb(0xFB, 0xBF, 0x24);
pub const RED: Color32 = Color32::from_rgb(0xF8, 0x71, 0x71);

const RADIUS: u8 = 10;

/// The brand typeface, with every weight in the one file.
pub static JAKARTA: &[u8] = include_bytes!("../../../assets/fonts/PlusJakartaSans.ttf");
/// The symbol as a PNG, for what is drawn outside a window.
pub static SYMBOL: &[u8] = include_bytes!("../../../assets/brand/symbol.png");
/// Where the symbol points when it stands for a mouse pointer: the outer
/// edge of its top-left corner, as a fraction of the picture's width and height.
pub const SYMBOL_TIP: (f32, f32) = (57.0 / 256.0, 24.0 / 256.0);
// macOS draws an icon as it is given, and its own icons leave a margin around
// the tile: without one ours would stand larger in the Dock than the rest.
#[cfg(not(target_os = "macos"))]
static APP_ICON: &[u8] = include_bytes!("../../../assets/brand/app-icon.png");
#[cfg(not(target_os = "macos"))]
static AGENT_ICON: &[u8] = include_bytes!("../../../assets/brand/agent-icon.png");
#[cfg(target_os = "macos")]
static APP_ICON: &[u8] = include_bytes!("../../../assets/brand/app-icon-mac.png");
#[cfg(target_os = "macos")]
static AGENT_ICON: &[u8] = include_bytes!("../../../assets/brand/agent-icon-mac.png");

/// The weights of the typeface in use. The kit sets the logo in 800.
#[derive(Clone, Copy)]
pub enum Weight {
    Medium,
    SemiBold,
    Bold,
    ExtraBold,
}

impl Weight {
    const ALL: [Self; 4] = [Self::Medium, Self::SemiBold, Self::Bold, Self::ExtraBold];

    fn name(self) -> &'static str {
        match self {
            Self::Medium => "jakarta-500",
            Self::SemiBold => "jakarta-600",
            Self::Bold => "jakarta-700",
            Self::ExtraBold => "jakarta-800",
        }
    }

    fn value(self) -> f32 {
        match self {
            Self::Medium => 500.0,
            Self::SemiBold => 600.0,
            Self::Bold => 700.0,
            Self::ExtraBold => 800.0,
        }
    }

    pub fn family(self) -> FontFamily {
        FontFamily::Name(self.name().into())
    }
}

/// Text in one of the heavier weights.
pub fn text(text: impl Into<String>, weight: Weight, size: f32) -> RichText {
    RichText::new(text).font(FontId::new(size, weight.family()))
}

/// Which of the two apps a window belongs to.
#[derive(Clone, Copy)]
pub enum Product {
    App,
    Agent,
}

/// Keep the native window and its controls. On macOS the app paints all
/// the way to the top edge, with the title still available to the OS.
pub fn viewport(product: Product, title: &str) -> egui::ViewportBuilder {
    let mut window = egui::ViewportBuilder::default().with_title(title);
    if let Some(icon) = icon(product) {
        window = window.with_icon(icon);
    }
    #[cfg(target_os = "macos")]
    {
        window = window
            .with_fullsize_content_view(true)
            .with_titlebar_shown(false)
            .with_title_shown(false)
            .with_titlebar_buttons_shown(true);
    }
    window
}

/// The icon for the window, taskbar and Dock.
fn icon(product: Product) -> Option<Arc<egui::IconData>> {
    let png = match product {
        Product::App => APP_ICON,
        Product::Agent => AGENT_ICON,
    };
    let image = image::load_from_memory(png).ok()?.to_rgba8();
    let (width, height) = image.dimensions();
    Some(Arc::new(egui::IconData { rgba: image.into_raw(), width, height }))
}

/// What a window keeps of the brand once it is open.
pub struct Brand {
    art: art::Art,
    symbol: egui::TextureHandle,
    /// The symbol's shape in plain white, to draw a rim around it.
    shape: egui::TextureHandle,
}

impl Brand {
    /// Gives the window the brand's type and colours, and loads the symbol.
    pub fn install(ctx: &egui::Context, product: Product) -> Self {
        ctx.set_fonts(fonts());
        // One look whatever the system prefers: the kit's dark one.
        ctx.set_theme(egui::Theme::Dark);
        // The title bar too, where the system draws it.
        ctx.send_viewport_cmd(egui::ViewportCommand::SetTheme(egui::SystemTheme::Dark));
        ctx.all_styles_mut(style);
        let image = image::load_from_memory(SYMBOL).expect("the symbol is a PNG made at build time").to_rgba8();
        let size = [image.width() as usize, image.height() as usize];
        let mut white = image.clone();
        for pixel in white.pixels_mut() {
            pixel.0 = [255, 255, 255, pixel.0[3]];
        }
        let texture = |name: &str, image: &image::RgbaImage| {
            ctx.load_texture(name, egui::ColorImage::from_rgba_unmultiplied(size, image), egui::TextureOptions::LINEAR)
        };
        Self {
            art: art::Art::new(ctx, product),
            symbol: texture("symbol", &image),
            shape: texture("symbol-shape", &white),
        }
    }

    /// The symbol as a mouse pointer, `side` points wide and high, pointing at
    /// `tip`. A white rim and a shadow keep it in view on a screen of any colour.
    pub fn pointer(&self, painter: &egui::Painter, tip: egui::Pos2, side: f32) {
        let corner = tip - Vec2::new(SYMBOL_TIP.0, SYMBOL_TIP.1) * side;
        let rect = egui::Rect::from_min_size(corner, Vec2::splat(side));
        let uv = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0));
        let rim = (side / 16.0).max(1.5);
        painter.image(
            self.shape.id(),
            rect.translate(Vec2::new(0.0, rim * 1.2)).expand(rim),
            uv,
            Color32::from_black_alpha(70),
        );
        // The shape again a little way off in every direction makes the rim.
        for step in 0..12 {
            let angle = step as f32 / 12.0 * std::f32::consts::TAU;
            painter.image(self.shape.id(), rect.translate(Vec2::angled(angle) * rim), uv, Color32::WHITE);
        }
        painter.image(self.symbol.id(), rect, uv, Color32::WHITE);
    }

    /// The symbol, `side` points wide and high.
    pub fn symbol(&self, ui: &mut Ui, side: f32, tint: Color32) {
        ui.add(egui::Image::new((self.symbol.id(), Vec2::splat(side))).tint(tint));
    }

    /// The logo: the symbol and the name, with what follows the name in the
    /// same line (the agent says which of the two apps it is).
    pub fn logo(&self, ui: &mut Ui, role: Option<&str>) {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 9.0;
            self.symbol(ui, 30.0, Color32::WHITE);
            ui.label(text("Heyhand", Weight::ExtraBold, 22.0).color(Color32::WHITE));
            if let Some(role) = role {
                ui.label(text(role, Weight::Medium, 18.).color(MUTED));
            }
        });
    }
}

fn fonts() -> FontDefinitions {
    // The built-in fonts stay behind Jakarta, for the signs it lacks, and
    // remain the monospace.
    let mut fonts = FontDefinitions::default();
    let fallbacks = fonts.families.get(&FontFamily::Proportional).cloned().unwrap_or_default();
    for weight in Weight::ALL {
        let tweak = FontTweak { coords: VariationCoords::new([(b"wght", weight.value())]), ..Default::default() };
        fonts.font_data.insert(weight.name().into(), Arc::new(FontData::from_static(JAKARTA).tweak(tweak)));
        let mut family = vec![weight.name().to_owned()];
        family.extend(fallbacks.iter().cloned());
        fonts.families.insert(weight.family(), family);
    }
    fonts.families.insert(FontFamily::Proportional, fonts.families[&Weight::Medium.family()].clone());
    fonts
}

fn style(style: &mut egui::Style) {
    style.text_styles = [
        (TextStyle::Small, FontId::new(12.0, FontFamily::Proportional)),
        (TextStyle::Body, FontId::new(14.0, FontFamily::Proportional)),
        (TextStyle::Button, FontId::new(14.0, Weight::SemiBold.family())),
        (TextStyle::Heading, FontId::new(19.0, Weight::Bold.family())),
        (TextStyle::Monospace, FontId::new(13.0, FontFamily::Monospace)),
    ]
    .into();
    let spacing = &mut style.spacing;
    spacing.item_spacing = Vec2::new(8.0, 8.0);
    spacing.button_padding = Vec2::new(8.0, 7.0);
    spacing.interact_size.y = 34.0;
    spacing.scroll.bar_width = 6.0;

    let visuals = &mut style.visuals;
    visuals.dark_mode = true;
    visuals.weak_text_color = Some(MUTED);
    visuals.panel_fill = INK;
    visuals.window_fill = SURFACE;
    visuals.window_stroke = Stroke::NONE;
    visuals.extreme_bg_color = WELL;
    visuals.text_edit_bg_color = Some(RAISED);
    visuals.faint_bg_color = SURFACE;
    visuals.hyperlink_color = CYAN;
    visuals.warn_fg_color = AMBER;
    visuals.error_fg_color = RED;
    visuals.selection.bg_fill = TEAL;
    visuals.selection.stroke = Stroke::new(1.0, ICE);
    let radius = CornerRadius::same(RADIUS);
    let widgets = &mut visuals.widgets;
    for widget in [
        &mut widgets.noninteractive,
        &mut widgets.inactive,
        &mut widgets.hovered,
        &mut widgets.active,
        &mut widgets.open,
    ] {
        widget.corner_radius = radius;
        widget.fg_stroke = Stroke::new(1.0, TEXT);
        widget.expansion = 0.0;
    }
    widgets.noninteractive.bg_fill = SURFACE;
    widgets.noninteractive.weak_bg_fill = SURFACE;
    widgets.noninteractive.bg_stroke = Stroke::NONE;
    widgets.noninteractive.fg_stroke = Stroke::new(1.0, TEXT);
    widgets.inactive.bg_fill = RAISED;
    widgets.inactive.weak_bg_fill = RAISED;
    widgets.inactive.bg_stroke = Stroke::NONE;
    let lifted = Color32::from_rgb(52, 60, 67);
    widgets.hovered.bg_fill = lifted;
    widgets.hovered.weak_bg_fill = lifted;
    widgets.hovered.bg_stroke = Stroke::NONE;
    widgets.active.bg_fill = TEAL;
    widgets.active.weak_bg_fill = TEAL;
    widgets.active.bg_stroke = Stroke::new(1.0, CYAN);
    widgets.open = widgets.hovered;
}

/// A field or section label.
pub fn caption(ui: &mut Ui, title: &str) {
    ui.label(text(title, Weight::SemiBold, 14.0).color(MUTED));
}

/// The primary action.
pub fn primary(label: &str) -> egui::Button<'static> {
    egui::Button::new(text(label, Weight::Bold, 14.0).color(INK)).fill(CYAN).corner_radius(24).stroke(Stroke::NONE)
}

/// Painted, not typed: fonts differ on which round signs they have.
pub fn dot(ui: &mut Ui, color: Color32, radius: f32) {
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(radius * 2.0 + 2.0), egui::Sense::hover());
    if radius > 3.0 {
        ui.painter().circle_filled(rect.center(), radius * 1.9, color.gamma_multiply(0.18));
    }
    ui.painter().circle_filled(rect.center(), radius, color);
}

/// The site, for the foot of a window.
pub fn site(ui: &mut Ui) {
    ui.hyperlink_to(text(SITE, Weight::SemiBold, 12.0).color(FAINT), format!("https://{SITE}"));
}

/// The version becomes a visible call to action when a release is ready.
fn version_label(status: &heyhand_update::Status) -> (String, Color32) {
    use heyhand_update::Stage;
    match (&status.stage, &status.version) {
        (Stage::Downloading(p), _) => (format!("Downloading {p}%"), ICE),
        (Stage::Available, Some(v)) => (format!("Update to {v}"), ICE),
        (Stage::Failed(_), _) => ("Update failed".into(), RED),
        (Stage::Checking, _) => ("Checking…".into(), MUTED),
        _ => (format!("v{}", heyhand_update::VERSION), FAINT),
    }
}

pub fn version(ui: &mut Ui, brand: &Brand, updater: &heyhand_update::Updater, hold: Option<&str>) {
    use heyhand_update::Stage;
    let status = updater.status();
    let (label, color) = version_label(&status);
    let label = text(label, Weight::SemiBold, 12.).color(color);
    let button = if color == ICE || color == RED {
        egui::Button::image_and_text(brand.glyph(Icon::Update, 16., color), label)
            .fill(ACCENT)
            .corner_radius(22)
            .truncate()
    } else {
        egui::Button::new(label).frame_when_inactive(false)
    };
    let response = ui.add(button);
    popup(&response, egui::RectAlign::TOP_END, 292., |ui| {
        brand.popup_title(ui, "Software update");
        egui::Frame::new().inner_margin(egui::Margin::symmetric(9, 5)).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 9.;
            ui.label(text(format!("Installed version {}", heyhand_update::VERSION), Weight::Medium, 13.).color(FAINT));
            if status.version.is_some()
                && matches!(status.stage, Stage::Available | Stage::Downloading(_) | Stage::Failed(_))
            {
                update_notice(ui, updater, &status, hold);
            } else {
                let message = match &status.stage {
                    Stage::Off => "Automatic updates are disabled in this build.",
                    Stage::Idle => "Heyhand checks for updates automatically.",
                    Stage::Checking => "Checking for updates…",
                    Stage::Current => "You’re up to date.",
                    Stage::Failed(error) => error,
                    _ => "",
                };
                let ink = if matches!(status.stage, Stage::Failed(_)) { RED } else { MUTED };
                ui.add(egui::Label::new(text(message, Weight::Medium, 13.).color(ink)).wrap());
            }
        });
        if status.stage != Stage::Off {
            ui.add_space(4.);
            let busy = matches!(status.stage, Stage::Checking | Stage::Downloading(_));
            ui.add_enabled_ui(!busy, |ui| {
                if brand.menu_row(ui, Icon::Refresh, "Check for updates", RowStyle::Action).clicked() {
                    updater.check();
                }
            });
            if brand.menu_row(ui, Icon::Update, "Install automatically", RowStyle::Toggle(status.auto)).clicked() {
                updater.set_auto(!status.auto);
            }
        }
    });
}

fn update_notice(ui: &mut Ui, updater: &heyhand_update::Updater, status: &heyhand_update::Status, hold: Option<&str>) {
    use heyhand_update::Stage;
    let Some(version) = status.version.as_deref() else { return };
    ui.label(text(format!("Version {version} is available"), Weight::Bold, 15.0));
    let muted = |ui: &mut Ui, words: &str| {
        ui.add(egui::Label::new(RichText::new(words).size(13.0).color(MUTED)).wrap());
    };
    if !status.notes.is_empty() {
        egui::ScrollArea::vertical().max_height(118.).show(ui, |ui| muted(ui, &status.notes));
    }
    let wide = [ui.available_width(), 40.0];
    match &status.stage {
        Stage::Downloading(percent) => {
            ui.add(egui::ProgressBar::new(f32::from(*percent) / 100.).show_percentage().fill(CYAN));
        }
        stage => {
            if let Stage::Failed(error) = stage {
                ui.add(egui::Label::new(RichText::new(error).size(13.0).color(RED)).wrap());
            }
            let again = matches!(stage, Stage::Failed(_));
            let button = primary(if again { "Try again" } else { "Install and restart" });
            let pressed = ui.add_enabled(hold.is_none(), |ui: &mut Ui| ui.add_sized(wide, button));
            if pressed.on_disabled_hover_text(hold.unwrap_or_default()).clicked() {
                updater.install();
            }
            match hold {
                Some(why) if status.auto => muted(ui, &format!("{why} It installs by itself after that.")),
                Some(why) => muted(ui, why),
                None => {}
            }
        }
    }
}

pub fn log_line(ui: &mut Ui, brand: &Brand, stamp: &str, line: &str, failed: bool) {
    let icon = if failed {
        Icon::Warning
    } else if line == "Agent started" {
        Icon::Power
    } else if line == "Control paused" {
        Icon::Pause
    } else if line == "Control resumed" {
        Icon::Play
    } else if line.contains("disconnected") {
        Icon::Unplug
    } else if line.contains("connected") || line.contains("paired") {
        Icon::Link
    } else if line.contains("screenshot") {
        Icon::Camera
    } else if line.contains("key") || line.contains("type ") {
        Icon::Keyboard
    } else {
        Icon::Action
    };
    ui.horizontal_top(|ui| {
        ui.add(brand.glyph(icon, 16., if failed { RED } else { CYAN }));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
            ui.label(RichText::new(stamp).monospace().size(11.5).color(FAINT));
            ui.with_layout(egui::Layout::left_to_right(egui::Align::Min), |ui| {
                let color = if failed { RED } else { TEXT };
                ui.add(egui::Label::new(RichText::new(line).size(13.).color(color)).wrap());
            });
        });
    });
}

/// The least height a log keeps when its window is small.
const LOG_MIN: f32 = 120.0;

/// A column that scrolls when its window is too short for it. `bottom` is
/// where the column's space ends, for [`log_height`].
pub fn column(ui: &mut Ui, contents: impl FnOnce(&mut Ui, f32)) {
    let bottom = ui.max_rect().bottom();
    egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| contents(ui, bottom));
}

/// The height for the lines of a log that is the last section of a [`column`]:
/// what is left down to `bottom`, and no less than a few lines.
pub fn log_height(ui: &Ui, bottom: f32) -> f32 {
    (bottom - ui.cursor().top() - 4.0).max(LOG_MIN)
}

#[cfg(test)]
mod tests {
    use super::*;
    use heyhand_update::{Stage, Status};

    #[test]
    fn footer_tracks_release_availability_and_progress() {
        let mut status = Status { stage: Stage::Off, version: None, notes: String::new(), auto: false };
        assert_eq!(version_label(&status).0, format!("v{}", heyhand_update::VERSION));
        status.version = Some("1.4.0".into());
        status.stage = Stage::Available;
        assert_eq!(version_label(&status).0, "Update to 1.4.0");
        status.stage = Stage::Downloading(42);
        assert_eq!(version_label(&status).0, "Downloading 42%");
        status.stage = Stage::Failed("Offline".into());
        assert_eq!(version_label(&status).0, "Update failed");
    }
}
