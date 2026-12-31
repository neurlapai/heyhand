//! The address and setup commands contain a token. Only create clipboard
//! payloads on request, never include the token in a label or tooltip.
use eframe::egui;
use heyhand_ui::{dialog, text, Brand, Icon, Weight, FAINT, GREEN, ICE, MUTED};
use std::time::{Duration, Instant};

const COPIED_NOTE: Duration = Duration::from_secs(2);

#[derive(Clone, Copy, PartialEq)]
enum Client {
    Codex,
    Claude,
    Antigravity,
    Other,
}

impl Client {
    fn clipboard(self, url: &str) -> String {
        match self {
            Self::Codex => format!("codex mcp add heyhand --url {url}"),
            Self::Claude => format!("claude mcp add --transport http heyhand {url}"),
            Self::Antigravity => format!("agy mcp add --type http heyhand {url}"),
            Self::Other => url.to_owned(),
        }
    }
}

#[derive(Default)]
pub struct ConnectAi {
    open: bool,
    copied: Option<(Client, Instant)>,
}

impl ConnectAi {
    pub fn open(&mut self) {
        self.open = true;
    }

    pub fn show(&mut self, ctx: &egui::Context, brand: &Brand, url: &str) {
        if !self.open {
            return;
        }
        let closed = dialog(ctx, "connect-ai", 410., |ui| {
            brand.dialog_title(ui, "Connect your AI");
            ui.label(
                text(
                    "Run the command for your AI in a terminal, or paste the server URL into your AI’s MCP settings.",
                    Weight::Medium,
                    14.,
                )
                .color(MUTED),
            );
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 4.;
                for (client, name, icon) in [
                    (Client::Codex, "Codex", Icon::Codex),
                    (Client::Claude, "Claude Code", Icon::Claude),
                    (Client::Antigravity, "Antigravity", Icon::Antigravity),
                    (Client::Other, "Other MCP client", Icon::Mcp),
                ] {
                    let done = self.copied.is_some_and(|(last, at)| last == client && at.elapsed() < COPIED_NOTE);
                    let action = if client == Client::Other { "Copy URL" } else { "Copy command" };
                    let (label, trail, ink) =
                        if done { ("Copied", Icon::Check, GREEN) } else { (action, Icon::Copy, ICE) };
                    let button = egui::Button::new((
                        brand.glyph(icon, 26., egui::Color32::WHITE),
                        text(name, Weight::SemiBold, 15.),
                    ))
                    .right_text((text(label, Weight::SemiBold, 13.).color(ink), brand.glyph(trail, 16., ink)))
                    .gap(12.)
                    .frame_when_inactive(false);
                    let row = ui
                        .add_sized([ui.available_width(), 54.], button)
                        .on_hover_cursor(egui::CursorIcon::PointingHand);
                    row.widget_info(|| {
                        egui::WidgetInfo::labeled(egui::Role::Button, true, format!("{name} · {label}"))
                    });
                    if row.clicked() {
                        ctx.copy_text(client.clipboard(url));
                        self.copied = Some((client, Instant::now()));
                        ctx.request_repaint_after(COPIED_NOTE);
                    }
                }
            });
            ui.horizontal(|ui| {
                ui.add(brand.glyph(Icon::Lock, 15., FAINT));
                ui.label(
                    text("Keep copied text private. It includes your access token.", Weight::Medium, 13.).color(FAINT),
                );
            });
        });
        if closed {
            *self = Self::default();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{pos2, vec2, Event, Modifiers, OutputCommand, PointerButton, Pos2, RawInput, Rect};

    #[test]
    fn dialog_only_copies_the_chosen_item_and_resets_on_dismissal() {
        let ctx = egui::Context::default();
        let brand = Brand::install(&ctx, heyhand_ui::Product::App);
        let mut dialog = ConnectAi::default();
        dialog.open();
        let url = "http://127.0.0.1:7893/mcp/test-token";
        let mut frame = |events| {
            let input = RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(820., 520.))),
                events,
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, |ui| dialog.show(ui.ctx(), &brand, url));
            out.textures_delta.clear();
            let mut labels = std::collections::HashMap::new();
            for clipped in out.shapes {
                if let egui::Shape::Text(shape) = clipped.shape {
                    let content = shape.galley.text();
                    assert!(!content.contains("test-token"));
                    labels.insert(content.to_owned(), shape.visual_bounding_rect().center());
                }
            }
            let copies = out
                .platform_output
                .commands
                .into_iter()
                .filter_map(|cmd| match cmd {
                    OutputCommand::CopyText(s) => Some(s),
                    _ => None,
                })
                .collect::<Vec<_>>();
            (labels, copies)
        };
        for _ in 0..4 {
            assert!(frame(vec![]).1.is_empty());
        }
        let (mut labels, empty) = frame(vec![]);
        assert!(empty.is_empty());
        let mut click = |pos| {
            let event = |pressed| Event::PointerButton {
                pos,
                pressed,
                button: PointerButton::Primary,
                modifiers: Modifiers::NONE,
            };
            assert!(frame(vec![Event::PointerMoved(pos), event(true)]).1.is_empty());
            frame(vec![event(false)])
        };
        for (client, prefix) in [
            ("Codex", "codex mcp add heyhand --url "),
            ("Claude Code", "claude mcp add --transport http heyhand "),
            ("Antigravity", "agy mcp add --type http heyhand "),
            ("Other MCP client", ""),
        ] {
            let (next, copies) = click(labels[client]);
            assert_eq!(copies, [format!("{prefix}{url}")]);
            labels = next;
        }
        assert!(click(pos2(60., 60.)).1.is_empty());
        assert!(!dialog.open);
        assert!(dialog.copied.is_none());
    }
}
