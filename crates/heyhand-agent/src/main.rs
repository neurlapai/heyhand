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
    caption, card, chip, primary, quiet, text, Brand, Product, Weight, AMBER, CYAN, FAINT, GREEN, INK, MUTED, RED,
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
                if studying {
                    self.acted = Some(Instant::now());
                }
                if pressing {
                    self.overlay.pressed();
                }
                // The other side looks at the screen many times a second.
                if !watching {
                    self.acted = Some(Instant::now());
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
            // The window is taken out of the lock first: see `bring_back`.
            let ctx = lock(&redraw).ctx.clone();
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
    let mut viewport = egui::ViewportBuilder::default()
        .with_title(TITLE)
        .with_app_id("heyhand-agent")
        .with_inner_size([440.0, 720.0])
        .with_min_inner_size([380.0, 460.0]);
    if let Some(icon) = heyhand_ui::icon(Product::Agent) {
        viewport = viewport.with_icon(icon);
    }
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
                brand: Brand::install(&cc.egui_ctx),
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

struct App {
    brand: Brand,
    /// Looks for newer versions. `None` if the agent has no folder of its own to keep the choice in.
    updater: Option<heyhand_update::Updater>,
    /// The running server, or why it could not start.
    server: Result<Arc<Server>, String>,
    activity: Arc<Mutex<Activity>>,
    overlay: Overlay,
    started: Instant,
    /// When the pairing link was last copied.
    copied: Option<Instant>,
    /// Until when the code is uncovered while someone is connected.
    reveal: Option<Instant>,
    password: password::PasswordPanel,
    quitting: bool,
}

impl App {
    fn status(&self, ui: &mut egui::Ui) {
        let computers = lock(&self.activity).computers();
        let (color, title, detail) = match &self.server {
            Err(_) => (RED, "The agent is not running", "Nobody can connect to this computer.".to_owned()),
            Ok(server) if server.paused() => {
                (AMBER, "Control is paused", "Nobody can control this computer until you resume.".to_owned())
            }
            Ok(_) if !heyhand_host::missing_permissions().is_empty() => (
                AMBER,
                "This Mac has to allow the agent",
                "Until then nobody can use this computer through it.".to_owned(),
            ),
            Ok(_) if computers.is_empty() => {
                (CYAN, "Ready to connect", "Waiting for Heyhand on the computer that has the AI.".to_owned())
            }
            Ok(_) => (GREEN, "This computer is being controlled", format!("From {}", computers.join(", "))),
        };
        card(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 12.0;
                heyhand_ui::dot(ui, color, 6.0);
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 3.0;
                    ui.label(text(title, Weight::Bold, 17.0));
                    ui.add(egui::Label::new(egui::RichText::new(detail).size(13.0).color(MUTED)).wrap());
                });
            });
            if self.server.is_ok() {
                self.permissions(ui);
            }
            if !computers.is_empty() {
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
        });
    }

    /// What macOS has not allowed yet, with the way to allow it.
    fn permissions(&self, ui: &mut egui::Ui) {
        let missing = heyhand_host::missing_permissions();
        if missing.is_empty() {
            return;
        }
        ui.add_space(6.0);
        ui.separator();
        for permission in &missing {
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
        card(ui, |ui| {
            ui.add(egui::Label::new(egui::RichText::new(error).color(RED)).wrap());
            ui.add_space(4.0);
            if ui.add(primary("Try again")).clicked() {
                self.server = start(&self.activity);
            }
        });
    }

    fn pairing(&mut self, ui: &mut egui::Ui) {
        let Ok(server) = &self.server else { return };
        let controlled = !lock(&self.activity).peers.is_empty();
        card(ui, |ui| {
            ui.label(
                egui::RichText::new("Enter these in Heyhand on the computer that has the AI.").size(13.0).color(MUTED),
            );
            ui.add_space(6.0);
            caption(ui, "ADDRESS");
            let port = match server.listen.port() {
                heyhand_core::DEFAULT_PORT => String::new(),
                port => format!(":{port}"),
            };
            ui.label(text(format!("{}{port}", server.host), Weight::Bold, 26.0));
            ui.add_space(8.0);
            caption(ui, "ONE-TIME CODE");
            ui.horizontal(|ui| {
                let shown = self.reveal.is_some_and(|until| Instant::now() < until);
                // Whoever controls this computer sees this window: once someone
                // is connected, the code for the next one stays covered.
                if let Some(left) = server.pairing_locked() {
                    let minutes = left.as_secs().div_ceil(60);
                    chip(ui, AMBER, &format!("Locked for {minutes} min after wrong tries"));
                    ui.ctx().request_repaint_after(Duration::from_secs(5));
                } else if controlled && !shown {
                    ui.label(text("••••  ••••", Weight::ExtraBold, 32.0).color(FAINT));
                    ui.add_space(6.0);
                    if ui.button("Show").clicked() {
                        self.reveal = Some(Instant::now() + REVEAL);
                    }
                } else {
                    // The two groups a little apart, as they are read out.
                    let code = heyhand_core::code::display(&server.code()).replace(' ', "  ");
                    ui.label(text(code, Weight::ExtraBold, 32.0).color(CYAN));
                    if shown {
                        ui.ctx().request_repaint_after(Duration::from_secs(1));
                    }
                }
            });
            ui.add_space(4.0);
            ui.add(
                egui::Label::new(
                    egui::RichText::new(
                        "The code works once and then changes. A computer that has connected needs no code again.",
                    )
                    .size(12.0)
                    .color(FAINT),
                )
                .wrap(),
            );
            ui.add_space(8.0);
            self.password.show(ui, server, controlled);
        });
        let paused = server.paused();
        ui.columns(2, |columns| {
            let pause = if paused { primary("Resume control") } else { egui::Button::new("Pause control") };
            if columns[0].add_sized([columns[0].available_width(), 38.0], pause).clicked() {
                server.set_paused(!paused);
                self.overlay.set_paused(!paused);
            }
            // The link is a password that does not change, and this window is
            // on the screen the other side sees: copied, never shown.
            let copied = self.copied.map(|at| at.elapsed()).filter(|age| *age < COPIED_NOTE);
            let label = if copied.is_some() { "Copied" } else { "Copy pairing link" };
            let copy = columns[1].add_sized([columns[1].available_width(), 38.0], egui::Button::new(label));
            if copy.on_hover_text("For connecting without a code. Treat it like a password.").clicked() {
                columns[1].ctx().copy_text(server.pairing_url());
                self.copied = Some(Instant::now());
            }
            if let Some(age) = copied {
                columns[1].ctx().request_repaint_after(COPIED_NOTE - age);
            }
        });
    }

    fn activity(&self, ui: &mut egui::Ui, bottom: f32) {
        card(ui, |ui| {
            caption(ui, "ACTIVITY");
            let activity = lock(&self.activity);
            if activity.log.is_empty() {
                ui.label(egui::RichText::new("Nothing yet.").size(13.0).color(FAINT));
            }
            let height = heyhand_ui::log_height(ui, bottom);
            egui::ScrollArea::vertical().stick_to_bottom(true).auto_shrink(false).max_height(height).show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 6.0;
                for line in &activity.log {
                    let seconds = line.at.duration_since(self.started).as_secs();
                    let stamp = format!("{:02}:{:02}:{:02}", seconds / 3600, seconds / 60 % 60, seconds % 60);
                    heyhand_ui::log_line(ui, &stamp, &line.text, line.failed);
                }
            });
        });
    }

    fn foot(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            // Ends every computer's access: each needs the code again.
            if let Ok(server) = &self.server {
                if ui
                    .add(quiet("Forget all computers"))
                    .on_hover_text("Every computer needs the code to connect again.")
                    .clicked()
                {
                    let note = match server.forget_controllers() {
                        Ok(()) => ("Forgot all computers: each needs the code to connect again".to_owned(), false),
                        Err(error) => (format!("Could not forget the computers: {error:#}"), true),
                    };
                    lock(&self.activity).note(note.0, note.1);
                }
            }
            if ui.add(quiet("Quit agent")).on_hover_text("The close button only minimizes this window.").clicked() {
                self.quitting = true;
                ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                heyhand_ui::site(ui);
                if let Some(updater) = &self.updater {
                    heyhand_ui::version(ui, updater);
                }
            });
        });
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        lock(&self.activity).ctx.get_or_insert_with(|| ctx.clone());
        // Closing the window would stop the agent, and whoever controls this
        // computer can reach the close button: minimize, and quit by the button.
        if ctx.input(|i| i.viewport().close_requested()) && !self.quitting {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(true));
        }
        let edge =
            |top, bottom| egui::Frame::new().fill(INK).inner_margin(egui::Margin { left: 18, right: 18, top, bottom });
        egui::Panel::bottom("foot").frame(edge(8, 14)).show_separator_line(false).show(ui, |ui| self.foot(ui));
        egui::CentralPanel::default().frame(edge(18, 4)).show(ui, |ui| {
            heyhand_ui::column(ui, |ui, bottom| {
                ui.spacing_mut().item_spacing.y = 12.0;
                ui.horizontal(|ui| {
                    self.brand.logo(ui, Some("Agent"));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), heyhand_ui::by_neurlap);
                });
                ui.add_space(2.0);
                self.status(ui);
                if let Some(updater) = &self.updater {
                    let in_use = lock(&self.activity).in_use();
                    let hold = in_use
                        .then_some("It can be installed once this computer has been left alone for a few minutes.");
                    heyhand_ui::update_notice(ui, updater, hold);
                }
                match self.server.as_ref().err().cloned() {
                    Some(error) => self.failure(ui, error),
                    None => self.pairing(ui),
                }
                self.activity(ui, bottom);
            });
        });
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
        activity.on_event(connected("192.168.1.5:50001"));
        activity.on_event(Event::Disconnected { peer: "192.168.1.5:50000".into() });
        assert_eq!(activity.log.len(), 1, "still connected through the other one");
        activity.on_event(Event::Disconnected { peer: "192.168.1.5:50001".into() });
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
        activity.on_event(action("Look at the screen", true));
        activity.on_event(action("Press ctrl+s", false));
        assert_eq!(activity.log.len(), 1);
        assert_eq!(activity.log[0].text, "Press ctrl+s");
    }

    #[test]
    fn peers_lose_their_port() {
        assert_eq!(computer("192.168.1.5:50000"), "192.168.1.5");
        assert_eq!(computer("[fe80::1]:7890"), "fe80::1");
    }
}
