//! User-only input. The MCP caller never gets the preview, field values,
//! window title or remote errors. All clicks are chosen by the person.
use crate::session::lock;
use eframe::egui;
use heyhand_core::{client::Connection, pairing::Pairing, Button, ImageFormat, Request};
use heyhand_ui::{dialog, primary, text, Brand, Icon, Weight, ACCENT, ICE, MUTED, RAISED};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};
use zeroize::{Zeroize, Zeroizing};

enum Input {
    Click([i32; 2]),
    Insert(Zeroizing<String>),
    Finish,
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    Prompt,
    Starting,
    Active,
    Resuming,
    Done,
    Cancelled,
    Failed,
}
struct State {
    phase: Phase,
    input: Option<Input>,
    busy: bool,
    frame: Option<egui::ColorImage>,
    size: [u32; 2],
    focused: bool,
}
pub struct SignIn {
    pairing: Pairing,
    state: Mutex<State>,
    changed: Condvar,
}
impl SignIn {
    pub fn new(pairing: Pairing) -> Self {
        Self {
            pairing,
            state: Mutex::new(State {
                phase: Phase::Prompt,
                input: None,
                busy: false,
                frame: None,
                size: [0; 2],
                focused: false,
            }),
            changed: Condvar::new(),
        }
    }
    pub fn pending(&self) -> bool {
        matches!(lock(&self.state).phase, Phase::Prompt | Phase::Starting | Phase::Active | Phase::Resuming)
    }
    fn finish(&self, phase: Phase) {
        let mut s = lock(&self.state);
        if matches!(s.phase, Phase::Done | Phase::Failed | Phase::Cancelled) {
            return;
        }
        s.phase = phase;
        s.input = None;
        s.frame = None;
        self.changed.notify_all();
    }
    pub fn cancel(&self) {
        self.finish(Phase::Cancelled)
    }
    pub fn wait(&self, timeout: Duration) -> &'static str {
        let (state, _) = self
            .changed
            .wait_timeout_while(lock(&self.state), timeout, |s| {
                matches!(s.phase, Phase::Prompt | Phase::Starting | Phase::Active | Phase::Resuming)
            })
            .unwrap();
        match state.phase {
            Phase::Done => "User resumed control after private sign-in. Take a fresh screenshot.",
            Phase::Failed => {
                "Private sign-in unavailable or interrupted. Check Heyhand. Never collect credentials in chat."
            }
            Phase::Cancelled => "User cancelled sign-in. Stop and wait for instructions.",
            _ => "Private sign-in pending. Wait and call request_login again. Never ask for credentials.",
        }
    }
    fn start(self: &Arc<Self>, ctx: egui::Context) {
        let mut state = lock(&self.state);
        if state.phase != Phase::Prompt {
            return;
        }
        state.phase = Phase::Starting;
        let sign = self.clone();
        std::thread::spawn(move || {
            if sign.run(&ctx).is_err() {
                sign.finish(Phase::Failed);
            }
            ctx.request_repaint();
        });
    }
    fn run(&self, ctx: &egui::Context) -> anyhow::Result<()> {
        let mut conn = Connection::connect(&self.pairing)?;
        if !self.pending() {
            return Ok(());
        }
        conn.act(&Request::PrivateLogin { begin: true })?;
        let size = [conn.info().width, conn.info().height];
        let started = Instant::now();
        while self.pending() && started.elapsed() < Duration::from_secs(600) {
            let input = lock(&self.state).input.take();
            let clicked = matches!(input, Some(Input::Click(_)));
            let inserted = matches!(input, Some(Input::Insert(_)));
            if !self.pending() {
                break;
            }
            match input {
                Some(Input::Click(at)) => {
                    conn.act(&Request::Click { at: Some(at), button: Button::Left, count: 1, modifiers: None })?
                }
                Some(Input::Insert(mut value)) => {
                    let mut request = Request::Type { text: std::mem::take(&mut *value) };
                    let result = conn.act(&request);
                    if let Request::Type { text } = &mut request {
                        text.zeroize();
                    }
                    result?;
                }
                Some(Input::Finish) => {
                    conn.act(&Request::PrivateLogin { begin: false })?;
                    self.finish(Phase::Done);
                    return Ok(());
                }
                None => {}
            }
            let shot = conn.screenshot(None, Some((1440, 1440)), true, ImageFormat::Jpeg, false)?;
            let rgb = image::load_from_memory_with_format(&shot.data, image::ImageFormat::Jpeg)?.into_rgb8();
            let mut s = lock(&self.state);
            if !matches!(s.phase, Phase::Starting | Phase::Active | Phase::Resuming) {
                break;
            }
            if s.phase == Phase::Starting {
                s.phase = Phase::Active;
            }
            s.frame = Some(egui::ColorImage::from_rgb([rgb.width() as usize, rgb.height() as usize], &rgb));
            s.size = size;
            if clicked || inserted {
                s.focused = clicked;
                s.busy = false;
            }
            drop(s);
            ctx.request_repaint();
            std::thread::sleep(Duration::from_millis(150));
        }
        // Dropping an unfinished private connection leaves the remote Agent stopped.
        self.cancel();
        Ok(())
    }
}

#[derive(Default)]
pub struct LoginDialog {
    active: Option<Arc<SignIn>>,
    email: Zeroizing<String>,
    password: Zeroizing<String>,
    show_password: bool,
    details: bool,
    preview: Option<egui::TextureHandle>,
}
impl LoginDialog {
    pub fn show(&mut self, ctx: &egui::Context, brand: &Brand, pending: Option<(String, String, Arc<SignIn>)>) {
        let Some((label, ai, sign)) = pending else {
            if self.active.is_some() {
                *self = Self::default();
            }
            return;
        };
        if self.active.as_ref().is_none_or(|a| !Arc::ptr_eq(a, &sign)) {
            *self = Self { active: Some(sign.clone()), ..Self::default() };
        }
        let phase = lock(&sign.state).phase;
        let address = sign.pairing.address();
        if matches!(phase, Phase::Prompt | Phase::Starting) {
            dialog(ctx, "private-login-request", 376., |ui| {
                self.prompt(ui, brand, &sign, &ai, &label, phase);
            });
        } else if matches!(phase, Phase::Active | Phase::Resuming) {
            dialog(ctx, "private-login", 920., |ui| {
                ui.spacing_mut().item_spacing.y = 10.;
                ui.horizontal(|ui| {
                    ui.add(brand.glyph(Icon::Lock, 21., ICE));
                    ui.label(text("Private sign-in", Weight::Bold, 20.));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.label(text("AI paused", Weight::SemiBold, 13.).color(ICE)).on_hover_text(&ai);
                        heyhand_ui::dot(ui, ICE, 3.);
                        ui.add(egui::Label::new(text(&label, Weight::Medium, 14.).color(MUTED)).truncate())
                            .on_hover_text(format!("{label} · {address}"));
                    });
                });
                let mut s = lock(&sign.state);
                if !ui.input(|i| i.focused) {
                    self.show_password = false;
                }
                if let Some(frame) = s.frame.take() {
                    if let Some(texture) = &mut self.preview {
                        texture.set(frame, egui::TextureOptions::LINEAR)
                    } else {
                        self.preview = Some(ctx.load_texture("private", frame, egui::TextureOptions::LINEAR))
                    }
                }
                if let Some(tex) = &self.preview {
                    let size = tex.resolution_vec2();
                    let scale =
                        (ui.available_width() / size.x).min((ctx.content_rect().height() - 332.).max(118.) / size.y);
                    let response = ui
                        .vertical_centered(|ui| {
                            ui.add(
                                egui::Image::new((tex.id(), size * scale))
                                    .corner_radius(10)
                                    .sense(egui::Sense::click()),
                            )
                        })
                        .inner;
                    if !s.busy && response.clicked() {
                        if let Some(point) = response.interact_pointer_pos() {
                            let uv = (point - response.rect.min) / response.rect.size();
                            let at = [(uv.x * s.size[0] as f32) as i32, (uv.y * s.size[1] as f32) as i32];
                            s.input = Some(Input::Click(at));
                            s.busy = true;
                            s.focused = false;
                        }
                    }
                }
                let instruction = if s.busy {
                    "Updating the preview…"
                } else if s.focused {
                    "Check the cursor, then insert the matching value."
                } else {
                    "Verify the site, then click a field in the preview."
                };
                ui.label(text(instruction, Weight::Medium, 14.).color(MUTED));
                for (name, value, secret) in
                    [("Email or username", &mut self.email, false), ("Password or code", &mut self.password, true)]
                {
                    ui.horizontal(|ui| {
                        ui.add_sized([148., 24.], egui::Label::new(name));
                        let gap = ui.spacing().item_spacing.x;
                        let toggle_width = if secret { 58. + gap } else { 0. };
                        let edit = egui::TextEdit::singleline(&mut **value)
                            .password(secret && !self.show_password)
                            .margin(egui::Margin::symmetric(10, 10))
                            .desired_width(ui.available_width() - toggle_width - gap - 106.)
                            .show(ui);
                        // A later prompt must not be able to undo back to an earlier secret.
                        let mut state = edit.state;
                        state.clear_undoer();
                        state.store(ui.ctx(), edit.response.id);
                        if secret {
                            let label = if self.show_password { "Hide" } else { "Show" };
                            let toggle = egui::Button::new(text(label, Weight::SemiBold, 14.).color(heyhand_ui::ICE))
                                .frame_when_inactive(false);
                            if ui.add_sized([58., 32.], toggle).clicked() {
                                self.show_password = !self.show_password;
                                edit.response.request_focus();
                            }
                        }
                        let valid = !value.is_empty() && value.len() <= 1024 && !value.chars().any(char::is_control);
                        let insert = brand.action(Icon::Keyboard, "Insert").gap(7.).min_size(egui::vec2(106., 38.));
                        if ui.add_enabled(s.focused && !s.busy && valid, insert).clicked() {
                            if secret {
                                self.show_password = false;
                            }
                            s.input = Some(Input::Insert(std::mem::take(value)));
                            s.busy = true;
                            s.focused = false;
                        }
                    });
                }
                ui.add_space(4.);
                ui.horizontal(|ui| {
                    ui.label(
                        text("Submit in the preview. Hide sensitive details before resuming.", Weight::Medium, 13.)
                            .color(MUTED),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let resume = primary("Resume AI").min_size(egui::vec2(148., 42.));
                        if ui.add_enabled(!s.busy, resume).clicked() {
                            self.show_password = false;
                            s.phase = Phase::Resuming;
                            s.input = Some(Input::Finish);
                            s.busy = true;
                        }
                        let stop = secondary("Cancel and stop").min_size(egui::vec2(154., 42.));
                        if ui.add_enabled(s.phase != Phase::Resuming, stop).clicked() {
                            drop(s);
                            sign.cancel();
                        }
                    });
                });
            });
        }
    }

    fn prompt(&mut self, ui: &mut egui::Ui, brand: &Brand, sign: &Arc<SignIn>, ai: &str, label: &str, phase: Phase) {
        let address = sign.pairing.address();
        ui.vertical_centered(|ui| {
            ui.spacing_mut().item_spacing.y = 8.;
            ui.add_space(4.);
            let (badge, _) = ui.allocate_exact_size(egui::Vec2::splat(50.), egui::Sense::hover());
            ui.painter().circle_filled(badge.center(), 25., ACCENT);
            brand.glyph(Icon::Lock, 24., ICE).paint_at(ui, badge.shrink(13.));
            ui.add_space(2.);
            ui.label(text("Private sign-in", Weight::Bold, 22.));
            ui.label(text(format!("{ai} is waiting for you to sign in."), Weight::Medium, 14.).color(MUTED));
            ui.add_space(4.);
            let arrow = if self.details { Icon::Down } else { Icon::Next };
            let target = egui::Button::new((
                brand.glyph(Icon::Monitor, 17., MUTED),
                text(label, Weight::SemiBold, 14.),
                text(&address, Weight::Medium, 13.).color(MUTED),
                brand.glyph(arrow, 14., MUTED),
            ))
            .gap(9.)
            .truncate()
            .frame_when_inactive(false)
            .corner_radius(12);
            if ui
                .add_sized([ui.available_width(), 36.], target)
                .on_hover_text(format!("{label} · {address}\nConnection and privacy details"))
                .clicked()
            {
                self.details = !self.details;
            }
            if self.details {
                let note = "Heyhand blocks AI input and screenshots during sign-in. \
                    Only use a trusted computer and site. Other apps there may see what you enter.";
                ui.label(text(note, Weight::Medium, 13.).color(MUTED));
            }
        });
        ui.add_space(6.);
        ui.horizontal(|ui| {
            let width = (ui.available_width() - ui.spacing().item_spacing.x) / 2.;
            if ui.add_sized([width, 44.], secondary("Cancel")).clicked() {
                sign.cancel();
            }
            if phase == Phase::Starting {
                ui.add_enabled(false, primary("Connecting…").min_size(egui::vec2(width, 44.)));
            } else if ui.add_sized([width, 44.], primary("Start sign-in")).clicked() {
                sign.start(ui.ctx().clone());
            }
        });
    }
}

fn secondary(label: &str) -> egui::Button<'static> {
    egui::Button::new(text(label, Weight::SemiBold, 14.)).corner_radius(22).fill(RAISED)
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{vec2, OutputCommand, Pos2, RawInput, Rect};

    fn prompt() -> Arc<SignIn> {
        Arc::new(SignIn::new(Pairing { host: "127.0.0.1".into(), port: 0, fingerprint: [0; 32], token: String::new() }))
    }

    #[test]
    fn pending_is_retryable_and_cancellation_discards_queued_input() {
        let sign = prompt();
        assert!(sign.wait(Duration::ZERO).contains("pending"));
        assert!(sign.pending());
        lock(&sign.state).input = Some(Input::Insert(Zeroizing::new("dummy-secret".into())));
        sign.cancel();
        sign.finish(Phase::Done);
        assert!(lock(&sign.state).input.is_none());
        assert!(sign.wait(Duration::ZERO).contains("cancelled"));
        assert!(!sign.pending());
    }

    struct Preview {
        ctx: egui::Context,
        brand: Brand,
        sign: Arc<SignIn>,
        dialog: LoginDialog,
    }

    impl Preview {
        fn new() -> Self {
            let ctx = egui::Context::default();
            let brand = Brand::install(&ctx, heyhand_ui::Product::App);
            let mut view = Self { ctx, brand, sign: prompt(), dialog: LoginDialog::default() };
            for _ in 0..4 {
                view.labels();
            }
            view
        }
        fn labels(&mut self) -> std::collections::HashMap<String, Pos2> {
            self.frame(vec![], true)
        }
        fn frame(&mut self, events: Vec<egui::Event>, focused: bool) -> std::collections::HashMap<String, Pos2> {
            let input = RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(820., 520.))),
                events,
                focused,
                ..Default::default()
            };
            let mut output = self.ctx.run_ui(input, |ui| {
                self.dialog.show(
                    ui.ctx(),
                    &self.brand,
                    Some(("Practice desktop".into(), "Codex".into(), self.sign.clone())),
                )
            });
            output.textures_delta.clear();
            assert!(!output.platform_output.commands.iter().any(|cmd| matches!(cmd, OutputCommand::CopyText(_))));
            let mut labels = std::collections::HashMap::new();
            for shape in output.shapes {
                if let egui::Shape::Text(t) = shape.shape {
                    labels.insert(t.galley.text().to_owned(), t.visual_bounding_rect().center());
                }
            }
            labels
        }
        fn click(&mut self, target: &str) {
            let pos = self.labels()[target];
            for pressed in [true, false] {
                self.frame(
                    vec![
                        egui::Event::PointerMoved(pos),
                        egui::Event::PointerButton {
                            pos,
                            pressed,
                            button: egui::PointerButton::Primary,
                            modifiers: egui::Modifiers::NONE,
                        },
                    ],
                    true,
                );
            }
        }
    }

    #[test]
    fn prompt_shows_the_target_and_keeps_details_optional() {
        let mut view = Preview::new();
        let labels = view.labels();
        assert!(!labels.keys().any(|s| s.contains("screenshots")));
        assert!(labels["Cancel"].x < labels["Start sign-in"].x);
        view.click("Practice desktop");
        assert!(view.labels().keys().any(|s| s.contains("screenshots")));
        assert!(view.sign.pending());
        view.click("Cancel");
        assert!(!view.sign.pending());
    }

    #[test]
    fn email_is_visible_and_password_visibility_is_local_and_temporary() {
        let mut view = Preview::new();
        {
            let mut state = lock(&view.sign.state);
            state.phase = Phase::Active;
            state.frame = Some(egui::ColorImage::filled([600, 300], egui::Color32::BLACK));
        }
        view.dialog.email = Zeroizing::new("dummy-name".into());
        view.dialog.password = Zeroizing::new("dummy-password".into());
        for _ in 0..4 {
            view.labels();
        }
        let labels = view.labels();
        assert!(labels.contains_key("dummy-name"));
        assert!(labels.keys().any(|s| s.contains("•••")));
        assert!(!labels.contains_key("dummy-password"));
        view.click("Show");
        assert!(view.labels().contains_key("dummy-password"));
        view.click("Hide");
        assert!(!view.labels().contains_key("dummy-password"));
        view.click("Show");
        assert!(!view.frame(vec![], false).contains_key("dummy-password"));
        lock(&view.sign.state).focused = true;
        view.click("Show");
        view.click("Insert");
        assert!(matches!(lock(&view.sign.state).input, Some(Input::Insert(_))));
        assert!(view.dialog.password.is_empty() && !view.dialog.show_password);
        view.sign.cancel();
        view.dialog.show(&view.ctx, &view.brand, None);
        assert!(view.dialog.email.is_empty() && view.dialog.password.is_empty() && view.dialog.preview.is_none());
    }
}
