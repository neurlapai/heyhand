//! `heyhand-agent` is the agent as a desktop app, for the computer to be
//! controlled. Its window shows the pairing link to give to the app on the
//! other computer, who is connected and what they do, and can pause control.

// No console window on Windows: everything is said in the app's own window.
#![cfg_attr(windows, windows_subsystem = "windows")]

mod notice;
mod overlay;
mod password;

use eframe::egui;
use heyhand_host::{Config, Event, Server};
use heyhand_ui::{
    caption, primary, text, Brand, Gesture, Icon, Product, Weight, AMBER, CYAN, FAINT, GREEN, MUTED, RED, TEXT,
};
use overlay::Overlay;
use std::collections::VecDeque;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// Lines of activity kept.
const LOG_LINES: usize = 300;
const TITLE: &str = "Heyhand Agent";
const COPIED_NOTE: Duration = Duration::from_secs(2);
/// How long the code stays uncovered after Show.
const REVEAL: Duration = Duration::from_secs(30);

struct Line {
    at: Instant,
    text: String,
    failed: bool,
}

/// What the server's threads tell the window.
#[derive(Default)]
struct Activity {
    /// One entry per open connection.
    peers: Vec<String>,
    since: Option<Instant>,
    gesture: Gesture,
    log: VecDeque<Line>,
    /// When a controller last did something other than look.
    acted: Option<Instant>,
    /// The window, once it exists, to wake it when something happens.
    ctx: Option<egui::Context>,
    /// The indicator on the screen itself.
    overlay: Overlay,
}

impl Activity {
    fn note(&mut self, text: String, failed: bool) {
        if self.log.len() == LOG_LINES {
            self.log.pop_front();
        }
        self.log.push_back(Line { at: Instant::now(), text, failed });
    }

    /// Whether any connection from the same computer as `peer` is open.
    fn has(&self, peer: &str) -> bool {
        self.peers.iter().any(|p| computer(p) == computer(peer))
    }

    /// Whether a controller is at work here: connected, and it did something in the last few minutes.
    fn in_use(&self) -> bool {
        !self.peers.is_empty() && self.acted.is_some_and(|at| at.elapsed() < IN_USE)
    }

    /// The computers connected now, each once.
    fn computers(&self) -> Vec<String> {
        let mut seen: Vec<String> = Vec::new();
        for peer in &self.peers {
            if !seen.iter().any(|c| c == computer(peer)) {
                seen.push(computer(peer).to_owned());
            }
        }
        seen
    }

    fn on_event(&mut self, event: Event) {
        let was_controlled = !self.peers.is_empty();
        match event {
            // A controlling app holds several connections: report the computer once.
            Event::Connected { peer } => {
                if !self.has(&peer) {
                    self.note(format!("{} connected", computer(&peer)), false);
                }
                self.peers.push(peer);
            }
            Event::Disconnected { peer } => {
                if let Some(index) = self.peers.iter().position(|p| *p == peer) {
                    self.peers.remove(index);
                }
                if !self.has(&peer) {
                    self.note(format!("{} disconnected", computer(&peer)), false);
                }
            }
            Event::Action { summary, watching, studying, pressing, .. } => {
                // A screenshot the AI asked for is the AI at work, even if it only looks.
                if studying || !watching {
                    self.gesture.trigger();
                    self.acted = Some(Instant::now());
                }
                if pressing {
                    self.overlay.pressed();
                }
                // The other side looks at the screen many times a second.
                if !watching {
                    self.note(summary, false);
                }
            }
            Event::Failed { peer, error } => self.note(format!("{}: {error}", computer(&peer)), true),
            Event::Paired { peer } => self.note(format!("{} paired with the code", computer(&peer)), false),
            // The window reads the code when it draws.
            Event::NewCode { .. } => {}
            Event::PairingLocked { minutes } => {
                self.note(format!("Too many wrong tries: no code or password is accepted for {minutes} min"), true)
            }
        }
        if self.peers.is_empty() {
            self.since = None;
            self.gesture = Gesture::default();
        } else if !was_controlled {
            self.since = Some(Instant::now());
        }
        self.overlay.set_controllers(&named(&self.computers()));
        if let Some(ctx) = &self.ctx {
            // The screen itself now says that it is controlled: the window
            // gets out of the controller's way. Pressing the message brings it back.
            if !was_controlled && !self.peers.is_empty() && self.overlay.shows_message() {
                ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(true));
            }
            ctx.request_repaint();
        }
    }
}

/// The address of a peer without its port.
fn computer(peer: &str) -> &str {
    peer.rsplit_once(':').map_or(peer, |(address, _)| address).trim_matches(['[', ']'])
}

/// Several computers in the few words there is room for.
fn named(computers: &[String]) -> String {
    match computers {
        [] => String::new(),
        [one] => one.clone(),
        [one, two] => format!("{one} and {two}"),
        [one, rest @ ..] => format!("{one} and {} more", rest.len()),
    }
}

/// How long after a controller's last action the computer still counts as in use.
const IN_USE: Duration = Duration::from_secs(5 * 60);

fn lock(activity: &Mutex<Activity>) -> MutexGuard<'_, Activity> {
    activity.lock().unwrap_or_else(|e| e.into_inner())
}

fn start(activity: &Arc<Mutex<Activity>>) -> Result<Arc<Server>, String> {
    let events = activity.clone();
    let server = Server::start(Config::default(), move |event| lock(&events).on_event(event))
        .map(Arc::new)
        .map_err(|error| format!("{error:#}"))?;
    // The message on the screen has a button of its own for pausing, and
    // pressing the rest of it brings this window back.
    let overlay = lock(activity).overlay.clone();
    let (pausing, paused, redraw, back) = (server.clone(), overlay.clone(), activity.clone(), activity.clone());
    let hidden = overlay.clone();
    server.around_plain_captures(move |before| hidden.conceal(before));
    overlay.on_press(
        move || {
            let pause = !pausing.paused();
            pausing.set_paused(pause);
            paused.set_paused(pause);
            // Release the activity lock before asking the window to redraw.
            let ctx = {
                let mut activity = lock(&redraw);
                activity.gesture = Gesture::default();
                activity.ctx.clone()
            };
            if let Some(ctx) = ctx {
                ctx.request_repaint();
            }
        },
        move || {
            let ctx = lock(&back).ctx.clone();
            bring_back(ctx.as_ref());
        },
    );
    Ok(server)
}

/// Puts the agent's window in front again after it was minimized.
///
/// Never to be called while holding the lock on [`Activity`]: restoring the
/// window makes it draw, drawing takes that lock, and the two would wait for
/// each other for good.
fn bring_back(ctx: Option<&egui::Context>) {
    // A minimized window may not be drawing, and then would not hear the
    // request below: ask the system as well.
    #[cfg(windows)]
    unsafe {
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            FindWindowW, SetForegroundWindow, ShowWindowAsync, SW_RESTORE,
        };
        let title: Vec<u16> = TITLE.encode_utf16().chain([0]).collect();
        let window = FindWindowW(std::ptr::null(), title.as_ptr());
        if !window.is_null() {
            // Asked for without waiting: this runs on the thread that hears every
            // mouse press on the system, which must never wait for a window.
            ShowWindowAsync(window, SW_RESTORE);
            SetForegroundWindow(window);
        }
    }
    #[cfg(not(windows))]
    overlay::bring_back(TITLE);
    if let Some(ctx) = ctx {
        ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
        ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
        ctx.request_repaint();
    }
}

/// Without a console a crash would leave no trace: keep it in a file.
fn log_panics() {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        if let Ok(dir) = heyhand_host::default_state_dir() {
            let _ = std::fs::create_dir_all(&dir);
            let _ = std::fs::write(dir.join("crash.log"), info.to_string());
        }
        previous(info);
    }));
}

fn main() {
    heyhand_update::answer_self_check(heyhand_update::Product::Agent);
    log_panics();
    // Right after an update the copy before may still be letting go of the port.
    let state_dir = heyhand_host::default_state_dir().ok();
    if let Some(dir) = &state_dir {
        heyhand_update::settle(dir);
    }
    let activity = Arc::new(Mutex::new(Activity::default()));
    let overlay = Overlay::start();
    lock(&activity).overlay = overlay.clone();
    let server = start(&activity);
    if server.is_ok() {
        lock(&activity).note("Agent started".into(), false);
    }
    let viewport = heyhand_ui::viewport(Product::Agent, TITLE)
        .with_app_id("heyhand-agent")
        .with_inner_size([440.0, 720.0])
        .with_min_inner_size([380.0, 460.0]);
    let options = eframe::NativeOptions { viewport, ..Default::default() };
    let result = eframe::run_native(
        "heyhand-agent",
        options,
        Box::new(move |cc| {
            let (ctx, used) = (cc.egui_ctx.clone(), activity.clone());
            let updater = state_dir.map(|dir| {
                // The agent is never replaced under a controller that is at work.
                let (busy, repaint) = (move || lock(&used).in_use(), move || ctx.request_repaint());
                heyhand_update::Updater::start(heyhand_update::Product::Agent, &dir, busy, repaint)
            });
            Ok(Box::new(App {
                brand: Brand::install(&cc.egui_ctx, Product::Agent),
                panel: None,
                name: heyhand_host::computer_name(),
                updater,
                server,
                activity,
                overlay,
                started: Instant::now(),
                copied: None,
                reveal: None,
                password: Default::default(),
                quitting: false,
            }))
        }),
    );
    if let Err(error) = result {
        // The server may be running with no window to show for it: say why and stop.
        complain(&format!("The agent cannot open its window, so it will not run.\n\n{error}"));
        std::process::exit(1);
    }
}

/// Reports a failure that the window cannot show.
fn complain(message: &str) {
    eprintln!("heyhand-agent: {message}");
    #[cfg(windows)]
    {
        use windows_sys::Win32::UI::WindowsAndMessaging::{MessageBoxW, MB_ICONERROR, MB_OK};
        let wide = |text: &str| text.encode_utf16().chain([0]).collect::<Vec<u16>>();
        let (text, title) = (wide(message), wide(TITLE));
        unsafe { MessageBoxW(std::ptr::null_mut(), text.as_ptr(), title.as_ptr(), MB_OK | MB_ICONERROR) };
    }
}

#[derive(Clone, Copy)]
enum Panel {
    Settings,
    Stop,
    Forget,
    Pair,
}

enum Code {
    Locked(Duration),
    Hidden,
    Visible(String),
}

struct App {
    name: String,
    panel: Option<Panel>,
    brand: Brand,
    /// Looks for newer versions. `None` if the agent has no folder of its own to keep the choice in.
    updater: Option<heyhand_update::Updater>,
    /// The running server, or why it could not start.
    server: Result<Arc<Server>, String>,
    activity: Arc<Mutex<Activity>>,
    overlay: Overlay,
    started: Instant,
    /// Short-lived feedback on the copy button that was used.
    copied: Option<(&'static str, Instant)>,
    /// Until when the code is uncovered while someone is connected.
    reveal: Option<Instant>,
    password: password::PasswordPanel,
    quitting: bool,
}

impl App {
    fn status(&self, ui: &mut egui::Ui, controlled: bool, missing: &[heyhand_host::Permission]) {
        let (color, title, detail) = match &self.server {
            Err(_) => (RED, "Agent unavailable", "Nobody can connect to this computer."),
            Ok(server) if server.paused() => {
                (AMBER, "Control paused", "No one can control this computer or pair with it until you resume.")
            }
            Ok(_) if !missing.is_empty() => {
                (AMBER, "Permissions needed", "Allow Heyhand Agent to see and control this Mac.")
            }
            Ok(_) if controlled => {
                (GREEN, "Control active", "Connected computers can see your screen and use your mouse and keyboard.")
            }
            Ok(_) => (
                CYAN,
                "Ready to connect",
                "In Heyhand on your other computer, choose Add a computer and enter these details.",
            ),
        };
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 14.;
            heyhand_ui::dot(ui, color, 5.5);
            ui.label(text(title, Weight::Bold, 23.));
        });
        ui.add(egui::Label::new(text(detail, Weight::Medium, 15.).color(MUTED)).wrap());
        if self.server.is_ok() {
            self.permissions(ui, missing);
        }
        if controlled {
            if self.overlay.failed() {
                ui.add_space(4.0);
                ui.colored_label(
                    AMBER,
                    if cfg!(windows) {
                        "This version of Windows cannot show the glow and pointer that mark a controlled screen."
                    } else {
                        "This desktop cannot show the glow and pointer that mark a controlled screen."
                    },
                );
            }
            // The indicator reports a little after the connection is made.
            ui.ctx().request_repaint_after(Duration::from_secs(1));
        }
    }

    /// What macOS has not allowed yet, with the way to allow it.
    fn permissions(&self, ui: &mut egui::Ui, missing: &[heyhand_host::Permission]) {
        if missing.is_empty() {
            return;
        }
        ui.add_space(6.0);

        for permission in missing {
            let steps = format!(
                "To let it {}, open {} in Privacy & Security and turn on Heyhand Agent. Add it with + if it is not listed.",
                permission.purpose, permission.list
            );
            ui.add(egui::Label::new(steps).wrap());
            // The name of a list can be long: the button takes the width.
            if ui.add_sized([ui.available_width(), 36.0], primary(&format!("Open {}", permission.list))).clicked() {
                let _ = std::process::Command::new("open").arg(permission.link).spawn();
            }
        }
        if ui.add_sized([ui.available_width(), 34.0], egui::Button::new("Ask again")).clicked() {
            heyhand_host::ask_for_permissions();
        }
        ui.label(egui::RichText::new("Then quit the agent and open it again.").size(13.0).color(MUTED));
        ui.ctx().request_repaint_after(Duration::from_secs(2));
    }

    fn failure(&mut self, ui: &mut egui::Ui, error: String) {
        ui.add(egui::Label::new(egui::RichText::new(error).color(RED)).wrap());
        ui.add_space(4.0);
        if ui.add(primary("Try again")).clicked() {
            self.server = start(&self.activity);
        }
    }
    fn copy(&mut self, ui: &mut egui::Ui, label: &'static str, value: &str) {
        let copied = self.copied.is_some_and(|(key, at)| key == label && at.elapsed() < COPIED_NOTE);
        if self
            .brand
            .tool(ui, if copied { Icon::Check } else { Icon::Copy }, if copied { "Copied" } else { label })
            .clicked()
        {
            ui.ctx().copy_text(value.to_owned());
            self.copied = Some((label, Instant::now()));
            ui.ctx().request_repaint_after(COPIED_NOTE);
        }
    }

    fn pairing(&mut self, ui: &mut egui::Ui, address: &str, code: Code, paused: bool) {
        caption(ui, "Address");
        ui.horizontal(|ui| {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                self.copy(ui, "Copy address", address);
                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                    ui.add(egui::Label::new(egui::RichText::new(address).monospace().size(25.)).truncate())
                        .on_hover_text(address);
                });
            });
        });
        ui.add_space(10.);
        caption(ui, "One-time code");
        match code {
            Code::Locked(left) => {
                let minutes = left.as_secs().div_ceil(60);
                ui.colored_label(AMBER, format!("Pairing locked for {minutes} min after too many attempts."));
                ui.ctx().request_repaint_after(Duration::from_secs(5));
            }
            Code::Hidden => {
                ui.horizontal(|ui| {
                    ui.label(text("••••  ••••", Weight::Bold, 30.).color(FAINT));
                    if ui.button("Show").clicked() {
                        self.reveal = Some(Instant::now() + REVEAL);
                    }
                });
            }
            Code::Visible(code) => {
                ui.horizontal(|ui| {
                    ui.label(egui::RichText::new(&code).monospace().size(37.).color(if paused { FAINT } else { CYAN }));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        self.copy(ui, "Copy one-time code", &code)
                    });
                });
            }
        }
        ui.label(text("Paired computers can reconnect without a code.", Weight::Medium, 13.).color(FAINT));
    }

    fn pairing_details(&mut self, ui: &mut egui::Ui, server: &Server, controlled: bool) {
        let address = match server.listen.port() {
            heyhand_core::DEFAULT_PORT => server.host.clone(),
            port => format!("{}:{port}", server.host),
        };
        let shown = self.reveal.is_some_and(|until| Instant::now() < until);
        if shown {
            ui.ctx().request_repaint_after(Duration::from_secs(1));
        }
        let code = if let Some(left) = server.pairing_locked() {
            Code::Locked(left)
        } else if controlled && !shown {
            Code::Hidden
        } else {
            Code::Visible(heyhand_core::code::display(&server.code()))
        };
        self.pairing(ui, &address, code, server.paused());
    }

    fn session(&self, ui: &mut egui::Ui, computers: &[String], elapsed: Duration, gesture: Gesture, paused: bool) {
        caption(ui, if computers.len() > 1 { "Connected computers" } else { "Connected computer" });
        ui.horizontal(|ui| {
            ui.add(self.brand.glyph(Icon::Monitor, 20., MUTED));
            ui.add(egui::Label::new(text(named(computers), Weight::SemiBold, 19.)).truncate())
                .on_hover_text(computers.join("\n"));
        });
        ui.add_space(10.);
        caption(ui, "Session time");
        let seconds = elapsed.as_secs();
        let stamp = format!("{:02}:{:02}:{:02}", seconds / 3600, seconds / 60 % 60, seconds % 60);
        ui.horizontal(|ui| {
            let size = if ui.available_width() < 345. || seconds >= 360000 { 30. } else { 37. };
            ui.label(egui::RichText::new(stamp).size(size).monospace().color(if paused { AMBER } else { TEXT }));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                self.brand.indicator(ui, gesture, paused);
            });
        });
        ui.label(
            text(if paused { "Remote input is blocked." } else { "Remote session connected" }, Weight::Medium, 13.)
                .color(FAINT),
        );
        ui.ctx().request_repaint_after(Duration::from_secs(1));
    }

    fn copy_link(&mut self, ui: &mut egui::Ui, server: &Server, width: f32) {
        let copied = self.copied.is_some_and(|(key, at)| key == "link" && at.elapsed() < COPIED_NOTE);
        let (icon, label) = if copied { (Icon::Check, "Link copied") } else { (Icon::Link, "Copy pairing link") };
        if ui
            .add_sized([width, 46.], self.brand.action(icon, label))
            .on_hover_text("Anyone with this link can control this computer. Keep it private.")
            .clicked()
        {
            ui.ctx().copy_text(server.pairing_url());
            self.copied = Some(("link", Instant::now()));
            ui.ctx().request_repaint_after(COPIED_NOTE);
        }
    }

    fn controls(&mut self, ui: &mut egui::Ui, server: &Server, controlled: bool) {
        let paused = server.paused();
        let toggle = ui
            .horizontal(|ui| {
                let width = ui.available_width() - ui.spacing().item_spacing.x;
                if controlled {
                    let (icon, label) =
                        if paused { (Icon::Play, "Resume agent") } else { (Icon::Pause, "Pause agent") };
                    let toggle = ui.add_sized([width * 0.5, 46.], self.brand.action(icon, label)).clicked();
                    let stop = egui::Button::image_and_text(self.brand.glyph(Icon::Power, 16., MUTED), "Stop control")
                        .corner_radius(24);
                    if ui.add_sized([width * 0.5, 46.], stop).clicked() {
                        self.panel = Some(Panel::Stop);
                    }
                    toggle
                } else if paused {
                    ui.add_sized([ui.available_width(), 46.], self.brand.action(Icon::Play, "Allow control")).clicked()
                } else {
                    self.copy_link(ui, server, width - 46.);
                    let button = egui::Button::image(self.brand.glyph(Icon::Pause, 18., TEXT)).corner_radius(24);
                    let response = ui.add_sized([46., 46.], button);
                    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, "Pause control"));
                    response.on_hover_text("Pause control").clicked()
                }
            })
            .inner;
        if toggle {
            server.set_paused(!paused);
            self.overlay.set_paused(!paused);
            let mut activity = lock(&self.activity);
            activity.gesture = Gesture::default();
            activity.note(if paused { "Control resumed" } else { "Control paused" }.into(), false);
        }
    }

    fn activity(&self, ui: &mut egui::Ui, bottom: f32, controlled: bool) {
        ui.horizontal(|ui| {
            caption(ui, if controlled { "Agent activity" } else { "Recent activity" });
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.add(self.brand.glyph(Icon::History, 17., FAINT));
            });
        });
        let height = heyhand_ui::log_height(ui, bottom);
        let activity = lock(&self.activity);
        egui::ScrollArea::vertical().id_salt("activity").max_height(height).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 14.;
            for line in activity.log.iter().rev() {
                let seconds = line.at.saturating_duration_since(self.started).as_secs();
                let stamp = format!("{:02}:{:02}:{:02}", seconds / 3600, seconds / 60 % 60, seconds % 60);
                heyhand_ui::log_line(ui, &self.brand, &stamp, &line.text, line.failed);
            }
            if activity.log.is_empty() {
                ui.label(text("No activity yet", Weight::Medium, 13.).color(FAINT));
            }
        });
    }

    fn quit(&mut self, ctx: &egui::Context) {
        self.quitting = true;
        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
    }

    fn panel(&mut self, ctx: &egui::Context) {
        let Some(panel) = self.panel else { return };
        let controlled = !lock(&self.activity).peers.is_empty();
        let modal = egui::Modal::new(egui::Id::unique("agent-panel")).frame(heyhand_ui::dialog());
        let response = modal.show(ctx, |ui| {
            ui.set_width(306.);
            ui.spacing_mut().item_spacing.y = 12.;
            ui.horizontal(|ui| {
                let title = match panel {
                    Panel::Settings => "Settings",
                    Panel::Stop => "Stop control?",
                    Panel::Forget => "Forget all computers?",
                    Panel::Pair => "Pair another computer",
                };
                ui.label(text(title, Weight::Bold, 19.));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if self.brand.tool(ui, Icon::Close, "Close").clicked() {
                        ui.close();
                    }
                });
            });
            match panel {
                Panel::Settings => {
                    if let Ok(server) = &self.server {
                        self.password.show(ui, server, controlled);
                        if controlled && ui.button("Pair another computer").clicked() {
                            self.panel = Some(Panel::Pair);
                        }
                        if ui.button("Forget all computers…").clicked() {
                            self.panel = Some(Panel::Forget);
                        }
                    }
                    if ui.button("Quit agent").on_hover_text("The close button only minimizes the window.").clicked() {
                        self.quit(ctx);
                    }
                    heyhand_ui::site(ui);
                }
                Panel::Pair => {
                    if let Ok(server) = self.server.clone() {
                        self.pairing_details(ui, &server, controlled);
                        self.copy_link(ui, &server, ui.available_width());
                    }
                }
                Panel::Stop => {
                    ui.label("Quit the agent to end all sessions. Paired computers can reconnect when you reopen it.");
                    if ui.add(primary("Quit agent")).clicked() {
                        self.quit(ctx);
                    }
                    if ui.button("Cancel").clicked() {
                        ui.close();
                    }
                }
                Panel::Forget => {
                    ui.label("End all sessions and replace the pairing link. Your saved password will still work.");
                    if ui.add(primary("Forget all computers")).clicked() {
                        if let Ok(server) = &self.server {
                            let (message, failed) = match server.forget_controllers() {
                                Ok(()) => ("All computers forgotten".to_owned(), false),
                                Err(error) => (format!("Could not forget computers: {error:#}"), true),
                            };
                            lock(&self.activity).note(message, failed);
                        }
                        ui.close();
                    }
                    if ui.button("Cancel").clicked() {
                        ui.close();
                    }
                }
            }
        });
        if response.should_close() {
            self.panel = None;
            self.reveal = None;
            self.password = Default::default();
        }
    }

    fn foot(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            let settings = egui::Button::image_and_text(
                self.brand.glyph(Icon::Settings, 17., MUTED),
                text("Settings", Weight::Medium, 14.).color(MUTED),
            )
            .frame_when_inactive(false);
            if ui.add(settings).clicked() {
                self.panel = Some(Panel::Settings);
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if let Some(updater) = &self.updater {
                    let hold = lock(&self.activity)
                        .in_use()
                        .then_some("Installation waits for five minutes without agent activity.");
                    heyhand_ui::version(ui, &self.brand, updater, hold);
                } else {
                    heyhand_ui::site(ui);
                }
            });
        });
    }

    fn layout(&mut self, ui: &mut egui::Ui, top_padding: i8) {
        let (computers, since, gesture) = {
            let activity = lock(&self.activity);
            (activity.computers(), activity.since, activity.gesture)
        };
        let controlled = !computers.is_empty();
        if !controlled {
            self.reveal = None;
            if matches!(self.panel, Some(Panel::Pair | Panel::Stop)) {
                self.panel = None;
            }
        } else {
            self.password = Default::default();
        }
        let edge = |top, bottom| egui::Frame::new().inner_margin(egui::Margin { left: 28, right: 28, top, bottom });
        egui::Panel::bottom("foot").frame(edge(6, 14)).show_separator_line(false).show(ui, |ui| self.foot(ui));
        // Keep the emergency controls visible at minimum height or with permission prompts.
        let missing = if self.server.is_ok() { heyhand_host::missing_permissions() } else { Vec::new() };
        let compact = ui.available_height() < 525. || !missing.is_empty();
        if compact {
            if let Ok(server) = self.server.clone() {
                egui::Panel::bottom("fixed-controls")
                    .frame(edge(8, 8))
                    .show_separator_line(false)
                    .show(ui, |ui| self.controls(ui, &server, controlled));
            }
        }
        egui::CentralPanel::default().frame(edge(if compact { 12 } else { 25 } - top_padding, 4)).show(ui, |ui| {
            heyhand_ui::column(ui, |ui, bottom| {
                ui.horizontal(|ui| {
                    self.brand.logo(ui, Some("Agent"));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.add(egui::Label::new(text(&self.name, Weight::Medium, 13.).color(MUTED)).truncate())
                            .on_hover_text(&self.name);
                        if ui.available_width() > 18. {
                            ui.add(self.brand.glyph(Icon::Laptop, 16., MUTED));
                        }
                    });
                });
                ui.add_space(if compact { 6. } else { 30. });
                self.status(ui, controlled, &missing);
                ui.add_space(if compact { 6. } else { 22. });
                match self.server.clone() {
                    Err(error) => self.failure(ui, error),
                    Ok(server) => {
                        if let Some(since) = since {
                            self.session(ui, &computers, since.elapsed(), gesture, server.paused());
                        } else {
                            self.pairing_details(ui, &server, false);
                        }
                        if !compact {
                            ui.add_space(18.);
                            self.controls(ui, &server, controlled);
                        }
                    }
                }
                ui.add_space(26.);
                self.activity(ui, bottom, controlled);
            });
        });
        self.panel(ui.ctx());
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        lock(&self.activity).ctx.get_or_insert_with(|| ctx.clone());
        // Closing the window would stop the agent, and whoever controls this
        // computer can reach the close button: minimize, and quit by the button.
        if ctx.input(|i| i.viewport().close_requested()) && !self.quitting {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(true));
        }
        let top_padding = self.brand.background(ui, frame);
        self.layout(ui, top_padding);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn connected(peer: &str) -> Event {
        Event::Connected { peer: peer.into() }
    }

    #[test]
    fn a_computer_with_two_connections_is_reported_once() {
        let mut activity = Activity::default();
        activity.on_event(connected("192.168.1.5:50000"));
        let since = activity.since.unwrap();
        activity.on_event(connected("192.168.1.5:50001"));
        activity.on_event(Event::Disconnected { peer: "192.168.1.5:50000".into() });
        assert_eq!(activity.since, Some(since));
        assert_eq!(activity.log.len(), 1, "still connected through the other one");
        activity.on_event(Event::Disconnected { peer: "192.168.1.5:50001".into() });
        assert!(activity.since.is_none());
        let lines: Vec<&str> = activity.log.iter().map(|l| l.text.as_str()).collect();
        assert_eq!(lines, ["192.168.1.5 connected", "192.168.1.5 disconnected"]);
    }

    #[test]
    fn looking_is_not_logged_but_acting_is() {
        let mut activity = Activity::default();
        let action = |summary: &str, watching| Event::Action {
            peer: "10.0.0.2:1".into(),
            what: String::new(),
            summary: summary.into(),
            watching,
            studying: false,
            pressing: false,
        };
        activity.on_event(connected("10.0.0.2:1"));
        activity.log.clear();
        activity.on_event(action("Look at the screen", true));
        assert!(!activity.gesture.active());
        activity.on_event(action("Press ctrl+s", false));
        assert!(activity.gesture.active());
        activity.on_event(Event::Disconnected { peer: "10.0.0.2:1".into() });
        assert!(!activity.gesture.active());
        assert_eq!(activity.log.len(), 2);
        assert_eq!(activity.log[0].text, "Press ctrl+s");
    }

    #[test]
    fn peers_lose_their_port() {
        assert_eq!(computer("192.168.1.5:50000"), "192.168.1.5");
        assert_eq!(computer("[fe80::1]:7890"), "fe80::1");
    }
}
