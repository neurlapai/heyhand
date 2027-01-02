//! User-only input. The MCP caller never gets the preview, field values,
//! window title or remote errors. All clicks are chosen by the person.
use crate::session::lock;
use eframe::egui;
use heyhand_core::{client::Connection, pairing::Pairing, Button, ImageFormat, Request};
use heyhand_ui::{dialog, primary, text, Brand, Icon, Weight, ACCENT, ICE, MUTED, RAISED};
use std::collections::VecDeque;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};
use zeroize::{Zeroize, Zeroizing};

enum Input {
    Click([i32; 2]),
    Text(Zeroizing<String>),
    Key(&'static str),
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
impl Phase {
    fn pending(self) -> bool {
        matches!(self, Phase::Prompt | Phase::Starting | Phase::Active | Phase::Resuming)
    }
}
const MAX_INPUTS: usize = 128;
const MAX_TEXT: usize = 1024;

struct State {
    phase: Phase,
    inputs: VecDeque<Input>,
    busy: bool,
    frame: Option<egui::ColorImage>,
    size: [u32; 2],
}
impl State {
    fn enqueue(&mut self, input: Input) -> bool {
        if self.phase != Phase::Active || self.inputs.len() >= MAX_INPUTS {
            return false;
        }
        self.busy = true;
        self.inputs.push_back(input);
        true
    }
}

#[derive(PartialEq, Eq)]
pub enum Purpose {
    Login,
    Assistance(String),
}

pub struct Reply {
    pub message: &'static str,
    pub pending: bool,
}

pub struct SignIn {
    pub purpose: Purpose,
    pairing: Pairing,
    state: Mutex<State>,
    changed: Condvar,
}
impl SignIn {
    pub fn new(pairing: Pairing, purpose: Purpose) -> Self {
        Self {
            purpose,
            pairing,
            state: Mutex::new(State {
                phase: Phase::Prompt,
                inputs: VecDeque::new(),
                busy: false,
                frame: None,
                size: [0; 2],
            }),
            changed: Condvar::new(),
        }
    }
    pub fn pending(&self) -> bool {
        lock(&self.state).phase.pending()
    }
    fn finish(&self, phase: Phase) {
        let mut s = lock(&self.state);
        if matches!(s.phase, Phase::Done | Phase::Failed | Phase::Cancelled) {
            return;
        }
        s.phase = phase;
        s.inputs.clear();
        s.frame = None;
        self.changed.notify_all();
    }
    pub fn cancel(&self) {
        self.finish(Phase::Cancelled)
    }
    // Return the phase and its message from the same observation. A handoff
    // completed just after a timeout must still be available to the next poll.
    pub fn wait(&self, timeout: Duration) -> Reply {
        let (state, _) = self.changed.wait_timeout_while(lock(&self.state), timeout, |s| s.phase.pending()).unwrap();
        let message = if matches!(self.purpose, Purpose::Assistance(_)) {
            match state.phase {
                Phase::Done => "User returned control. Take a fresh screenshot and verify the result before continuing. No further action was approved.",
                Phase::Cancelled => "User cancelled assistance. Stop and wait for instructions.",
                Phase::Failed => "Assistance interrupted. Stop and ask the user to check Heyhand.",
                _ => "Assistance pending. Wait and call request_assistance again with the same reason.",
            }
        } else {
            match state.phase {
                Phase::Done => "User resumed control after private sign-in. Take a fresh screenshot.",
                Phase::Failed => {
                    "Private sign-in unavailable or interrupted. Check Heyhand. Never collect credentials in chat."
                }
                Phase::Cancelled => "User cancelled sign-in. Stop and wait for instructions.",
                _ => "Private sign-in pending. Wait and call request_login again. Never ask for credentials.",
            }
        };
        Reply { message, pending: state.phase.pending() }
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
            // Keep clicks, typing and form navigation in order even while a
            // previous frame is in flight. Refresh between bursts of input.
            let count = lock(&self.state).inputs.len().min(16);
            for _ in 0..count {
                let input = lock(&self.state).inputs.pop_front();
                match input {
                    Some(Input::Click(at)) => {
                        conn.act(&Request::Click { at: Some(at), button: Button::Left, count: 1, modifiers: None })?
                    }
                    Some(Input::Text(mut value)) => {
                        let mut request = Request::Type { text: std::mem::take(&mut *value) };
                        let result = conn.act(&request);
                        if let Request::Type { text } = &mut request {
                            text.zeroize();
                        }
                        result?;
                    }
                    Some(Input::Key(combo)) => conn.act(&Request::Key { combo: combo.into(), repeat: 1 })?,
                    Some(Input::Finish) => {
                        conn.act(&Request::PrivateLogin { begin: false })?;
                        self.finish(Phase::Done);
                        return Ok(());
                    }
                    None => return Ok(()), // cancelled and cleared
                }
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
            s.busy = !s.inputs.is_empty();
            drop(s);
            ctx.request_repaint();
            // New input wakes the worker immediately, even between captures.
            drop(
                self.changed
                    .wait_timeout_while(lock(&self.state), Duration::from_millis(100), |s| {
                        s.phase == Phase::Active && s.inputs.is_empty()
                    })
                    .unwrap(),
            );
        }
        // Dropping an unfinished private connection leaves the remote Agent stopped.
        self.cancel();
        Ok(())
    }
}

#[derive(Default)]
pub struct LoginDialog {
    active: Option<Arc<SignIn>>,
    keyboard: Option<egui::Id>,
    warning: Option<&'static str>,
    details: bool,
    preview: Option<egui::TextureHandle>,
}
impl LoginDialog {
    // Intercept input before egui can use Tab for focus navigation, Enter
    // for a local button, or pasted text in a widget behind the modal.
    pub fn handle_input(&mut self, ctx: &egui::Context, raw: &mut egui::RawInput) {
        use egui::{Event, Key};
        let Some(sign) = &self.active else { return };
        if !raw.focused || !self.keyboard.is_some_and(|id| ctx.memory(|m| m.has_focus(id))) {
            self.keyboard = None;
        }
        let mut state = lock(&sign.state);
        if state.phase != Phase::Active {
            self.keyboard = None;
            return;
        }
        raw.events.retain_mut(|event| {
            match event {
                Event::WindowFocused(false)
                | Event::PointerButton { pressed: true, .. }
                | Event::Key { key: Key::Escape, pressed: true, .. } => {
                    self.keyboard = None;
                    return true;
                }
                _ => {}
            }
            let input = match event {
                Event::Text(value) | Event::Paste(value) | Event::Ime(egui::ImeEvent::Commit(value)) => {
                    let text = Zeroizing::new(std::mem::take(value));
                    if self.keyboard.is_none() || text.is_empty() {
                        return false;
                    }
                    if text.len() > MAX_TEXT || text.chars().any(char::is_control) {
                        self.warning = Some("Use one line of text, up to 1,024 bytes.");
                        return false;
                    }
                    Input::Text(text)
                }
                Event::Key { key, pressed, modifiers, repeat, .. } if self.keyboard.is_some() => {
                    if !*pressed || modifiers.command || modifiers.ctrl || modifiers.alt || modifiers.mac_cmd {
                        return false;
                    }
                    Input::Key(match key {
                        Key::Tab if modifiers.shift => "Shift+Tab",
                        Key::Tab => "Tab",
                        Key::Backspace => "BackSpace",
                        Key::Enter if !*repeat => "Return",
                        _ => return false, // printable characters arrive as Text
                    })
                }
                _ => return true,
            };
            if state.enqueue(input) {
                self.warning = None;
                sign.changed.notify_all();
            } else {
                self.keyboard = None;
                self.warning = Some("Input paused. Check the field and click again.");
            }
            false
        });
    }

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
            dialog(ctx, "private-login", 1040., |ui| {
                ui.spacing_mut().item_spacing.y = 10.;
                ui.horizontal(|ui| {
                    ui.add(brand.glyph(Icon::Lock, 21., ICE));
                    let title = match sign.purpose {
                        Purpose::Login => "Private sign-in",
                        Purpose::Assistance(_) => "You have control",
                    };
                    ui.label(text(title, Weight::Bold, 20.));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.label(text("AI paused", Weight::SemiBold, 13.).color(ICE)).on_hover_text(&ai);
                        heyhand_ui::dot(ui, ICE, 3.);
                        ui.add(egui::Label::new(text(&label, Weight::Medium, 14.).color(MUTED)).truncate())
                            .on_hover_text(format!("{label} · {address}"));
                    });
                });
                let mut s = lock(&sign.state);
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
                        (ui.available_width() / size.x).min((ctx.content_rect().height() - 206.).max(118.) / size.y);
                    let response = ui
                        .vertical_centered(|ui| {
                            ui.add(
                                egui::Image::new((tex.id(), size * scale))
                                    .corner_radius(10)
                                    .sense(egui::Sense::click()),
                            )
                        })
                        .inner;
                    if response.clicked_by(egui::PointerButton::Primary) {
                        if let Some(point) = response.interact_pointer_pos() {
                            let uv = (point - response.rect.min) / response.rect.size();
                            let at = [uv.x, uv.y].map(|v| v.clamp(0., 1.));
                            let at =
                                std::array::from_fn(|i| ((at[i] * s.size[i] as f32) as i32).min(s.size[i] as i32 - 1));
                            if s.enqueue(Input::Click(at)) {
                                self.warning = None;
                                response.request_focus();
                                self.keyboard = Some(response.id);
                                sign.changed.notify_all();
                            }
                        }
                    }
                    if self.keyboard.is_some() && response.has_focus() {
                        ui.painter().rect_stroke(
                            response.rect.expand(2.),
                            11.,
                            egui::Stroke::new(1.5, ICE),
                            egui::StrokeKind::Outside,
                        );
                    } else {
                        self.keyboard = None;
                    }
                }
                ui.horizontal(|ui| {
                    let hint = self.warning.unwrap_or(if self.keyboard.is_some() {
                        "Hide sensitive details before resuming."
                    } else {
                        match sign.purpose {
                            Purpose::Login => "Check the site, then click a field and type.",
                            Purpose::Assistance(_) => "Click and type directly on the screen.",
                        }
                    });
                    ui.label(text(hint, Weight::Medium, 13.).color(if self.warning.is_some() {
                        heyhand_ui::AMBER
                    } else {
                        MUTED
                    }));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let resume = primary("Resume AI").min_size(egui::vec2(148., 42.));
                        if ui.add_enabled(!s.busy, resume).clicked() {
                            self.keyboard = None;
                            s.enqueue(Input::Finish);
                            s.phase = Phase::Resuming;
                            sign.changed.notify_all();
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
            match &sign.purpose {
                Purpose::Login => {
                    ui.label(text("Private sign-in", Weight::Bold, 22.));
                    ui.label(text(format!("{ai} is waiting for you to sign in."), Weight::Medium, 14.).color(MUTED));
                }
                Purpose::Assistance(reason) => {
                    ui.label(text("Your help is needed", Weight::Bold, 22.));
                    ui.label(text(format!("{ai} asks"), Weight::Medium, 14.).color(MUTED));
                    ui.add(egui::Label::new(text(format!("“{reason}”"), Weight::Medium, 15.)).wrap());
                    ui.label(
                        text("AI input and screenshots pause while you take over.", Weight::Medium, 13.).color(MUTED),
                    );
                }
            }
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
                let note = "Heyhand blocks AI input and screenshots during private control. \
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
            } else if ui
                .add_sized(
                    [width, 44.],
                    primary(match sign.purpose {
                        Purpose::Login => "Start sign-in",
                        Purpose::Assistance(_) => "Take over",
                    }),
                )
                .clicked()
            {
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
        Arc::new(SignIn::new(
            Pairing { host: "127.0.0.1".into(), port: 0, fingerprint: [0; 32], token: String::new() },
            Purpose::Login,
        ))
    }

    #[test]
    fn pending_is_retryable_and_cancellation_discards_queued_input() {
        let sign = prompt();
        assert!(sign.wait(Duration::ZERO).message.contains("pending"));
        assert!(sign.pending());
        lock(&sign.state).inputs.push_back(Input::Text(Zeroizing::new("dummy-secret".into())));
        sign.cancel();
        sign.finish(Phase::Done);
        assert!(lock(&sign.state).inputs.is_empty());
        assert!(sign.wait(Duration::ZERO).message.contains("cancelled"));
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
            let mut input = RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(820., 520.))),
                events,
                focused,
                ..Default::default()
            };
            self.dialog.handle_input(&self.ctx, &mut input);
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
    fn assistance_shows_the_reason_only_to_the_user() {
        let mut view = Preview::new();
        let reason = "Pick the right workspace";
        view.sign = Arc::new(SignIn::new(view.sign.pairing.clone(), Purpose::Assistance(reason.into())));
        for _ in 0..4 {
            view.labels();
        }
        let labels = view.labels();
        assert!(labels.contains_key("Take over"));
        assert!(!labels.contains_key("Start sign-in"));
        assert!(labels.keys().any(|s| s.contains(reason)));
        let reply = view.sign.wait(Duration::ZERO);
        assert!(reply.pending && reply.message.contains("request_assistance"));
        view.click("Cancel");
        assert!(view.sign.wait(Duration::ZERO).message.contains("cancelled"));
        assert!(!view.sign.wait(Duration::ZERO).message.contains(reason));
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

    fn active_preview() -> Preview {
        let mut view = Preview::new();
        {
            let mut s = lock(&view.sign.state);
            s.phase = Phase::Active;
            s.size = [1080, 600];
            s.frame = Some(egui::ColorImage::filled([540, 300], egui::Color32::BLACK));
        }
        for _ in 0..4 {
            view.labels();
        }
        view
    }
    fn click_preview(view: &mut Preview) {
        let pos = egui::pos2(410., 240.);
        for pressed in [true, false] {
            view.frame(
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
        assert!(view.dialog.keyboard.is_some());
    }
    fn key(key: egui::Key, modifiers: egui::Modifiers) -> egui::Event {
        egui::Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers }
    }
    #[test]
    fn direct_entry_preserves_order_without_reactivating_local_buttons() {
        use egui::{Event, Key, Modifiers};
        let mut view = active_preview();
        assert!(!view.labels().contains_key("Insert"));
        view.frame(vec![Event::Text("ignore".into())], true);
        assert!(lock(&view.sign.state).inputs.is_empty());
        click_preview(&mut view);
        view.frame(
            vec![Event::Text("abc".into()), key(Key::Backspace, Modifiers::NONE), key(Key::Tab, Modifiers::NONE)],
            true,
        );
        view.frame(vec![Event::Paste("dummy".into()), key(Key::Enter, Modifiers::NONE)], true);
        let mut s = lock(&view.sign.state);
        assert!(matches!(s.inputs.pop_front(), Some(Input::Click(_))));
        assert!(matches!(s.inputs.pop_front(),Some(Input::Text(v)) if *v=="abc"));
        assert!(matches!(s.inputs.pop_front(), Some(Input::Key("BackSpace"))));
        assert!(matches!(s.inputs.pop_front(), Some(Input::Key("Tab"))));
        assert!(matches!(s.inputs.pop_front(),Some(Input::Text(v)) if *v=="dummy"));
        assert!(matches!(s.inputs.pop_front(), Some(Input::Key("Return"))));
        assert!(s.inputs.is_empty() && s.phase == Phase::Active);
    }

    #[test]
    fn focus_loss_shortcuts_and_multiline_paste_do_not_send_secrets() {
        use egui::{Event, Key, Modifiers};
        let mut view = active_preview();
        click_preview(&mut view);
        view.frame(
            vec![Event::Paste("x\ny".into()), key(Key::Tab, Modifiers::ALT), key(Key::Enter, Modifiers::CTRL)],
            true,
        );
        assert!(view.dialog.warning.is_some());
        view.frame(vec![Event::WindowFocused(false), Event::Text("ignore".into())], false);
        view.frame(vec![Event::Paste("ignore".into())], true);
        assert_eq!(lock(&view.sign.state).inputs.len(), 1);
        assert!(view.dialog.keyboard.is_none());
    }
}
