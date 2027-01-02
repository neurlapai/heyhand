//! The link to the remote computer: one connection that carries the AI's
//! actions and one that streams the mirror, plus the state the window shows.

use crate::login::{Purpose, SignIn};
use crate::notifications::{Notice, Waker};
use anyhow::{anyhow, Result};
use heyhand_cli::computer::{Computer, Output};
use heyhand_core::client::Connection;
use heyhand_core::pairing::Pairing;
use heyhand_core::{ImageFormat, Level};
use serde_json::Value;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// Longest side of a screenshot the AI receives.
const AI_EDGE: u32 = 1366;
/// Longest side of a mirror frame.
const MIRROR_EDGE: u32 = 1600;
const MIRROR_INTERVAL: Duration = Duration::from_millis(100);
const MAX_RETRY: Duration = Duration::from_secs(8);
const NEED_SCREEN: &str =
    "Take a fresh full `screenshot` before continuing. Check the result of any interrupted action before trying again.";
const LOG_LINES: usize = 500;

#[derive(Debug, Clone, PartialEq)]
pub enum Status {
    Disconnected,
    Connecting,
    Connected {
        /// What the remote computer calls itself; empty if its agent does not say.
        name: String,
        width: u32,
        height: u32,
        limit: Level,
        controls: bool,
    },
    /// The connection failed or dropped; the session keeps trying.
    Retrying(String),
    RemotePaused,
    LocalActivity,
    Protected,
    Emergency,
    Private,
}

impl Status {
    pub fn limit(&self) -> Level {
        match self {
            Self::Connected { limit, .. } => *limit,
            _ => Level::Full,
        }
    }
    pub fn blocked(&self) -> Option<&'static str> {
        match self {
            Self::RemotePaused => Some(heyhand_core::CONTROL_PAUSED),
            Self::LocalActivity => Some(heyhand_core::TAKEN_OVER),
            Self::Protected => Some(heyhand_core::PROTECTED),
            Self::Emergency => Some(heyhand_core::EMERGENCY),
            Self::Private => Some(heyhand_core::PRIVATE),
            _ => None,
        }
    }
    fn from_error(message: &str) -> Option<Self> {
        match message {
            heyhand_core::CONTROL_PAUSED => Some(Self::RemotePaused),
            heyhand_core::TAKEN_OVER => Some(Self::LocalActivity),
            heyhand_core::PROTECTED => Some(Self::Protected),
            heyhand_core::EMERGENCY => Some(Self::Emergency),
            heyhand_core::PRIVATE | "Private sign-in in progress. Wait for the user to finish in Heyhand." => {
                Some(Self::Private)
            }
            _ => None,
        }
    }
}

pub struct Frame {
    pub width: usize,
    pub height: usize,
    pub rgb: Vec<u8>,
    /// Where the remote pointer is, as a fraction of the display.
    pub pointer: Option<(f32, f32)>,
    /// Goes up with every frame, so the window knows when to redraw.
    pub seq: u64,
}

pub struct LogLine {
    pub at: Instant,
    pub text: String,
    pub failed: bool,
}

/// What the window reads. Written by the session's threads.
pub struct View {
    pub status: Status,
    pub frame: Option<Frame>,
    pub needs_screen: bool,
    frame_seq: u64,
    pub log: VecDeque<LogLine>,
    pub gesture: heyhand_ui::Gesture,
    /// The AI's latest click: where, as a fraction of the display, and when.
    pub click: Option<((f32, f32), Instant)>,
}

impl View {
    pub fn new() -> Self {
        Self {
            gesture: Default::default(),
            status: Status::Disconnected,
            frame: None,
            needs_screen: false,
            frame_seq: 0,
            log: VecDeque::new(),
            click: None,
        }
    }

    fn check_tool(&self, name: &str) -> Result<()> {
        if let Some(reason) = self.status.blocked() {
            return Err(anyhow!(reason));
        }
        if matches!(self.status, Status::Retrying(_)) {
            return Err(anyhow!("Reconnecting. Wait for `list_devices` to show connected. {NEED_SCREEN}"));
        }
        if self.needs_screen && name != "screenshot" {
            return Err(anyhow!(NEED_SCREEN));
        }
        Ok(())
    }

    fn clear_screen(&mut self, status: Status) {
        self.status = status;
        self.frame = None;
        self.gesture = Default::default();
        self.click = None;
    }

    fn log(&mut self, text: String, failed: bool) {
        if self.log.len() == LOG_LINES {
            self.log.pop_front();
        }
        self.log.push_back(LogLine { at: Instant::now(), text, failed });
    }
}

pub type SharedView = Arc<Mutex<View>>;

pub fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

/// A live link to one remote computer. Dropping it disconnects.
pub struct Session {
    pairing: Pairing,
    view: SharedView,
    /// The connection the AI's actions use. Made on first use and after a loss.
    computer: Mutex<Option<(u64, Computer)>>,
    /// The AI that was let onto the remote computer, which is told its name.
    controller: Mutex<Option<(String, Level)>>,
    pub login: Mutex<Option<Arc<SignIn>>>,
    pub revoked: AtomicBool,
    stop: Arc<AtomicBool>,
    paused: AtomicBool,
    // A name is only a label. Invalidate queued work even when two clients have the same name.
    generation: AtomicU64,
    repaint: Box<dyn Fn() + Send + Sync>,
    waker: Option<Waker>,
}

impl Session {
    /// Starts mirroring. `repaint` is called whenever the view changes.
    pub fn start(
        pairing: Pairing,
        view: SharedView,
        repaint: impl Fn() + Send + Sync + 'static,
        waker: Option<Waker>,
    ) -> Arc<Self> {
        lock(&view).status = Status::Connecting;
        let session = Arc::new(Self::new(pairing, view, repaint, waker));
        let mirror = session.clone();
        std::thread::spawn(move || mirror.mirror());
        session
    }

    fn new(
        pairing: Pairing,
        view: SharedView,
        repaint: impl Fn() + Send + Sync + 'static,
        waker: Option<Waker>,
    ) -> Self {
        Self {
            pairing,
            view,
            computer: Mutex::new(None),
            controller: Mutex::new(None),
            login: Mutex::default(),
            revoked: AtomicBool::new(false),
            paused: AtomicBool::new(false),
            generation: AtomicU64::new(0),
            stop: Arc::new(AtomicBool::new(false)),
            repaint: Box::new(repaint),
            waker,
        }
    }

    pub fn stop(&self) {
        self.stop.store(true, Ordering::Relaxed);
        self.cancel_login();
        // An in-flight call discards its own connection when it finishes.
        if let Ok(mut slot) = self.computer.try_lock() {
            *slot = None;
        }
        let mut view = lock(&self.view);
        view.clear_screen(Status::Disconnected);
        drop(view);
        (self.repaint)();
    }

    /// Lets `ai` act on the remote computer, or with `None` lets nobody. The
    /// connection its actions use is closed either way: the next one says who
    /// acts, and with nobody the remote computer stops showing that it is
    /// controlled. This does not wait for the network or for a running command.
    pub fn set_controller(&self, ai: Option<&str>, level: Level) {
        self.cancel_login();
        let mut controller = lock(&self.controller);
        *controller = ai.map(|name| (name.to_owned(), level));
        self.generation.fetch_add(1, Ordering::AcqRel);
        drop(controller);
        if let Ok(mut slot) = self.computer.try_lock() {
            *slot = None;
        }
        if ai.is_none() {
            lock(&self.view).gesture = Default::default();
        }
        (self.repaint)();
    }

    /// Opens the connection for the AI's actions now, so that the remote
    /// computer shows who controls it before the first action. A failure is
    /// left for that action to report.
    pub fn warm(&self) {
        let mut slot = lock(&self.computer);
        let generation = self.generation();
        let Some((controller, level)) = lock(&self.controller).clone() else { return };
        if slot.as_ref().is_none_or(|(owner, _)| *owner != generation)
            && self.current(generation)
            && !self.remote_paused()
        {
            *slot =
                Computer::connect_with(&self.pairing, AI_EDGE, Some(&controller), level).ok().map(|c| (generation, c));
            if !self.current(generation) {
                *slot = None;
            }
        }
    }

    /// Notes something about the AI's access in the activity list.
    pub fn note(&self, text: String, failed: bool) {
        lock(&self.view).log(text, failed);
        (self.repaint)();
    }

    pub fn paused(&self) -> bool {
        self.paused.load(Ordering::Acquire)
    }

    pub fn remote_paused(&self) -> bool {
        lock(&self.view).status.blocked().is_some()
    }
    pub fn cancel_login(&self) {
        if let Some(sign) = lock(&self.login).take() {
            sign.cancel();
        }
    }
    pub fn login_active(&self) -> bool {
        lock(&self.login).as_ref().is_some_and(|s| s.pending())
    }
    pub fn request_handoff(&self, purpose: Purpose) -> Result<Arc<SignIn>> {
        let mut slot = lock(&self.login);
        if let Some(active) = slot.as_ref() {
            if active.purpose == purpose {
                return Ok(active.clone());
            }
            if active.pending() {
                return Err(anyhow!("A different handoff is pending. Wait for the user to finish."));
            }
        }
        let mut view = lock(&self.view);
        view.check_tool("handoff")?;
        if self.paused() || self.stop.load(Ordering::Acquire) || !matches!(view.status, Status::Connected { .. }) {
            return Err(anyhow!("Private control needs a connected, unpaused computer."));
        }
        match view.status {
            Status::Connected { controls: false, .. } => {
                return Err(anyhow!("Update Heyhand Agent to use private control."))
            }
            Status::Connected { limit: Level::Full, .. } => {}
            _ => return Err(anyhow!("The Agent must allow full control for this handoff.")),
        }
        let sign = Arc::new(SignIn::new(self.pairing.clone(), purpose));
        view.needs_screen = true;
        *slot = Some(sign.clone());
        self.generation.fetch_add(1, Ordering::AcqRel);
        drop(view);
        drop(slot);
        if let Ok(mut socket) = self.computer.try_lock() {
            *socket = None;
        }
        if let Some(wake) = &self.waker {
            wake(match sign.purpose {
                Purpose::Login => Notice::Login,
                Purpose::Assistance(_) => Notice::Assistance,
            });
        }
        (self.repaint)();
        Ok(sign)
    }
    fn emergency(&self) {
        self.revoked.store(true, Ordering::Release);
        self.generation.fetch_add(1, Ordering::AcqRel);
        self.cancel_login();
        (self.repaint)();
    }

    /// The human can still watch the mirror. Close the input connection on pause
    /// to release held buttons, without blocking the UI on a running tool.
    pub fn set_paused(&self, paused: bool) {
        if self.paused.swap(paused, Ordering::AcqRel) == paused {
            return;
        }
        self.generation.fetch_add(1, Ordering::AcqRel);
        if paused {
            self.cancel_login();
            if let Ok(mut slot) = self.computer.try_lock() {
                *slot = None;
            }
            lock(&self.view).gesture = Default::default();
        }
        self.note(if paused { "Agent paused" } else { "Agent resumed" }.into(), false);
    }

    /// Turns down a call made during a pause, and shows the user that it was.
    fn refused(&self, name: &str, input: &Value) -> anyhow::Error {
        lock(&self.view).log(format!("{} refused: control is paused", describe(name, input)), true);
        (self.repaint)();
        anyhow!("Agent control is paused in Heyhand. Wait for the user to resume, then take a fresh screenshot.")
    }

    pub fn generation(&self) -> u64 {
        self.generation.load(Ordering::Acquire)
    }

    fn current(&self, generation: u64) -> bool {
        !self.paused()
            && !self.revoked.load(Ordering::Acquire)
            && !self.stop.load(Ordering::Relaxed)
            && self.generation() == generation
    }

    /// Runs one of the AI's tool calls and records it for the window.
    pub fn run_tool(&self, generation: u64, name: &str, input: &Value) -> Result<Output> {
        // Reject calls made during a pause even if an earlier command is still finishing.
        if self.paused() {
            return Err(self.refused(name, input));
        }
        if self.login_active() {
            return Err(anyhow!(heyhand_core::PRIVATE));
        }
        lock(&self.view).check_tool(name)?;
        let mut slot = lock(&self.computer);
        lock(&self.view).check_tool(name)?;
        if self.stop.load(Ordering::Relaxed) {
            return Err(anyhow!("the app is not connected to a remote computer"));
        }
        if self.paused() {
            drop(slot);
            return Err(self.refused(name, input));
        }
        if !self.current(generation) {
            return Err(anyhow!("Control changed while waiting. Check `list_devices` and take a fresh screenshot."));
        }
        // Only an AI the user let on acts here; what it is called is told to the remote computer.
        let Some((controller, level)) = lock(&self.controller).clone() else {
            return Err(anyhow!("no AI has access to this computer: call `request_access` first"));
        };
        let mut reset = false;
        let result = (|| {
            // try_lock during a handoff may have missed a busy connection. Never
            // reuse a socket that identified itself as a previous controller.
            if slot.as_ref().is_none_or(|(owner, _)| *owner != generation) {
                *slot = None;
                *slot = Some((generation, Computer::connect_with(&self.pairing, AI_EDGE, Some(&controller), level)?));
            }
            let (_, computer) = slot.as_mut().unwrap();
            let size = computer.screenshot_size();
            let (output, discard) = self.execute(generation, name, input, |tool, args| computer.execute(tool, args))?;
            reset = discard;
            Ok((output, size))
        })();
        if result.as_ref().is_err_and(|e: &anyhow::Error| e.to_string() == heyhand_core::EMERGENCY) {
            self.emergency();
        }
        // A dead connection would fail every later call too; connect again next time.
        // So would one whose AI lost its access, or was replaced, during the call.
        let lost = reset
            || result
                .as_ref()
                .is_err_and(|e: &anyhow::Error| slot.is_none() || e.is::<heyhand_core::client::ConnectionLost>());
        let mut view = lock(&self.view);
        if lost && self.current(generation) {
            view.needs_screen = true;
            self.generation.fetch_add(1, Ordering::AcqRel);
        }
        if lost || !self.current(generation) {
            *slot = None;
        }
        drop(slot);
        match &result {
            Ok((_, size)) => {
                if self.current(generation) {
                    if name == "screenshot" {
                        view.needs_screen = false;
                    }
                    view.gesture.trigger();
                    if name.contains("click") {
                        if let Some(at) = point(input, "coordinate", *size) {
                            view.click = Some((at, Instant::now()));
                        }
                    }
                }
                view.log(describe(name, input), false);
            }
            Err(error) => view.log(format!("{} failed: {error:#}", describe(name, input)), true),
        }
        drop(view);
        (self.repaint)();
        result.map(|(output, _)| output).map_err(|e| if lost { e.context(NEED_SCREEN) } else { e })
    }

    /// The caller holds the input connection through both calls. The flag
    /// tells it to discard a failed connection without failing a completed input.
    fn execute(
        &self,
        generation: u64,
        name: &str,
        input: &Value,
        mut send: impl FnMut(&str, &Value) -> Result<Output>,
    ) -> Result<(Output, bool)> {
        let capture = heyhand_cli::mcp::capture_after(name, input)?;
        if !self.current(generation) {
            return Err(anyhow!("agent control was interrupted in Heyhand"));
        }
        if matches!(name, "screenshot" | "zoom") {
            return self.capture_result(generation, || send(name, input)).map(|image| (image, false));
        }
        let output = send(name, input)?;
        if !capture {
            return Ok((output, false));
        }
        if name != "wait" {
            std::thread::sleep(Duration::from_millis(150));
        }
        match self.capture_result(generation, || send("screenshot", &Value::Null)) {
            Ok(image) => Ok((image, false)),
            Err(error) => Ok((
                Output::Text(format!("Action completed. Screenshot unavailable: {error}. Do not repeat the action.")),
                true,
            )),
        }
    }

    fn capture_result(&self, generation: u64, capture: impl FnOnce() -> Result<Output>) -> Result<Output> {
        let changed = || anyhow!("control changed or paused; check `list_devices`");
        if !self.current(generation) {
            return Err(changed());
        }
        let output = capture()?;
        if !self.current(generation) {
            return Err(changed());
        }
        Ok(output)
    }

    /// Streams the remote screen into the view until stopped, reconnecting as needed.
    fn mirror(&self) {
        let mut delay = Duration::from_secs(1);
        while !self.stop.load(Ordering::Relaxed) {
            let error = match self.mirror_once() {
                Ok(()) => return,
                // The outermost message says what went wrong; the rest is TLS detail.
                Err(error) => error.to_string(),
            };
            if error != heyhand_core::EMERGENCY && self.connection_lost(error) {
                delay = Duration::from_secs(1);
            }
            (self.repaint)();
            let start = Instant::now();
            while start.elapsed() < delay && !self.stop.load(Ordering::Relaxed) {
                std::thread::sleep(Duration::from_millis(100));
            }
            delay = (delay * 2).min(MAX_RETRY);
        }
    }

    /// Invalidate both sockets at the first loss. Never replay a tool call.
    fn connection_lost(&self, error: String) -> bool {
        let mut view = lock(&self.view);
        if self.stop.load(Ordering::Relaxed) || view.status == Status::Emergency {
            return false;
        }
        let dropped = !matches!(view.status, Status::Connecting | Status::Retrying(_));
        if dropped {
            self.generation.fetch_add(1, Ordering::AcqRel);
            view.needs_screen = true;
            view.log("Connection lost. Reconnecting…".into(), true);
        }
        view.clear_screen(Status::Retrying(error));
        drop(view);
        if dropped {
            if let Ok(mut slot) = self.computer.try_lock() {
                *slot = None;
            }
            if let Some(wake) = &self.waker {
                wake(Notice::Disconnected);
            }
        }
        dropped
    }

    fn mirror_once(&self) -> Result<()> {
        let mut conn = Connection::connect(&self.pairing)?;
        let (width, height) = (conn.info().width, conn.info().height);
        let mut connected = Status::Connected {
            name: conn.info().name.clone(),
            width,
            height,
            limit: conn.info().level,
            controls: conn.info().controls,
        };
        let mut remote_paused = false;
        let mut seq = lock(&self.view).frame_seq;
        while !self.stop.load(Ordering::Relaxed) {
            let began = Instant::now();
            // Without the pointer: the window draws its own where the host says it is.
            let shot = match conn.screenshot(None, Some((MIRROR_EDGE, MIRROR_EDGE)), false, ImageFormat::Jpeg, false) {
                Ok(shot) => shot,
                Err(error) if Status::from_error(&error.to_string()).is_some() => {
                    let state = Status::from_error(&error.to_string()).unwrap();
                    if state == Status::Emergency {
                        self.emergency();
                    }
                    // Reconnecting here would repeatedly dismiss the Agent window
                    // and reset the timer while the owner decides when to resume.
                    if !remote_paused || lock(&self.view).status != state {
                        let mut view = lock(&self.view);
                        if self.stop.load(Ordering::Relaxed) {
                            return Ok(());
                        }
                        self.generation.fetch_add(1, Ordering::AcqRel);
                        view.clear_screen(state.clone());
                        view.log(error.to_string(), false);
                        drop(view);
                        remote_paused = true;
                        (self.repaint)();
                    }
                    if state == Status::Emergency {
                        return Err(error);
                    }
                    std::thread::sleep(Duration::from_millis(350));
                    continue;
                }
                Err(error) => return Err(error),
            };
            let format = match shot.format {
                ImageFormat::Jpeg => image::ImageFormat::Jpeg,
                ImageFormat::Png => image::ImageFormat::Png,
            };
            let rgb = image::load_from_memory_with_format(&shot.data, format)?.into_rgb8();
            seq += 1;
            let frame = Frame {
                width: rgb.width() as usize,
                height: rgb.height() as usize,
                rgb: rgb.into_raw(),
                pointer: shot.pointer.map(|[x, y]| (x as f32 / width as f32, y as f32 / height as f32)),
                seq,
            };
            let mut view = lock(&self.view);
            // A stop that arrived during the capture has already cleared the view.
            if self.stop.load(Ordering::Relaxed) {
                break;
            }
            if remote_paused && matches!(view.status, Status::RemotePaused | Status::LocalActivity) {
                // A local limit may have changed while the Agent was paused.
                drop(view);
                conn = Connection::connect(&self.pairing)?;
                connected = Status::Connected {
                    name: conn.info().name.clone(),
                    width: conn.info().width,
                    height: conn.info().height,
                    limit: conn.info().level,
                    controls: conn.info().controls,
                };
                remote_paused = false;
                lock(&self.view).log("Control resumed on the remote computer".into(), false);
                continue;
            }
            if view.status != connected {
                if matches!(view.status, Status::Retrying(_)) && view.needs_screen {
                    view.log("Connection restored.".into(), false);
                }
                view.status = connected.clone();
            }
            if remote_paused {
                view.log("Control resumed on the remote computer".into(), false);
            }
            remote_paused = false;
            view.frame_seq = seq;
            view.frame = Some(frame);
            drop(view);
            (self.repaint)();
            std::thread::sleep(MIRROR_INTERVAL.saturating_sub(began.elapsed()));
        }
        Ok(())
    }
}

/// A point field of a tool input, as a fraction of the screenshot it refers to.
fn point(input: &Value, field: &str, size: (u32, u32)) -> Option<(f32, f32)> {
    let point = input.get(field)?.as_array()?;
    let (x, y) = (point.first()?.as_f64()?, point.get(1)?.as_f64()?);
    Some((x as f32 / size.0 as f32, y as f32 / size.1 as f32))
}

/// One line for the activity list, such as `left_click [400, 250]`.
fn describe(name: &str, input: &Value) -> String {
    let detail = match name {
        "type" => Some("(text hidden)".to_owned()),
        _ if input.as_object().is_some_and(|o| !o.is_empty()) => Some(
            input
                .as_object()
                .into_iter()
                .flatten()
                .map(|(key, value)| match key.as_str() {
                    "coordinate" | "text" | "region" => value.to_string(),
                    key => format!("{key}={value}"),
                })
                .collect::<Vec<_>>()
                .join(" "),
        ),
        _ => None,
    };
    match detail {
        Some(detail) => format!("{name} {detail}"),
        None => name.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn blocked_screens_have_distinct_recoverable_messages() {
        for status in
            [Status::RemotePaused, Status::LocalActivity, Status::Protected, Status::Private, Status::Emergency]
        {
            assert_eq!(Status::from_error(status.blocked().unwrap()), Some(status));
        }
        assert!(!describe("type", &json!({"text":"dummy-secret"})).contains("dummy"));
    }

    #[test]
    fn input_runs_once_even_when_its_screenshot_fails() {
        let pairing = Pairing { host: "127.0.0.1".into(), port: 0, fingerprint: [0; 32], token: String::new() };
        let session = Session::start(pairing, Arc::new(Mutex::new(View::new())), || {}, None);
        session.set_controller(Some("Codex"), Level::Full);
        let generation = session.generation();
        let mut calls = Vec::new();
        let (output, reset) = session
            .execute(generation, "left_click", &json!({"coordinate":[5,10]}), |name, _| {
                calls.push(name.to_owned());
                if name == "screenshot" {
                    Err(anyhow!("offline"))
                } else {
                    Ok(Output::Text("Clicked".into()))
                }
            })
            .unwrap();
        assert_eq!(calls, ["left_click", "screenshot"]);
        assert!(reset && matches!(output, Output::Text(message) if message.contains("Do not repeat")));
        let (output, reset) = session
            .execute(generation, "wait", &json!({"duration":1}), |name, _| {
                if name == "screenshot" {
                    Ok(Output::Png(vec![1]))
                } else {
                    Ok(Output::Text("Done".into()))
                }
            })
            .unwrap();
        assert!(!reset && matches!(output, Output::Png(_)));
        session
            .execute(generation, "key", &json!({"capture":false}), |name, _| {
                assert_eq!(name, "key");
                Ok(Output::Text("Pressed".into()))
            })
            .unwrap();
        assert!(session
            .execute(generation, "key", &json!({"capture":1}), |_, _| panic!("invalid input sent"))
            .is_err());
        assert!(session
            .execute(generation, "key", &json!({}), |name, _| {
                assert_eq!(name, "key");
                Err(anyhow!("failed input"))
            })
            .is_err());
        session.stop();
    }

    #[test]
    fn a_pause_or_handoff_cancels_a_pending_capture_even_for_the_same_name() {
        let pairing = Pairing { host: "127.0.0.1".into(), port: 0, fingerprint: [0; 32], token: String::new() };
        let session = Session::start(pairing, Arc::new(Mutex::new(View::new())), || {}, None);
        session.set_controller(Some("Codex"), Level::Full);
        let first = session.generation();
        assert!(session.capture_result(first, || Ok(Output::Png(vec![1]))).is_ok());
        session.set_controller(Some("Codex"), Level::Full);
        assert!(session.capture_result(first, || panic!("must not capture")).is_err());
        assert!(session.run_tool(first, "key", &json!({"text":"Return"})).is_err());
        let second = session.generation();
        assert!(session
            .capture_result(second, || {
                session.set_paused(true);
                session.set_paused(false);
                Ok(Output::Png(vec![2]))
            })
            .is_err());
        session.stop();
    }

    fn connected() -> Status {
        Status::Connected { name: "Lab".into(), width: 1600, height: 1000, limit: Level::Full, controls: true }
    }

    fn fixture() -> (Session, std::sync::mpsc::Receiver<Notice>) {
        let pairing = Pairing { host: "127.0.0.1".into(), port: 0, fingerprint: [0; 32], token: String::new() };
        let (tx, rx) = std::sync::mpsc::channel();
        let session = Session::new(
            pairing,
            Arc::new(Mutex::new(View::new())),
            || {},
            Some(Arc::new(move |n| tx.send(n).unwrap())),
        );
        session.set_controller(Some("Test"), Level::Full);
        lock(&session.view).status = connected();
        (session, rx)
    }

    #[test]
    fn a_drop_invalidates_queued_work_and_alerts_once_per_outage() {
        let (session, notices) = fixture();
        let generation = session.generation();
        lock(&session.view).frame = Some(Frame { width: 1, height: 1, rgb: vec![0; 3], pointer: None, seq: 1 });
        assert!(session.connection_lost("dropped".into()));
        assert!(!session.connection_lost("still down".into()));
        assert!(!session.current(generation));
        {
            let mut view = lock(&session.view);
            assert!(view.frame.is_none());
            assert!(view.check_tool("screenshot").is_err());
            view.status = connected();
            assert!(view.check_tool("screenshot").is_ok());
            for name in ["left_click", "type", "zoom", "wait"] {
                assert!(view.check_tool(name).unwrap_err().to_string().contains("screenshot"));
            }
        }
        assert!(session.request_handoff(Purpose::Login).is_err());
        assert!(session.connection_lost("another outage".into()));
        session.stop();
        assert!(!session.connection_lost("manual stop".into()));
        assert_eq!(notices.try_iter().collect::<Vec<_>>(), [Notice::Disconnected, Notice::Disconnected]);
    }

    #[test]
    fn handoff_retries_keep_the_original_prompt_and_never_repeat_a_notice() {
        let (session, notices) = fixture();
        let help = || Purpose::Assistance("Choose the correct workspace".into());
        let first = session.request_handoff(help()).unwrap();
        assert!(Arc::ptr_eq(&first, &session.request_handoff(help()).unwrap()));
        assert!(session.request_handoff(Purpose::Login).is_err());
        assert!(session.request_handoff(Purpose::Assistance("Different".into())).is_err());
        assert!(session.run_tool(session.generation(), "screenshot", &json!({})).is_err());
        session.set_paused(true);
        assert!(!first.pending());
        session.set_paused(false);
        lock(&session.view).needs_screen = false;
        let login = session.request_handoff(Purpose::Login).unwrap();
        assert!(Arc::ptr_eq(&login, &session.request_handoff(Purpose::Login).unwrap()));
        assert_eq!(notices.try_iter().collect::<Vec<_>>(), [Notice::Assistance, Notice::Login]);
    }

    #[test]
    fn remote_pause_clears_the_mirror_and_indicator() {
        let mut view = View::new();
        view.frame = Some(Frame { width: 1, height: 1, rgb: vec![0; 3], pointer: None, seq: 1 });
        view.gesture.trigger();
        view.click = Some(((0., 0.), Instant::now()));
        view.clear_screen(Status::RemotePaused);
        assert!(view.status == Status::RemotePaused);
        assert!(view.frame.is_none() && view.click.is_none() && !view.gesture.active());
    }

    #[test]
    fn describes_calls() {
        assert_eq!(describe("screenshot", &json!({})), "screenshot");
        assert_eq!(describe("left_click", &json!({"coordinate": [400, 250]})), "left_click [400,250]");
        assert_eq!(describe("key", &json!({"text": "ctrl+s"})), "key \"ctrl+s\"");
        assert_eq!(describe("type", &json!({"text": "test"})), "type (text hidden)");
    }

    #[test]
    fn points_become_fractions() {
        assert_eq!(point(&json!({"coordinate": [683, 384]}), "coordinate", (1366, 768)), Some((0.5, 0.5)));
        assert_eq!(point(&json!({}), "coordinate", (1366, 768)), None);
    }
}
