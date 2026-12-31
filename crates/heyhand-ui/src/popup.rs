//! The two windows use the same action rows, floating surfaces and dialogs.
use super::*;
use egui::{Align, Button, Frame, Layout, RectAlign, Response};

fn surface(margin: i8) -> Frame {
    Frame::new().fill(SURFACE).inner_margin(margin).corner_radius(17).shadow(egui::epaint::Shadow {
        offset: [0, 7],
        blur: 26,
        spread: 1,
        color: Color32::from_black_alpha(105),
    })
}

/// The width includes padding. Use the available space above or below the
/// anchor so a long release note or error cannot push controls off screen.
pub fn popup(anchor: &Response, align: RectAlign, width: f32, body: impl FnOnce(&mut Ui)) {
    let screen = anchor.ctx.content_rect();
    let above = anchor.rect.top() - screen.top();
    let below = screen.bottom() - anchor.rect.bottom();
    let width = width.min(screen.width() - 16.);
    let height = (above.max(below) - 44.).max(96.);
    egui::Popup::from_toggle_button_response(anchor)
        .align(align)
        .gap(8.)
        .frame(surface(10))
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
        .layout(Layout::top_down(Align::Min))
        .show(|ui| {
            ui.set_width(width - 20.);
            ui.set_max_height(height);
            ui.spacing_mut().item_spacing = Vec2::new(10., 3.);
            egui::ScrollArea::vertical().auto_shrink([false, true]).show(ui, body);
        });
}

#[derive(Clone, Copy)]
pub enum RowStyle {
    Action,
    Checked(bool),
    Toggle(bool),
    Navigate,
    External,
    Danger,
}

impl Brand {
    /// Full-width target with one keyboard focus stop, including the trailing icon.
    pub fn menu_row(&self, ui: &mut Ui, icon: Icon, label: &str, style: RowStyle) -> Response {
        let (ink, lead) = match style {
            RowStyle::Danger => (RED, RED),
            RowStyle::Checked(true) => (ICE, ICE),
            _ => (TEXT, MUTED),
        };
        let button = Button::new((self.glyph(icon, 17., lead), text(label, Weight::Medium, 14.).color(ink)))
            .frame_when_inactive(false)
            .gap(10.)
            .corner_radius(10);
        let button = match style {
            RowStyle::Checked(true) => button.right_text(self.glyph(Icon::Check, 16., ICE)),
            RowStyle::Toggle(on) => {
                button.right_text(text(if on { "On" } else { "Off" }, Weight::SemiBold, 13.).color(if on {
                    ICE
                } else {
                    FAINT
                }))
            }
            RowStyle::Navigate => button.right_text(self.glyph(Icon::Next, 16., FAINT)),
            RowStyle::External => button.right_text(self.glyph(Icon::External, 16., FAINT)),
            _ => button.right_text(""),
        };
        let response = ui.add_sized([ui.available_width(), 38.], button);
        if let RowStyle::Checked(value) | RowStyle::Toggle(value) = style {
            response.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, response.enabled(), value, label));
        }
        response.on_hover_cursor(egui::CursorIcon::PointingHand)
    }

    pub fn popup_title(&self, ui: &mut Ui, title: &str) {
        ui.horizontal(|ui| {
            ui.add_space(8.);
            ui.label(text(title, Weight::Bold, 16.));
            self.close_button(ui);
        });
        ui.add_space(3.);
    }

    fn close_button(&self, ui: &mut Ui) {
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if self.tool(ui, Icon::Close, "Close").clicked() {
                ui.close();
            }
        });
    }

    pub fn website(&self, ui: &mut Ui) {
        if self.menu_row(ui, Icon::Link, SITE, RowStyle::External).clicked() {
            ui.ctx().open_url(egui::OpenUrl::new_tab(format!("https://{SITE}")));
            ui.close();
        }
    }

    pub fn dialog_title(&self, ui: &mut Ui, title: &str) {
        ui.horizontal(|ui| {
            ui.label(text(title, Weight::Bold, 20.));
            self.close_button(ui);
        });
    }
}

pub fn dialog(ctx: &egui::Context, id: &str, width: f32, body: impl FnOnce(&mut Ui)) -> bool {
    let screen = ctx.content_rect();
    egui::Modal::new(egui::Id::unique(id))
        .frame(surface(20))
        .backdrop_color(Color32::from_black_alpha(126))
        .show(ctx, |ui| {
            ui.set_width(width.min(screen.width() - 68.));
            ui.set_max_height((screen.height() - 100.).max(120.));
            ui.spacing_mut().item_spacing = Vec2::new(10., 12.);
            egui::ScrollArea::vertical().auto_shrink([false, true]).show(ui, body);
        })
        .should_close()
}

/// Consistent action order across pairing and destructive confirmations.
pub fn dialog_actions(ui: &mut Ui, label: &str, danger: bool) -> bool {
    ui.add_space(4.);
    let pressed = ui.horizontal(|ui| {
        let width = (ui.available_width() - ui.spacing().item_spacing.x) / 2.;
        if ui.add_sized([width, 40.], Button::new("Cancel").corner_radius(20)).clicked() {
            ui.close();
        }
        let button = if danger {
            Button::new(text(label, Weight::SemiBold, 14.).color(Color32::from_rgb(255, 177, 174)))
                .fill(Color32::from_rgb(73, 42, 48))
                .corner_radius(20)
        } else {
            primary(label)
        };
        ui.add_sized([width, 40.], button).clicked()
    });
    pressed.inner
}
