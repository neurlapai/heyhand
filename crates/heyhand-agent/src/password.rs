//! The part of the agent's window for the password: an optional secret of the
//! owner's choosing that controllers can pair with in place of the code, and
//! that stays the same until it is changed here.

use eframe::egui;
use heyhand_host::Server;
use heyhand_ui::{caption, primary, text, Brand, Icon, RowStyle, Weight, FAINT, GREEN, RED};
use std::time::{Duration, Instant};

/// How long the password stays uncovered after Show.
const REVEAL: Duration = Duration::from_secs(10);

#[derive(Default)]
pub struct PasswordPanel {
    /// What is being typed as the new password, while one is being set.
    typing: Option<String>,
    /// Whether what is typed can be read.
    readable: bool,
    /// Why the last one could not be saved.
    error: Option<String>,
    /// Until when the saved password is uncovered.
    reveal: Option<Instant>,
}

impl PasswordPanel {
    /// `controlled` says that someone is connected. Whoever controls this
    /// computer sees and can press what is in this window, so the password is
    /// neither shown nor changed meanwhile.
    pub fn show(&mut self, ui: &mut egui::Ui, brand: &Brand, server: &Server, controlled: bool) {
        if controlled {
            *self = Self::default();

            ui.horizontal(|ui| {
                ui.add(brand.glyph(Icon::Lock, 16., FAINT));
                caption(ui, "Pairing password");
            });
            ui.label(
                text("Disconnect all computers to change your pairing password.", Weight::Medium, 13.).color(FAINT),
            );
            return;
        }
        caption(ui, "Pairing password");
        let saved = server.password();
        let note = |ui: &mut egui::Ui, words: &str| {
            ui.add(egui::Label::new(egui::RichText::new(words).size(12.0).color(FAINT)).wrap());
        };
        if let Some(typed) = &mut self.typing {
            let field = egui::TextEdit::singleline(typed)
                .password(!self.readable)
                .hint_text(egui::RichText::new("At least 8 characters, not only digits").color(FAINT))
                .margin(egui::Margin::symmetric(10, 8))
                .desired_width(f32::INFINITY);
            let entered = ui.add(field).lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            let mut done = false;
            ui.horizontal(|ui| {
                if ui.add_sized([84., 36.], primary("Save")).clicked() || entered {
                    match server.set_password(Some(typed.trim())) {
                        Ok(()) => done = true,
                        Err(error) => self.error = Some(sentence(&format!("{error:#}"))),
                    }
                }
                done |= ui.add(egui::Button::new("Cancel").frame_when_inactive(false)).clicked();
                ui.checkbox(&mut self.readable, "Show");
            });
            if let Some(error) = self.error.as_ref().filter(|_| !done) {
                ui.add(egui::Label::new(egui::RichText::new(error).size(12.0).color(RED)).wrap());
            }
            if done {
                (self.typing, self.error, self.readable) = (None, None, false);
            }
        } else if let Some(password) = saved {
            let shown = self.reveal.is_some_and(|until| Instant::now() < until);
            ui.horizontal(|ui| {
                if shown {
                    ui.add(egui::Label::new(text(&password, Weight::Bold, 18.0)).wrap());
                    ui.ctx().request_repaint_after(Duration::from_secs(1));
                } else {
                    heyhand_ui::dot(ui, GREEN, 4.0);
                    ui.label(text("Set", Weight::Bold, 14.0));
                }
            });
            ui.horizontal(|ui| {
                let action = |ui: &mut egui::Ui, label: &str, color| {
                    ui.add(
                        egui::Button::new(text(label, Weight::SemiBold, 14.).color(color)).frame_when_inactive(false),
                    )
                    .clicked()
                };
                if action(ui, if shown { "Hide" } else { "Show" }, heyhand_ui::ICE) {
                    self.reveal = (!shown).then(|| Instant::now() + REVEAL);
                }
                if action(ui, "Change", heyhand_ui::ICE) {
                    self.typing = Some(String::new());
                    self.reveal = None;
                }
                if action(ui, "Remove", RED) {
                    if let Err(error) = server.set_password(None) {
                        self.error = Some(format!("{error:#}"));
                    }
                    self.reveal = None;
                }
            });
            note(ui, "Use this password in place of a one-time code.");
        } else {
            if brand.menu_row(ui, Icon::Key, "Set a password", RowStyle::Navigate).clicked() {
                self.typing = Some(String::new());
            }
            note(ui, "Use a saved password instead of a one-time code.");
        }
        if let Some(error) = self.error.as_ref().filter(|_| self.typing.is_none()) {
            ui.add(egui::Label::new(egui::RichText::new(error).size(12.0).color(RED)).wrap());
        }
    }
}

/// `words` beginning with a capital and ending with a full stop.
fn sentence(words: &str) -> String {
    let mut letters = words.chars();
    match letters.next() {
        Some(first) => format!("{}{}.", first.to_uppercase(), letters.as_str().trim_end_matches('.')),
        None => String::new(),
    }
}
