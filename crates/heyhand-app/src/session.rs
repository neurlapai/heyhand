//! The link to the remote computer: one connection that carries the AI's
//! actions and one that streams the mirror, plus the state the window shows.

use anyhow::{anyhow, Result};
use heyhand_cli::computer::{Computer, Output};
use heyhand_core::client::Connection;
use heyhand_core::pairing::Pairing;
use heyhand_core::ImageFormat;
use serde_json::Value;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// Longest side of a screenshot the AI receives.
const AI_EDGE: u32 = 1366;
/// Longest side of a mirror frame.
const MIRROR_EDGE: u32 = 1600;
const MIRROR_INTERVAL: Duration = Duration::from_millis(100);
const RETRY_INTERVAL: Duration = Duration::from_secs(2);
const LOG_LINES: usize = 500;

#[derive(Clone, PartialEq)]
pub enum Status {
    Disconnected,
    Connecting,
    Connected {
        /// What the remote computer calls itself; empty if its agent does not say.
        name: String,
        width: u32,
        height: u32,
    },
    /// The connection failed or dropped; the session keeps trying.
    Retrying(String),
    RemotePaused,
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
            log: VecDeque::new(),
            click: None,
        }
    }

    fn remote_paused(&mut self) {
        self.status = Status::RemotePaused;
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
    computer: Mutex<Option<Computer>>,
    /// The AI that was let onto the remote computer, which is told its name.
    controller: Mutex<Option<String>>,
    stop: Arc<AtomicBool>,
    paused: AtomicBool,
    repaint: Box<dyn Fn() + Send + Sync>,
}

impl Session {
    /// Starts mirroring. `repaint` is called whenever the view changes.
    pub fn start(pairing: Pairing, view: SharedView, repaint: impl Fn() + Send + Sync + 'static) -> Arc<Self> {
        lock(&view).status = Status::Connecting;
        let session = Arc::new(Self {
            pairing,
            view,
            computer: Mutex::new(None),
            controller: Mutex::new(None),
            paused: AtomicBool::new(false),
            stop: Arc::new(AtomicBool::new(false)),
            repaint: Box::new(repaint),
        });
        let mirror = session.clone();
        std::thread::spawn(move || mirror.mirror());
        session
    }

    pub fn stop(&self) {
        self.stop.store(true, Ordering::Relaxed);
        *lock(&self.computer) = None;
        let mut view = lock(&self.view);
        view.status = Status::Disconnected;
        view.frame = None;
        view.gesture = Default::default();
        view.click = None;
        drop(view);
        (self.repaint)();
    }

    /// Lets `ai` act on the remote computer, or with `None` lets nobody. The
    /// connection its actions use is closed either way: the next one says who
    /// acts, and with nobody the remote computer stops showing that it is
    /// controlled. This does not wait for the network or for a running command.
    pub fn set_controller(&self, ai: Option<&str>) {
        *lock(&self.controller) = ai.map(str::to_owned);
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
        let Some(controller) = lock(&self.controller).clone() else { return };
        let mut slot = lock(&self.computer);
        if slot.is_none() && !self.paused() && !self.stop.load(Ordering::Relaxed) {
            *slot = Computer::connect_as(&self.pairing, AI_EDGE, Some(&controller)).ok();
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

    /// The human can still watch the mirror. Close the input connection on pause
    /// to release held buttons, without blocking the UI on a running tool.
    pub fn set_paused(&self, paused: bool) {
        self.paused.store(paused, Ordering::Release);
        if paused {
            if let Ok(mut slot) = self.computer.try_lock() {
                *slot = None;
            }
            lock(&self.view).gesture = Default::default();
        }
        (self.repaint)();
    }

    /// Turns down a call made during a pause, and shows the user that it was.
    fn refused(&self, name: &str, input: &Value) -> anyhow::Error {
        lock(&self.view).log(format!("{} refused: control is paused", describe(name, input)), true);
        (self.repaint)();
        anyhow!("agent control is paused in Heyhand")
    }

    /// Runs one of the AI's tool calls and records it for the window.
    pub fn run_tool(&self, name: &str, input: &Value) -> Result<Output> {
        // Reject calls made during a pause even if an earlier command is still finishing.
        if self.paused() {
            return Err(self.refused(name, input));
        }
        let mut slot = lock(&self.computer);
        if self.stop.load(Ordering::Relaxed) {
            return Err(anyhow!("the app is not connected to a remote computer"));
        }
        if self.paused() {
            drop(slot);
            return Err(self.refused(name, input));
        }
        // Only an AI the user let on acts here; what it is called is told to the remote computer.
        let Some(controller) = lock(&self.controller).clone() else {
            return Err(anyhow!("no AI has access to this computer: call `request_access` first"));
        };
        let controller = Some(controller);
        let result = (|| {
            let computer = match &mut *slot {
                Some(computer) => computer,
                None => slot.insert(Computer::connect_as(&self.pairing, AI_EDGE, controller.as_deref())?),
            };
            if self.paused() || self.stop.load(Ordering::Relaxed) {
                return Err(anyhow!("agent control was interrupted in Heyhand"));
            }
            let size = computer.screenshot_size();
            let output = computer.execute(name, input)?;
            Ok((output, size))
        })();
        // A dead connection would fail every later call too; connect again next time.
        // So would one whose AI lost its access, or was replaced, during the call.
        if self.paused()
            || *lock(&self.controller) != controller
            || result.as_ref().is_err_and(|e: &anyhow::Error| e.to_string().contains("lost the connection"))
        {
            *slot = None;
        }
        drop(slot);

        let mut view = lock(&self.view);
        match &result {
            Ok((_, size)) => {
                if !self.paused() && !self.stop.load(Ordering::Relaxed) {
                    view.gesture.trigger();
                }
                if name.contains("click") {
                    if let Some(at) = point(input, "coordinate", *size) {
                        view.click = Some((at, Instant::now()));
                    }
                }
                view.log(describe(name, input), false);
            }
            Err(error) => view.log(format!("{} failed: {error:#}", describe(name, input)), true),
        }
        drop(view);
        (self.repaint)();
        result.map(|(output, _)| output)
    }

    /// Streams the remote screen into the view until stopped, reconnecting as needed.
    fn mirror(&self) {
        while !self.stop.load(Ordering::Relaxed) {
            let error = match self.mirror_once() {
                Ok(()) => return,
                // The outermost message says what went wrong; the rest is TLS detail.
                Err(error) => error.to_string(),
            };
            if self.stop.load(Ordering::Relaxed) {
                return;
            }
            lock(&self.view).status = Status::Retrying(error);
            (self.repaint)();
            std::thread::sleep(RETRY_INTERVAL);
        }
    }

    fn mirror_once(&self) -> Result<()> {
        let mut conn = Connection::connect(&self.pairing)?;
        let (width, height) = (conn.info().width, conn.info().height);
        let connected = Status::Connected { name: conn.info().name.clone(), width, height };
        let mut remote_paused = false;
        let mut seq = lock(&self.view).frame.as_ref().map_or(0, |f| f.seq);
        while !self.stop.load(Ordering::Relaxed) {
            let began = Instant::now();
            // Without the pointer: the window draws its own where the host says it is.
            let shot = match conn.screenshot(None, Some((MIRROR_EDGE, MIRROR_EDGE)), false, ImageFormat::Jpeg, false) {
                Ok(shot) => shot,
                Err(error) if error.to_string() == heyhand_core::CONTROL_PAUSED => {
                    // Reconnecting here would repeatedly dismiss the Agent window
                    // and reset the timer while the owner decides when to resume.
                    if !remote_paused {
                        let mut view = lock(&self.view);
                        if self.stop.load(Ordering::Relaxed) {
                            return Ok(());
                        }
                        view.remote_paused();
                        drop(view);
                        remote_paused = true;
                        (self.repaint)();
                    }
                    std::thread::sleep(Duration::from_millis(500));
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
            if view.status != connected {
                view.status = connected.clone();
            }
            remote_paused = false;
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
        "type" => input.get("text").and_then(Value::as_str).map(|text| {
            let mut short: String = text.chars().take(60).collect();
            if text.chars().count() > 60 {
                short.push('…');
            }
            format!("{short:?}")
        }),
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
    fn remote_pause_clears_the_mirror_and_indicator() {
        let mut view = View::new();
        view.frame = Some(Frame { width: 1, height: 1, rgb: vec![0; 3], pointer: None, seq: 1 });
        view.gesture.trigger();
        view.click = Some(((0., 0.), Instant::now()));
        view.remote_paused();
        assert!(view.status == Status::RemotePaused);
        assert!(view.frame.is_none() && view.click.is_none() && !view.gesture.active());
    }

    #[test]
    fn describes_calls() {
        assert_eq!(describe("screenshot", &json!({})), "screenshot");
        assert_eq!(describe("left_click", &json!({"coordinate": [400, 250]})), "left_click [400,250]");
        assert_eq!(describe("key", &json!({"text": "ctrl+s"})), "key \"ctrl+s\"");
        assert_eq!(describe("type", &json!({"text": "hi"})), "type \"hi\"");
        let long = describe("type", &json!({"text": "x".repeat(100)}));
        assert!(long.ends_with("…\"") && long.chars().count() < 80);
    }

    #[test]
    fn points_become_fractions() {
        assert_eq!(point(&json!({"coordinate": [683, 384]}), "coordinate", (1366, 768)), Some((0.5, 0.5)));
        assert_eq!(point(&json!({}), "coordinate", (1366, 768)), None);
    }
}
