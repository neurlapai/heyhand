//! The look the two Heyhand apps share, taken from the brand kit in
//! `assets/brand/kit/`: its colours, its typeface (Plus Jakarta Sans), the
//! symbol, and the few widgets both windows are built from.

use eframe::egui::{
    self, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, FontTweak, Margin, RichText, Stroke,
    TextStyle, Ui, Vec2,
};
use eframe::epaint::text::VariationCoords;
use std::sync::Arc;

/// Where the product lives on the web.
pub const SITE: &str = "heyhand.ai";

// The kit's four colours.
pub const INK: Color32 = Color32::from_rgb(0x09, 0x1E, 0x29);
pub const TEAL: Color32 = Color32::from_rgb(0x0E, 0x74, 0x90);
pub const CYAN: Color32 = Color32::from_rgb(0x22, 0xD3, 0xEE);
pub const ICE: Color32 = Color32::from_rgb(0xA5, 0xF3, 0xFC);

// Steps between ink and ice for the surfaces of a dark window.
/// Behind the mirror: darker than the window, so a remote screen stands out.
pub const WELL: Color32 = Color32::from_rgb(0x05, 0x14, 0x1C);
pub const SURFACE: Color32 = Color32::from_rgb(0x0E, 0x2A, 0x38);
pub const RAISED: Color32 = Color32::from_rgb(0x15, 0x38, 0x49);
pub const LINE: Color32 = Color32::from_rgb(0x1F, 0x45, 0x57);
pub const TEXT: Color32 = Color32::from_rgb(0xEA, 0xF6, 0xF9);
/// The grey-blue the kit sets "by Neurlap" in on dark.
pub const MUTED: Color32 = Color32::from_rgb(0xA8, 0xC2, 0xCD);
pub const FAINT: Color32 = Color32::from_rgb(0x6F, 0x8F, 0x9C);

// What a state means keeps its usual colour; cyan is the accent only.
pub const GREEN: Color32 = Color32::from_rgb(0x34, 0xD3, 0x99);
pub const AMBER: Color32 = Color32::from_rgb(0xFB, 0xBF, 0x24);
pub const RED: Color32 = Color32::from_rgb(0xF8, 0x71, 0x71);

const RADIUS: u8 = 8;
const CARD_RADIUS: u8 = 14;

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

/// The icon for the window, taskbar and Dock.
pub fn icon(product: Product) -> Option<Arc<egui::IconData>> {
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
    symbol: egui::TextureHandle,
    /// The symbol's shape in plain white, to draw a rim around it.
    shape: egui::TextureHandle,
}

impl Brand {
    /// Gives the window the brand's type and colours, and loads the symbol.
    pub fn install(ctx: &egui::Context) -> Self {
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
        Self { symbol: texture("symbol", &image), shape: texture("symbol-shape", &white) }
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
                ui.add_space(1.0);
                egui::Frame::new()
                    .fill(CYAN.gamma_multiply(0.14))
                    .corner_radius(CornerRadius::same(6))
                    .inner_margin(Margin::symmetric(8, 3))
                    .show(ui, |ui| ui.label(text(role, Weight::Bold, 12.0).color(ICE)));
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
    spacing.button_padding = Vec2::new(14.0, 8.0);
    spacing.interact_size.y = 34.0;
    spacing.scroll.bar_width = 6.0;

    let visuals = &mut style.visuals;
    visuals.dark_mode = true;
    visuals.weak_text_color = Some(MUTED);
    visuals.panel_fill = INK;
    visuals.window_fill = SURFACE;
    visuals.window_stroke = Stroke::new(1.0, LINE);
    visuals.extreme_bg_color = WELL;
    visuals.text_edit_bg_color = Some(WELL);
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
    widgets.noninteractive.bg_stroke = Stroke::new(1.0, LINE);
    widgets.noninteractive.fg_stroke = Stroke::new(1.0, TEXT);
    widgets.inactive.bg_fill = RAISED;
    widgets.inactive.weak_bg_fill = RAISED;
    widgets.inactive.bg_stroke = Stroke::new(1.0, LINE);
    let lifted = Color32::from_rgb(0x1C, 0x48, 0x5C);
    widgets.hovered.bg_fill = lifted;
    widgets.hovered.weak_bg_fill = lifted;
    widgets.hovered.bg_stroke = Stroke::new(1.0, TEAL);
    widgets.active.bg_fill = TEAL;
    widgets.active.weak_bg_fill = TEAL;
    widgets.active.bg_stroke = Stroke::new(1.0, CYAN);
    widgets.open = widgets.hovered;
}

/// A rounded panel that groups what belongs together.
pub fn card<R>(ui: &mut Ui, contents: impl FnOnce(&mut Ui) -> R) -> R {
    egui::Frame::new()
        .fill(SURFACE)
        .stroke(Stroke::new(1.0, LINE))
        .corner_radius(CornerRadius::same(CARD_RADIUS))
        .inner_margin(Margin::same(16))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            contents(ui)
        })
        .inner
}

/// The small title over a card or a field.
pub fn caption(ui: &mut Ui, title: &str) {
    ui.label(text(title, Weight::SemiBold, 12.0).color(MUTED));
}

/// The one button a card is there for.
pub fn primary(label: &str) -> egui::Button<'static> {
    egui::Button::new(text(label, Weight::Bold, 14.0).color(INK)).fill(CYAN).stroke(Stroke::NONE)
}

/// A button for something that ends or removes.
pub fn quiet(label: &str) -> egui::Button<'static> {
    egui::Button::new(text(label, Weight::SemiBold, 13.0).color(MUTED))
        .fill(Color32::TRANSPARENT)
        .stroke(Stroke::new(1.0, LINE))
}

/// A state, as a coloured dot and a few words in a pill.
pub fn chip(ui: &mut Ui, color: Color32, label: &str) {
    egui::Frame::new()
        .fill(color.gamma_multiply(0.13))
        .corner_radius(CornerRadius::same(255))
        .inner_margin(Margin::symmetric(11, 5))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 7.0;
                dot(ui, color, 4.0);
                ui.add(egui::Label::new(text(label, Weight::SemiBold, 13.0).color(color)).wrap());
            });
        });
}

/// Painted, not typed: fonts differ on which round signs they have.
pub fn dot(ui: &mut Ui, color: Color32, radius: f32) {
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(radius * 2.0 + 2.0), egui::Sense::hover());
    ui.painter().circle_filled(rect.center(), radius + 3.0, color.gamma_multiply(0.25));
    ui.painter().circle_filled(rect.center(), radius, color);
}

/// The kit's credit, for beside the logo.
pub fn by_neurlap(ui: &mut Ui) {
    ui.label(text("by Neurlap", Weight::SemiBold, 12.0).color(FAINT));
}

/// The site, for the foot of a window.
pub fn site(ui: &mut Ui) {
    ui.hyperlink_to(text(SITE, Weight::SemiBold, 12.0).color(FAINT), format!("https://{SITE}"));
}

/// The version, for the foot of a window. A click on it opens what there is to
/// say and to choose about updates.
pub fn version(ui: &mut Ui, updater: &heyhand_update::Updater) {
    use heyhand_update::Stage;
    let status = updater.status();
    let label = text(format!("v{}", heyhand_update::VERSION), Weight::SemiBold, 12.0).color(FAINT);
    ui.menu_button(label, |ui| {
        ui.set_max_width(260.0);
        let (color, words) = match &status.stage {
            Stage::Off => (MUTED, "This build does not update itself.".to_owned()),
            Stage::Idle => (MUTED, "Heyhand looks for updates by itself.".to_owned()),
            Stage::Checking => (MUTED, "Looking for updates…".to_owned()),
            Stage::Current => (MUTED, "This is the newest version.".to_owned()),
            Stage::Available | Stage::Downloading(_) => {
                (TEXT, format!("Version {} is available.", status.version.as_deref().unwrap_or_default()))
            }
            Stage::Failed(error) => (RED, error.clone()),
        };
        ui.add(egui::Label::new(RichText::new(words).size(13.0).color(color)).wrap());
        if status.stage == Stage::Off {
            return;
        }
        let busy = matches!(status.stage, Stage::Checking | Stage::Downloading(_));
        if ui.add_enabled(!busy, egui::Button::new("Look for updates now")).clicked() {
            updater.check();
        }
        let mut auto = status.auto;
        if ui.checkbox(&mut auto, "Install updates automatically").clicked() {
            updater.set_auto(auto);
        }
    });
}

/// Says that a newer version is there, and offers to install it. Shows nothing
/// when there is none. `hold` is why it cannot be installed right now, if it cannot.
pub fn update_notice(ui: &mut Ui, updater: &heyhand_update::Updater, hold: Option<&str>) {
    use heyhand_update::Stage;
    let status = updater.status();
    let Some(version) = status.version.as_deref() else { return };
    if !matches!(status.stage, Stage::Available | Stage::Downloading(_) | Stage::Failed(_)) {
        return;
    }
    card(ui, |ui| {
        ui.label(text(format!("Version {version} is available"), Weight::Bold, 15.0));
        let muted = |ui: &mut Ui, words: &str| {
            ui.add(egui::Label::new(RichText::new(words).size(13.0).color(MUTED)).wrap());
        };
        if !status.notes.is_empty() {
            muted(ui, &status.notes);
        }
        let wide = [ui.available_width(), 34.0];
        match &status.stage {
            Stage::Downloading(percent) => muted(ui, &format!("Downloading… {percent}%")),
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
    });
}

/// One line of what has happened, with its time before it.
pub fn log_line(ui: &mut Ui, stamp: &str, line: &str, failed: bool) {
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = 10.0;
        ui.label(RichText::new(stamp).monospace().size(11.5).color(FAINT));
        let color = if failed { RED } else { TEXT };
        ui.add(egui::Label::new(RichText::new(line).size(13.0).color(color)).wrap());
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

/// The height for the lines of a log that is the last card of a [`column`]:
/// what is left down to `bottom`, and no less than a few lines.
pub fn log_height(ui: &Ui, bottom: f32) -> f32 {
    // Under the lines come the card's own margin and border.
    (bottom - ui.cursor().top() - 18.0).max(LOG_MIN)
}
