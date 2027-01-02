//! One-click registration. Only the explicit HTTP fallback copies a secret.
use crate::integrations::{Bridge, Client};
use eframe::egui;
use heyhand_ui::{dialog, text, Brand, Icon, Weight, FAINT, GREEN, ICE, MUTED, RED};
use std::sync::mpsc::{self, Receiver};

enum Status {
    Ready,
    Installing(Client, Receiver<Result<(), String>>),
    Installed(Client),
    Failed(String),
    Copied(&'static str),
}

pub struct ConnectAi {
    open: bool,
    bridge: Option<Bridge>,
    status: Status,
}

impl ConnectAi {
    pub fn new(bridge: Option<Bridge>) -> Self {
        Self { open: false, bridge, status: Status::Ready }
    }

    pub fn open(&mut self) {
        self.open = true;
    }

    fn install(&mut self, client: Client, ctx: egui::Context) {
        let Some(bridge) = self.bridge.clone() else { return };
        let (sender, receiver) = mpsc::channel();
        self.status = Status::Installing(client, receiver);
        std::thread::spawn(move || {
            let _ = sender.send(bridge.install(client));
            ctx.request_repaint();
        });
    }

    fn poll(&mut self) {
        if let Status::Installing(client, pending) = &self.status {
            self.status = match pending.try_recv() {
                Ok(Ok(())) => Status::Installed(*client),
                Ok(Err(error)) => Status::Failed(error),
                Err(mpsc::TryRecvError::Empty) => return,
                Err(mpsc::TryRecvError::Disconnected) => {
                    Status::Failed("Setup stopped. Check your MCP settings.".into())
                }
            };
        }
    }

    pub fn show(&mut self, ctx: &egui::Context, brand: &Brand, url: &str) {
        if !self.open {
            return;
        }
        self.poll();
        let busy = matches!(self.status, Status::Installing(..));
        let closed = dialog(ctx, "connect-ai", 422., |ui| {
            brand.dialog_title(ui, "Connect your AI");
            ui.label(
                text("Add Heyhand to your AI’s MCP settings. Keep Heyhand open while you work.", Weight::Medium, 14.)
                    .color(MUTED),
            );
            ui.add_enabled_ui(!busy && self.bridge.is_some(), |ui| {
                ui.spacing_mut().item_spacing.y = 4.;
                for (client, icon) in [
                    (Client::Codex, Icon::Codex),
                    (Client::Claude, Icon::Claude),
                    (Client::Antigravity, Icon::Antigravity),
                    (Client::Cursor, Icon::External),
                ] {
                    let name = client.name();
                    let (label, trail, ink) = match self.status {
                        Status::Installing(c, _) if c == client => ("Adding…", Icon::Refresh, MUTED),
                        Status::Installed(c) if c == client && client != Client::Cursor => {
                            ("Added", Icon::Check, GREEN)
                        }
                        _ if client == Client::Cursor => ("Open Cursor", Icon::External, ICE),
                        _ => ("Add to client", Icon::Plus, ICE),
                    };
                    let button = egui::Button::new((
                        brand.glyph(icon, 24., egui::Color32::WHITE),
                        text(name, Weight::SemiBold, 15.),
                    ))
                    .right_text((text(label, Weight::SemiBold, 13.).color(ink), brand.glyph(trail, 16., ink)))
                    .gap(12.)
                    .frame_when_inactive(false);
                    let row = ui
                        .add_sized([ui.available_width(), 45.], button)
                        .on_hover_cursor(egui::CursorIcon::PointingHand);
                    row.widget_info(|| {
                        egui::WidgetInfo::labeled(egui::Role::Button, row.enabled(), format!("{name} · {label}"))
                    });
                    if row.clicked() {
                        self.install(client, ctx.clone());
                    }
                }
            });
            ui.horizontal(|ui| {
                let width = (ui.available_width() - ui.spacing().item_spacing.x) / 2.;
                ui.add_enabled_ui(!busy && self.bridge.is_some(), |ui| {
                    if ui
                        .add_sized([width, 36.], egui::Button::new((brand.glyph(Icon::Copy, 15., ICE), "Copy config")))
                        .clicked()
                    {
                        if let Some(bridge) = &self.bridge {
                            ctx.copy_text(bridge.config());
                            self.status =
                                Status::Copied("MCP configuration copied. Paste it into your client’s settings.");
                        }
                    }
                });
                ui.add_enabled_ui(!busy, |ui| {
                    if ui
                        .add_sized(
                            [width, 36.],
                            egui::Button::new((brand.glyph(Icon::Lock, 15., ICE), "Copy private URL")),
                        )
                        .clicked()
                    {
                        ctx.copy_text(url.to_owned());
                        self.status =
                            Status::Copied("Private URL copied. It contains an access token. Don’t share it.");
                    }
                });
            });
            let (message, color) = match &self.status {
                Status::Failed(error) => (error.clone(), RED),
                Status::Installed(Client::Cursor) => ("Confirm the installation in Cursor.".to_owned(), ICE),
                Status::Installed(client) => {
                    (format!("Heyhand added. Restart {} to load the tools.", client.name()), GREEN)
                }
                Status::Copied(message) => (message.to_string(), GREEN),
                _ if self.bridge.is_none() => {
                    ("Couldn’t locate Heyhand. Use the private URL for HTTP clients.".to_owned(), RED)
                }
                _ => (
                    "Other clients can use Copy config. Only the private URL contains your access token.".to_owned(),
                    FAINT,
                ),
            };
            ui.label(text(message, Weight::Medium, 13.).color(color));
        });
        if closed {
            self.open = false;
            if !busy {
                self.status = Status::Ready;
            }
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
        let mut dialog = ConnectAi::new(Bridge::current(None));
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
        let (labels, empty) = frame(vec![]);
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
        for name in ["Codex", "Claude Code", "Antigravity", "Cursor"] {
            assert!(labels.contains_key(name));
        }
        let (after, copies) = click(labels["Copy config"]);
        assert_eq!(copies.len(), 1);
        assert!(!copies[0].contains("test-token"));
        let json: serde_json::Value = serde_json::from_str(&copies[0]).unwrap();
        assert_eq!(json["mcpServers"]["heyhand"]["args"][0], "mcp");
        assert_eq!(click(after["Copy private URL"]).1, [url]);
        assert!(click(pos2(60., 60.)).1.is_empty());
        assert!(!dialog.open);
        assert!(matches!(dialog.status, Status::Ready));
    }
}
