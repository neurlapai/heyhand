//! `heyhand-agent` is the agent as a desktop app, for the computer to be
//! controlled. Its window shows the pairing link to give to the app on the
//! other computer, who is connected and what they do, and can pause control.

// No console window on Windows: everything is said in the app's own window.
#![cfg_attr(windows, windows_subsystem = "windows")]

mod instance;
mod notice;
mod overlay;
mod password;

use eframe::egui;
use heyhand_host::{Config, Event, Server};
use heyhand_host::{Permission, PermissionKind};
use heyhand_ui::{
    caption, dialog, dialog_actions, primary, text, Brand, Gesture, Icon, Product, RowStyle, Weight, AMBER, CYAN,
    FAINT, GREEN, MUTED, RED, TEXT,
};
use overlay::Overlay;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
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
    /// The connections something acts through, each with what it is called
    /// if the other side said. A connection that only watches is not one.
    acting: Vec<(String, Option<String>)>,
    /// The ones that closed a moment ago, with when. They still count as
    /// control for [`LINGER`], so a controller that connects anew for each
    /// thing it does shows as one stay and not as a flicker.
    left: Vec<(String, Option<String>, Instant)>,
    /// When control began, while there is any.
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

    /// Who controls this computer now: each computer once, with what acts
    /// from it, such as `192.168.1.5 using Claude Code`. `None` while
    /// nothing does, also when computers are connected and only watch.
    fn controllers(&self) -> Option<String> {
        let mut seen: Vec<(&str, Option<&str>)> = Vec::new();
        let left = self.left.iter().map(|(peer, name, _)| (peer, name));
        for (peer, name) in self.acting.iter().map(|(peer, name)| (peer, name)).chain(left) {
            match seen.iter_mut().find(|(address, _)| *address == computer(peer)) {
                Some((_, known)) => *known = known.or(name.as_deref()),
                None => seen.push((computer(peer), name.as_deref())),
            }
        }
        let described: Vec<String> = seen
            .iter()
            .map(|(address, name)| match name {
                Some(name) => format!("{address} using {name}"),
                None => (*address).to_owned(),
            })
            .collect();
        Some(named(&described)).filter(|who| !who.is_empty())
    }

    /// Lets go of the controllers that closed [`LINGER`] or longer before `now`.
    fn expire(&mut self, now: Instant) {
        let was_controlled = self.controllers().is_some();
        let mut index = 0;
        while index < self.left.len() {
            if now.saturating_duration_since(self.left[index].2) < LINGER {
                index += 1;
                continue;
            }
            let (peer, name, _) = self.left.remove(index);
            let who = name.unwrap_or_else(|| computer(&peer).to_owned());
            self.note(format!("{who} no longer controls this computer"), false);
        }
        self.settle(was_controlled);
    }

    fn on_event(&mut self, event: Event) {
        let was_controlled = self.controllers().is_some();
        match event {
            // A controlling app holds several connections: report the computer once.
            Event::Connected { peer, controller } => {
                if !self.has(&peer) {
                    self.note(format!("{} connected", computer(&peer)), false);
                }
                // A connection that names who acts through it is control from its first moment.
                if let Some(name) = controller {
                    // The same one back within a moment never left.
                    let back = self
                        .left
                        .iter()
                        .position(|(p, n, _)| computer(p) == computer(&peer) && n.as_deref() == Some(name.as_str()));
                    match back {
                        Some(index) => drop(self.left.remove(index)),
                        None => self.note(format!("{name} took control from {}", computer(&peer)), false),
                    }
                    self.acting.push((peer.clone(), Some(name)));
                }
                self.peers.push(peer);
            }
            Event::Disconnected { peer } => {
                if let Some(index) = self.peers.iter().position(|p| *p == peer) {
                    self.peers.remove(index);
                }
                if let Some(index) = self.acting.iter().position(|(p, _)| *p == peer) {
                    let (_, name) = self.acting.remove(index);
                    self.left.push((peer.clone(), name, Instant::now()));
                }
                if !self.has(&peer) {
                    self.note(format!("{} disconnected", computer(&peer)), false);
                }
            }
            Event::Action { peer, summary, watching, studying, pressing, .. } => {
                // A screenshot the AI asked for is the AI at work, even if it only looks.
                if studying || !watching {
                    self.gesture.trigger();
                    self.acted = Some(Instant::now());
                    // A controller that does not say who acts still controls once it does.
                    if !self.acting.iter().any(|(p, _)| *p == peer) && self.peers.contains(&peer) {
                        self.left.retain(|(p, name, _)| computer(p) != computer(&peer) || name.is_some());
                        self.acting.push((peer, None));
                    }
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
        self.settle(was_controlled);
    }

    /// Brings the timer, the indicator and the window in line with who controls now.
    fn settle(&mut self, was_controlled: bool) {
        let who = self.controllers();
        if who.is_none() {
            self.since = None;
            self.gesture = Gesture::default();
        } else if !was_controlled {
            self.since = Some(Instant::now());
        }
        self.overlay.set_controllers(who.as_deref().unwrap_or_default());
        if let Some(ctx) = &self.ctx {
            // The screen itself now says that it is controlled: the window
            // gets out of the controller's way. Pressing the message brings it back.
            // Not in a Wayland session, which lets no program bring its own window back.
            let returns = !heyhand_host::asks_before_starting();
            if !was_controlled && who.is_some() && self.overlay.shows_message() && returns {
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

/// How long the screen keeps saying it is controlled after a controller's connection closes.
const LINGER: Duration = Duration::from_secs(5);

/// How long after a controller's last action the computer still counts as in use.
const IN_USE: Duration = Duration::from_secs(5 * 60);

fn lock(activity: &Mutex<Activity>) -> MutexGuard<'_, Activity> {
    activity.lock().unwrap_or_else(|e| e.into_inner())
}

fn start(activity: &Arc<Mutex<Activity>>) -> Result<Arc<Server>, String> {
    let events = activity.clone();
    let server = Server::start(Config::default(), move |event| {
        let closing = matches!(event, Event::Disconnected { .. });
        lock(&events).on_event(event);
        // Nothing else happens when the moment is over: come back for it.
        if closing && !lock(&events).left.is_empty() {
            let later = events.clone();
            std::thread::spawn(move || {
                std::thread::sleep(LINGER + Duration::from_millis(50));
                lock(&later).expire(Instant::now());
            });
        }
    })
    .map(Arc::new)
    .map_err(|error| format!("{error:#}"))?;
    // The message on the screen has a button of its own for pausing, and
    // pressing the rest of it brings this window back.
    let overlay = lock(activity).overlay.clone();
    let (pausing, paused, redraw, back) = (server.clone(), overlay.clone(), activity.clone(), activity.clone());
    let hidden = overlay.clone();
    server.around_plain_captures(move |before| hidden.conceal(before));
    let (safety, active) = (server.clone(), activity.clone());
    overlay.bind(&server, move || {
        let (safety, active) = (safety.clone(), active.clone());
        std::thread::spawn(move || {
            safety.release_inputs();
            let ctx = {
                let mut a = lock(&active);
                a.gesture = Gesture::default();
                a.note("Control interrupted locally".into(), false);
                a.ctx.clone()
            };
            if safety.pause_reason() == Some(heyhand_core::EMERGENCY) {
                bring_back(ctx.as_ref());
            } else if let Some(ctx) = ctx {
                ctx.request_repaint();
            }
        });
    });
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

/// How long the window gets to appear before the desktop is asked to share the screen.
const SHOWN: Duration = Duration::from_millis(600);

/// A server that is still starting, on a thread of its own.
type Opening = std::sync::mpsc::Receiver<Result<Arc<Server>, String>>;

/// Starts the server. Where the desktop first asks the person at this
/// computer, the answer is waited for away from the window, which would
/// otherwise stand still: the second value then delivers the server.
fn begin(activity: &Arc<Mutex<Activity>>) -> (Result<Arc<Server>, String>, Option<Opening>) {
    if !heyhand_host::asks_before_starting() {
        return (start(activity), None);
    }
    let (ready, opening) = std::sync::mpsc::channel();
    let activity = activity.clone();
    std::thread::spawn(move || {
        let _ = ready.send(start(&activity));
    });
    (Err(String::new()), Some(opening))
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
    let instance = match state_dir.as_deref().map(instance::Instance::claim) {
        Some(Ok(None)) => return,
        Some(Ok(Some(instance))) => Some(instance),
        Some(Err(error)) => {
            complain(&format!("Cannot open the Agent state folder.\n\n{error}"));
            return;
        }
        None => None,
    };
    let activity = Arc::new(Mutex::new(Activity::default()));
    let overlay = Overlay::start();
    lock(&activity).overlay = overlay.clone();
    // Where the desktop first asks, the server starts once the window is up:
    // the question then opens in front of the window, not behind it.
    let asks = heyhand_host::asks_before_starting();
    let (server, opening) = if asks { (Err(String::new()), None) } else { begin(&activity) };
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
                _instance: instance.map(|i| i.watch(cc.egui_ctx.clone())),
                brand: Brand::install(&cc.egui_ctx, Product::Agent),
                panel: None,
                name: heyhand_host::computer_name(),
                updater,
                server,
                opening,
                unasked: asks,
                sharing: Arc::default(),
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
    _instance: Option<Arc<instance::Instance>>,
    name: String,
    panel: Option<Panel>,
    brand: Brand,
    /// Looks for newer versions. `None` if the agent has no folder of its own to keep the choice in.
    updater: Option<heyhand_update::Updater>,
    /// The running server, or why it could not start.
    server: Result<Arc<Server>, String>,
    /// The server on its way, while the desktop asks whether to allow it.
    opening: Option<Opening>,
    /// The desktop has yet to be asked, which waits for this window to show.
    unasked: bool,
    /// Whether the desktop is being asked for the screen again.
    sharing: Arc<AtomicBool>,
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

/// Show just the permissions still needed. Each row opens the matching pane.
fn permissions(ui: &mut egui::Ui, brand: &Brand, missing: &[Permission]) {
    if missing.is_empty() {
        return;
    }
    for permission in missing {
        let (icon, title) = match permission.kind {
            PermissionKind::Screen => (Icon::Monitor, "View the screen"),
            PermissionKind::Input => (Icon::Keyboard, "Use the mouse and keyboard"),
        };
        let mut label = egui::text::LayoutJob::default();
        label.append(
            &format!("{title}\n"),
            0.,
            egui::TextFormat::simple(egui::FontId::new(14., Weight::SemiBold.family()), TEXT),
        );
        label.append(
            permission.list,
            0.,
            egui::TextFormat::simple(egui::FontId::new(12., Weight::Medium.family()), MUTED),
        );
        let button = egui::Button::new((brand.glyph(icon, 20., MUTED), egui::WidgetText::from(label)))
            .right_text((text("Open", Weight::SemiBold, 13.).color(CYAN), brand.glyph(Icon::External, 15., CYAN)))
            .frame_when_inactive(false)
            .gap(9.)
            .wrap();
        let row = ui.add_sized([ui.available_width(), 50.], button).on_hover_cursor(egui::CursorIcon::PointingHand);
        row.widget_info(|| {
            egui::WidgetInfo::labeled(
                egui::Role::Button,
                true,
                format!("Open {} to {}", permission.list, permission.purpose),
            )
        });
        if row.clicked() {
            let _ = std::process::Command::new("open").arg(permission.link).spawn();
        }
    }
    ui.collapsing(text("Need help?", Weight::SemiBold, 13.).color(MUTED), |ui| {
        let help = "If Heyhand Agent isn’t listed, click + to add it. If you’ve already enabled access, \
                    quit and reopen the agent.";
        ui.add(egui::Label::new(text(help, Weight::Medium, 13.).color(MUTED)).wrap());
        if ui.add(brand.action(Icon::Refresh, "Request permissions again")).clicked() {
            heyhand_host::ask_for_permissions();
        }
    });
}

impl App {
    /// `connected` says whether a paired computer is connected, `who` what controls this one.
    fn status(&self, ui: &mut egui::Ui, connected: &[String], who: Option<&str>, missing: &[Permission]) {
        let controlled = !connected.is_empty();
        let words;
        let (color, title, detail) = match &self.server {
            Err(_) if self.opening.is_some() || self.unasked => (
                AMBER,
                "Waiting for you to allow it",
                "Your desktop is asking whether to share the screen. Choose the screen, allow remote \
                 interaction and press Share.",
            ),
            Err(_) => (RED, "Agent unavailable", "Nobody can connect to this computer."),
            Ok(server) if server.stopped().is_some() => (
                AMBER,
                "Screen sharing stopped",
                "Sharing was stopped on this computer, so nobody can see or control it until you share again.",
            ),
            Ok(server) if server.pause_reason() == Some(heyhand_core::EMERGENCY) => {
                (RED, "Emergency stop", "Control stopped. Resume here first, then approve a new AI request in Heyhand.")
            }
            Ok(server) if server.pause_reason() == Some(heyhand_core::TAKEN_OVER) => (
                AMBER,
                "You have control",
                "Local activity detected. AI input and screenshots are paused until you resume.",
            ),
            Ok(server) if server.paused() => {
                (AMBER, "Control paused", "No one can control this computer or pair with it until you resume.")
            }
            Ok(_) if !missing.is_empty() => (
                AMBER,
                "Permissions needed",
                if controlled {
                    "Turn on Heyhand Agent in Privacy & Security."
                } else {
                    "Turn on Heyhand Agent in Privacy & Security to see your pairing details."
                },
            ),
            #[cfg(windows)]
            Ok(_) if heyhand_host::windows_protected() => (AMBER, "Waiting for Windows", heyhand_core::PROTECTED),
            Ok(server) if server.private_login() => (
                CYAN,
                "Private sign-in",
                "Only the person signing in can use the private screen. Other connections are blocked.",
            ),
            Ok(server) if who.is_some() => {
                words = format!("{} · Agent limit: {}", who.unwrap_or_default(), server.limit().label());
                (GREEN, "Control active", words.as_str())
            }
            Ok(_) if controlled => {
                words = format!(
                    "{} can see your screen. Nothing uses your mouse or keyboard until an AI is let on from there.",
                    named(connected)
                );
                (CYAN, "Connected", words.as_str())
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
        #[cfg(windows)]
        if !controlled && self.server.is_ok() {
            ui.label(text("Keep Windows unlocked. If Windows Firewall asks, allow access on your trusted private network. Respond to UAC prompts on this PC.",Weight::Medium,13.).color(MUTED));
        }
        if self.server.is_ok() {
            permissions(ui, &self.brand, missing);
        }
        if who.is_some() {
            ui.label(
                text(
                    if self.overlay.global() {
                        format!("F{} to stop · Local input pauses control", self.overlay.shortcut())
                    } else {
                        "Global shortcut unavailable · Use Emergency stop here".to_owned()
                    },
                    Weight::Medium,
                    13.,
                )
                .color(AMBER),
            );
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

    /// Offers to share the screen again after the desktop's own switch stopped it.
    fn share_again(&mut self, ui: &mut egui::Ui, server: &Arc<Server>) {
        let asking = self.sharing.load(Ordering::Relaxed);
        if ui
            .add_enabled(!asking, primary(if asking { "Waiting for you to allow it" } else { "Share again" }))
            .clicked()
        {
            self.sharing.store(true, Ordering::Relaxed);
            let (server, sharing, activity, ctx) =
                (server.clone(), self.sharing.clone(), self.activity.clone(), ui.ctx().clone());
            std::thread::spawn(move || {
                let note = match server.share_again() {
                    Ok(()) => "Screen shared again".to_owned(),
                    Err(error) => format!("Could not share the screen: {error:#}"),
                };
                lock(&activity).note(note, false);
                sharing.store(false, Ordering::Relaxed);
                ctx.request_repaint();
            });
        }
        // The desktop's switch is noticed a moment after it is used.
        ui.ctx().request_repaint_after(Duration::from_secs(1));
    }

    fn failure(&mut self, ui: &mut egui::Ui, error: String) {
        ui.add(egui::Label::new(egui::RichText::new(error).color(RED)).wrap());
        ui.add_space(4.0);
        if ui.add(primary("Try again")).clicked() {
            (self.server, self.opening) = begin(&self.activity);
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

    /// The computers that are connected, while none of them controls this one.
    fn standby(&self, ui: &mut egui::Ui, computers: &[String], paused: bool) {
        caption(ui, if computers.len() > 1 { "Connected computers" } else { "Connected computer" });
        ui.horizontal(|ui| {
            ui.add(self.brand.glyph(Icon::Monitor, 20., MUTED));
            ui.add(egui::Label::new(text(named(computers), Weight::SemiBold, 19.)).truncate())
                .on_hover_text(computers.join("\n"));
        });
        let words =
            if paused { "Remote input is blocked." } else { "Standing by · no AI is controlling this computer" };
        ui.label(text(words, Weight::Medium, 13.).color(FAINT));
    }

    fn session(&self, ui: &mut egui::Ui, who: &str, elapsed: Duration, gesture: Gesture, paused: bool) {
        caption(ui, "Controlled by");
        ui.horizontal(|ui| {
            ui.add(self.brand.glyph(Icon::Monitor, 20., MUTED));
            ui.add(egui::Label::new(text(who, Weight::SemiBold, 19.)).truncate()).on_hover_text(who);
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
            .on_hover_text("Keep this private. Pairing grants access up to this computer’s limit.")
            .clicked()
        {
            ui.ctx().copy_text(server.pairing_url());
            self.copied = Some(("link", Instant::now()));
            ui.ctx().request_repaint_after(COPIED_NOTE);
        }
    }

    fn controls(&mut self, ui: &mut egui::Ui, server: &Server, controlled: bool, show_pairing: bool) {
        let paused = server.paused();
        let toggle = ui
            .horizontal(|ui| {
                let width = ui.available_width() - ui.spacing().item_spacing.x;
                if controlled {
                    let (icon, label) =
                        if paused { (Icon::Play, "Resume agent") } else { (Icon::Pause, "Pause agent") };
                    let toggle = ui.add_sized([width * 0.5, 46.], self.brand.action(icon, label)).clicked();
                    let stop = egui::Button::image_and_text(self.brand.glyph(Icon::Power, 16., RED), "Emergency stop")
                        .corner_radius(24);
                    if ui.add_sized([width * 0.5, 46.], stop).clicked() {
                        server.interrupt(true);
                        self.overlay.set_paused(true);
                        server.release_inputs();
                    }
                    toggle
                } else if paused {
                    ui.add_sized([ui.available_width(), 46.], self.brand.action(Icon::Play, "Allow control")).clicked()
                } else if !show_pairing {
                    ui.add_sized([ui.available_width(), 46.], self.brand.action(Icon::Pause, "Pause control")).clicked()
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

    fn panel(&mut self, ctx: &egui::Context, show_pairing: bool) {
        let Some(panel) = self.panel else { return };
        let controlled = !lock(&self.activity).peers.is_empty();
        let closed = dialog(ctx, "agent-panel", 306., |ui| {
            let title = match panel {
                Panel::Settings => "Settings",
                Panel::Stop => "Stop control?",
                Panel::Forget => "Forget all computers?",
                Panel::Pair => "Pair another computer",
            };
            self.brand.dialog_title(ui, title);
            match panel {
                Panel::Settings => {
                    if let Ok(server) = &self.server {
                        let editable = !controlled || server.paused();
                        ui.label(text("Maximum access on this computer", Weight::SemiBold, 14.));
                        ui.add_enabled_ui(editable, |ui| {
                            let mut level = server.limit();
                            for choice in heyhand_core::Level::ALL {
                                ui.radio_value(&mut level, choice, choice.label());
                            }
                            if level != server.limit() {
                                if let Err(error) = server.set_limit(level) {
                                    lock(&self.activity).note(error.to_string(), true);
                                }
                            }
                            ui.label("Emergency stop key");
                            ui.horizontal(|ui| {
                                let mut key = self.overlay.shortcut();
                                for n in 6..=8 {
                                    ui.radio_value(&mut key, n, format!("F{n}"));
                                }
                                if key != self.overlay.shortcut() {
                                    self.overlay.set_key(key);
                                    if heyhand_host::default_state_dir().ok().is_none_or(|dir| {
                                        std::fs::write(dir.join("stop-key"), key.to_string()).is_err()
                                    }) {
                                        lock(&self.activity).note("Shortcut changed for this run only".into(), true);
                                    }
                                }
                            });
                        });
                        if !editable {
                            ui.label("Pause control to change access or the shortcut.");
                        }
                    }
                    if let Some(server) = self.server.as_ref().ok().filter(|_| show_pairing) {
                        self.password.show(ui, &self.brand, server, controlled);
                        ui.add_space(2.);
                    }
                    ui.spacing_mut().item_spacing.y = 3.;
                    if show_pairing
                        && controlled
                        && self.brand.menu_row(ui, Icon::Plus, "Pair another computer", RowStyle::Navigate).clicked()
                    {
                        self.panel = Some(Panel::Pair);
                    }
                    self.brand.website(ui);
                    if self.server.is_ok()
                        && self.brand.menu_row(ui, Icon::Trash, "Forget all computers", RowStyle::Danger).clicked()
                    {
                        self.panel = Some(Panel::Forget);
                    }
                    if self.brand.menu_row(ui, Icon::Power, "Quit agent", RowStyle::Danger).clicked() {
                        if controlled {
                            self.panel = Some(Panel::Stop);
                        } else {
                            self.quit(ctx);
                        }
                    }
                }
                Panel::Pair => {
                    if let Ok(server) = self.server.clone() {
                        self.pairing_details(ui, &server, controlled);
                        self.copy_link(ui, &server, ui.available_width());
                    }
                }
                Panel::Stop => {
                    ui.label("Quit the agent to end all sessions. Paired computers can reconnect when you reopen it.");
                    if dialog_actions(ui, "Quit agent", true) {
                        self.quit(ctx);
                    }
                }
                Panel::Forget => {
                    ui.label("End all sessions and replace the pairing link. Your saved password will still work.");
                    if dialog_actions(ui, "Forget all", true) {
                        if let Ok(server) = &self.server {
                            let (message, failed) = match server.forget_controllers() {
                                Ok(()) => ("All computers forgotten".to_owned(), false),
                                Err(error) => (format!("Could not forget computers: {error:#}"), true),
                            };
                            lock(&self.activity).note(message, failed);
                        }
                        ui.close();
                    }
                }
            }
        });
        if closed {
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
        let (computers, who, since, gesture) = {
            let activity = lock(&self.activity);
            (activity.computers(), activity.controllers(), activity.since, activity.gesture)
        };
        let controlled = !computers.is_empty();
        if let Ok(server) = &self.server {
            let key = match self.overlay.shortcut() {
                6 => egui::Key::F6,
                7 => egui::Key::F7,
                _ => egui::Key::F8,
            };
            if controlled && ui.input(|i| i.key_pressed(key)) {
                server.interrupt(true);
                server.release_inputs();
            }
            self.overlay.set_paused(server.paused());
        }
        if self.unasked {
            if self.started.elapsed() >= SHOWN {
                self.unasked = false;
                (self.server, self.opening) = begin(&self.activity);
            }
            ui.ctx().request_repaint_after(Duration::from_millis(100));
        }
        if let Some(opening) = &self.opening {
            match opening.try_recv() {
                Ok(server) => {
                    if server.is_ok() {
                        lock(&self.activity).note("Agent started".into(), false);
                    }
                    (self.server, self.opening) = (server, None);
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => ui.ctx().request_repaint_after(Duration::from_millis(250)),
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    (self.server, self.opening) = (Err("the agent stopped while starting".into()), None);
                }
            }
        }
        if self.server.is_ok() && heyhand_host::asks_before_starting() {
            // The desktop can stop the sharing at any time: notice it without being touched.
            ui.ctx().request_repaint_after(Duration::from_secs(2));
        }
        // Use one permission snapshot for the main view, footer and any open dialog.
        let missing = if self.server.is_ok() { heyhand_host::missing_permissions() } else { Vec::new() };
        let show_pairing = self.server.is_ok() && missing.is_empty();
        if cfg!(any(target_os = "macos", windows)) && self.server.is_ok() {
            // Notice a grant or revocation even while the window is idle.
            ui.ctx().request_repaint_after(Duration::from_secs(2));
        }
        if !controlled || !show_pairing {
            self.reveal = None;
            if matches!(self.panel, Some(Panel::Pair)) {
                self.panel = None;
            }
        }
        if !controlled && matches!(self.panel, Some(Panel::Stop)) {
            self.panel = None;
        }
        if controlled || !show_pairing {
            self.password = Default::default();
        }
        if !show_pairing {
            self.copied = None;
        }
        let edge = |top, bottom| egui::Frame::new().inner_margin(egui::Margin { left: 28, right: 28, top, bottom });
        egui::Panel::bottom("foot").frame(edge(6, 14)).show_separator_line(false).show(ui, |ui| self.foot(ui));
        // Keep the emergency controls visible at minimum height or with permission prompts.
        let compact = ui.available_height() < 525. || !missing.is_empty();
        if compact {
            if let Ok(server) = self.server.clone() {
                egui::Panel::bottom("fixed-controls")
                    .frame(edge(8, 8))
                    .show_separator_line(false)
                    .show(ui, |ui| self.controls(ui, &server, controlled, show_pairing));
            }
        }
        // Leave a gutter between the floating scroll bar and the right edge of the controls.
        let mut frame = edge(if compact { 12 } else { 25 } - top_padding, 4);
        frame.inner_margin.right = 14;
        egui::CentralPanel::default().frame(frame).show(ui, |ui| {
            heyhand_ui::column(ui, |ui, bottom| {
                ui.set_max_width(ui.available_width() - 14.);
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
                self.status(ui, &computers, who.as_deref(), &missing);
                ui.add_space(if compact { 6. } else { 22. });
                match self.server.clone() {
                    Err(_) if self.opening.is_some() || self.unasked => {}
                    Ok(server) if server.stopped().is_some() => self.share_again(ui, &server),
                    Err(error) => self.failure(ui, error),
                    Ok(server) => {
                        if let (Some(since), Some(who)) = (since, &who) {
                            self.session(ui, who, since.elapsed(), gesture, server.paused());
                        } else if controlled {
                            self.standby(ui, &computers, server.paused());
                        } else if show_pairing {
                            self.pairing_details(ui, &server, false);
                        }
                        if !compact {
                            ui.add_space(18.);
                            self.controls(ui, &server, controlled, show_pairing);
                        }
                    }
                }
                ui.add_space(26.);
                self.activity(ui, bottom, controlled);
            });
        });
        self.panel(ui.ctx(), show_pairing);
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

    #[test]
    fn permission_rows_fit_the_smallest_window_and_clear_when_granted() {
        let ctx = egui::Context::default();
        let brand = Brand::install(&ctx, Product::Agent);
        let required = [
            Permission {
                kind: PermissionKind::Screen,
                purpose: "see the screen",
                list: "Screen & System Audio Recording",
                link: "",
            },
            Permission {
                kind: PermissionKind::Input,
                purpose: "use the mouse and keyboard",
                list: "System & App Protection Override",
                link: "",
            },
        ];
        let width = 380. - 2. * 28.;
        for missing in [&required[..], &required[1..], &required[0..1], &required[0..0]] {
            let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
                ui.set_width(width);
                permissions(ui, &brand, missing);
                assert!(ui.min_rect().width() <= width);
                assert!(ui.min_rect().height() < 170.);
            });
            output.textures_delta.clear();
            let mut labels = String::new();
            for item in output.shapes {
                if let egui::Shape::Text(shape) = item.shape {
                    labels.push_str(shape.galley.text());
                }
            }
            assert_eq!(labels.matches("Open").count(), missing.len());
            for permission in &required {
                assert_eq!(labels.contains(permission.list), missing.iter().any(|p| p.list == permission.list));
            }
            assert_eq!(labels.contains("Need help?"), !missing.is_empty());
        }
    }

    fn connected(peer: &str) -> Event {
        Event::Connected { peer: peer.into(), controller: None }
    }

    #[test]
    fn a_connected_computer_controls_only_once_something_acts_from_it() {
        let mut activity = Activity::default();
        // The connection that mirrors the screen: connected, and nothing more.
        activity.on_event(connected("192.168.1.5:50000"));
        assert_eq!(activity.computers(), ["192.168.1.5"]);
        assert!(activity.controllers().is_none() && activity.since.is_none());
        // The one an AI was let onto says so.
        activity
            .on_event(Event::Connected { peer: "192.168.1.5:50001".into(), controller: Some("Claude Code".into()) });
        assert_eq!(activity.controllers().as_deref(), Some("192.168.1.5 using Claude Code"));
        let since = activity.since.unwrap();
        activity.on_event(Event::Disconnected { peer: "192.168.1.5:50001".into() });
        // The screen says so a moment longer, in case it comes straight back.
        assert_eq!(activity.controllers().as_deref(), Some("192.168.1.5 using Claude Code"));
        activity.expire(Instant::now() + LINGER);
        assert!(activity.controllers().is_none() && activity.since.is_none());
        assert_eq!(activity.computers(), ["192.168.1.5"], "still connected through the other one");
        activity.on_event(Event::Connected { peer: "192.168.1.5:50002".into(), controller: Some("Codex".into()) });
        assert!(activity.since.unwrap() >= since);
        activity.on_event(Event::Disconnected { peer: "192.168.1.5:50002".into() });
        activity.expire(Instant::now() + LINGER);
        activity.on_event(Event::Disconnected { peer: "192.168.1.5:50000".into() });
        let lines: Vec<&str> = activity.log.iter().map(|l| l.text.as_str()).collect();
        assert_eq!(
            lines,
            [
                "192.168.1.5 connected",
                "Claude Code took control from 192.168.1.5",
                "Claude Code no longer controls this computer",
                "Codex took control from 192.168.1.5",
                "Codex no longer controls this computer",
                "192.168.1.5 disconnected"
            ]
        );
    }

    #[test]
    fn a_controller_that_connects_anew_for_each_thing_stays_one_controller() {
        let mut activity = Activity::default();
        let command = |port: u16| Event::Connected {
            peer: format!("192.168.1.5:{port}"),
            controller: Some("heyhand-cli".into()),
        };
        activity.on_event(command(50000));
        let since = activity.since.unwrap();
        for port in 50000..50003 {
            activity.on_event(Event::Disconnected { peer: format!("192.168.1.5:{port}") });
            assert_eq!(activity.controllers().as_deref(), Some("192.168.1.5 using heyhand-cli"));
            // Not long enough ago to count as gone.
            activity.expire(Instant::now());
            assert!(activity.controllers().is_some());
            activity.on_event(command(port + 1));
            assert_eq!(activity.since, Some(since), "one stay, timed from its start");
        }
        activity.on_event(Event::Disconnected { peer: "192.168.1.5:50003".into() });
        activity.expire(Instant::now() + LINGER);
        assert!(activity.controllers().is_none() && activity.since.is_none());
        let said = |text: &str| activity.log.iter().filter(|line| line.text == text).count();
        assert_eq!(said("heyhand-cli took control from 192.168.1.5"), 1);
        assert_eq!(said("heyhand-cli no longer controls this computer"), 1);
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
        assert!(!activity.gesture.active() && activity.controllers().is_none());
        // A controller that does not say who acts controls from its first action.
        activity.on_event(action("Press ctrl+s", false));
        assert!(activity.gesture.active());
        assert_eq!(activity.controllers().as_deref(), Some("10.0.0.2"));
        activity.on_event(Event::Disconnected { peer: "10.0.0.2:1".into() });
        activity.expire(Instant::now() + LINGER);
        assert!(!activity.gesture.active() && activity.controllers().is_none());
        assert_eq!(activity.log.len(), 3);
        assert_eq!(activity.log[0].text, "Press ctrl+s");
    }

    #[test]
    fn peers_lose_their_port() {
        assert_eq!(computer("192.168.1.5:50000"), "192.168.1.5");
        assert_eq!(computer("[fe80::1]:7890"), "fe80::1");
    }
}
