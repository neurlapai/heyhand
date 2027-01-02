//! Shared by the desktop Agent and console server. No caller-supplied
//! permission can exceed the limit set on this computer.
use super::{write_private, Server, Shared};
use anyhow::{bail, Result};
use heyhand_core::{Level, Request, CONTROL_PAUSED, EMERGENCY, PRIVATE, TAKEN_OVER};
use std::path::Path;
use std::sync::atomic::{AtomicU64, AtomicU8, Ordering::SeqCst};
use std::sync::Mutex;
use std::time::{Duration, Instant};

const RUNNING: u8 = 0;
const MANUAL: u8 = 1;
const LOCAL: u8 = 2;
const STOPPED: u8 = 3;
const NONE: u64 = u64::MAX;

pub(super) struct Control {
    mode: AtomicU8,
    pub epoch: AtomicU64,
    pub stops: AtomicU64,
    private: AtomicU64,
    pub limit: Mutex<Level>,
    pub gate: Mutex<()>,
}

impl Control {
    pub fn new(dir: &Path) -> Self {
        let limit = match std::fs::read(dir.join("access.json")) {
            Ok(data) => serde_json::from_slice(&data).unwrap_or(Level::View),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Level::Full,
            _ => Level::View,
        };
        Self {
            mode: AtomicU8::new(RUNNING),
            epoch: AtomicU64::new(0),
            stops: AtomicU64::new(0),
            private: AtomicU64::new(NONE),
            limit: Mutex::new(limit),
            gate: Mutex::new(()),
        }
    }

    fn pause(&self, mode: u8) -> bool {
        if self.mode.fetch_max(mode, SeqCst) >= mode {
            return false;
        }
        self.epoch.fetch_add(1, SeqCst);
        if mode == STOPPED {
            self.stops.fetch_add(1, SeqCst);
        }
        true
    }

    pub fn reason(&self) -> Option<&'static str> {
        match self.mode.load(SeqCst) {
            MANUAL => Some(CONTROL_PAUSED),
            LOCAL => Some(TAKEN_OVER),
            STOPPED => Some(EMERGENCY),
            _ => None,
        }
    }

    pub fn private(&self) -> bool {
        self.private.load(SeqCst) != NONE
    }

    pub fn leave(&self, id: u64) {
        // Losing the private channel is never permission to show its screen.
        if self.private.load(SeqCst) == id {
            self.pause(STOPPED);
            self.private.store(NONE, SeqCst);
        }
    }

    pub fn authorize(&self, id: u64, level: Level, request: &Request) -> Result<()> {
        if let Some(reason) = self.reason() {
            bail!(reason)
        }
        let owner = self.private.load(SeqCst);
        if owner != NONE && owner != id {
            bail!(PRIVATE)
        }
        if owner == id {
            // No keyboard shortcuts, modified clicks, or control characters in a private form.
            match request {
                Request::PrivateLogin { begin: false }
                | Request::Screenshot { .. }
                | Request::Click { at: Some(_), button: heyhand_core::Button::Left, count: 1, modifiers: None } => {}
                Request::Type { text }
                    if !text.is_empty() && text.len() <= 1024 && !text.chars().any(char::is_control) => {}
                Request::Key { combo, repeat: 1 }
                    if matches!(combo.as_str(), "Tab" | "Shift+Tab" | "BackSpace" | "Return") => {}
                _ => bail!("Unsupported private interaction"),
            }
        }
        let level = level.min(*self.limit.lock().unwrap());
        if !level.allows(request) {
            bail!("{} access on this computer does not permit this action", level.label())
        }
        if let Request::PrivateLogin { begin } = request {
            if *begin && owner == NONE {
                self.private.store(id, SeqCst);
            } else if !*begin && owner == id {
                self.private.store(NONE, SeqCst);
            } else {
                bail!("Invalid private sign-in state")
            }
            self.epoch.fetch_add(1, SeqCst);
        }
        Ok(())
    }
}

impl Server {
    pub fn limit(&self) -> Level {
        *self.shared.control.limit.lock().unwrap()
    }
    pub fn set_limit(&self, level: Level) -> Result<()> {
        let mut limit = self.shared.control.limit.lock().unwrap();
        write_private(&self.shared.state_dir.join("access.json"), &serde_json::to_vec(&level)?)?;
        *limit = level;
        self.shared.control.epoch.fetch_add(1, SeqCst);
        drop(limit);
        self.shared.release(None);
        Ok(())
    }
    pub fn private_login(&self) -> bool {
        self.shared.control.private()
    }
    pub fn pause_reason(&self) -> Option<&'static str> {
        self.shared.control.reason()
    }
    pub fn set_paused(&self, paused: bool) {
        if paused {
            self.shared.control.pause(MANUAL);
            self.shared.release(None);
        } else {
            self.shared.control.mode.store(RUNNING, SeqCst);
        }
    }
    /// Input observers only signal the interruption. Never block the OS
    /// event dispatch thread on network, UI or held input.
    pub fn interrupt(&self, emergency: bool) -> bool {
        self.shared.control.pause(if emergency { STOPPED } else { LOCAL })
    }
    pub fn release_inputs(&self) {
        self.shared.release(None);
    }
}

pub(super) struct Guard<'a> {
    pub shared: &'a Shared,
    pub epoch: u64,
}
impl Guard<'_> {
    pub fn check(&self) -> Result<()> {
        if let Some(why) = self.shared.control.reason() {
            bail!(why)
        }
        if self.shared.control.epoch.load(SeqCst) != self.epoch {
            bail!("Control changed. Check the screen before continuing.")
        }
        Ok(())
    }
    pub fn sleep(&self, duration: Duration) -> Result<()> {
        let end = Instant::now() + duration;
        while Instant::now() < end {
            self.check()?;
            std::thread::sleep(Duration::from_millis(12).min(end.saturating_duration_since(Instant::now())));
        }
        self.check()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use heyhand_core::Button;
    fn control() -> Control {
        Control::new(&std::env::temp_dir().join(format!("heyhand-caps-{}", std::process::id())))
    }
    #[test]
    fn restrictions_apply_even_if_the_client_claims_full_control() {
        let c = control();
        *c.limit.lock().unwrap() = Level::Mouse;
        let click = |modifiers| Request::Click { at: None, button: Button::Left, count: 1, modifiers };
        assert!(c.authorize(1, Level::Full, &click(None)).is_ok());
        assert!(c.authorize(1, Level::Full, &click(Some("ctrl".into()))).is_err());
        assert!(c.authorize(1, Level::Full, &Request::Type { text: "test".into() }).is_err());
        assert!(c.authorize(1, Level::View, &click(None)).is_err());
        assert!(c.authorize(1, Level::View, &Request::SystemInfo).is_ok());
    }
    #[test]
    fn private_input_is_limited_and_resume_requires_the_owner() {
        let c = control();
        let start = c.epoch.load(SeqCst);
        c.authorize(1, Level::Full, &Request::PrivateLogin { begin: true }).unwrap();
        let insert = |value: &str| c.authorize(1, Level::Full, &Request::Type { text: value.into() });
        assert!(insert("dummy-value").is_ok());
        assert!(insert("dummy\nnext").is_err());
        assert!(insert("").is_err());
        assert!(insert(&"x".repeat(1025)).is_err());
        let key = |combo: &str, repeat| Request::Key { combo: combo.into(), repeat };
        for name in ["Tab", "Shift+Tab", "BackSpace", "Return"] {
            assert!(c.authorize(1, Level::Full, &key(name, 1)).is_ok());
            assert!(c.authorize(2, Level::Full, &key(name, 1)).is_err());
            assert!(c.authorize(1, Level::Full, &key(name, 2)).is_err());
        }
        for name in ["ctrl+v", "alt+Tab", "super+r", "Escape", "Tab+Return"] {
            assert!(c.authorize(1, Level::Full, &key(name, 1)).is_err());
        }
        assert!(c.authorize(2, Level::View, &Request::SystemInfo).is_err());
        c.authorize(1, Level::Full, &Request::PrivateLogin { begin: false }).unwrap();
        c.leave(1);
        assert!(c.authorize(2, Level::View, &Request::SystemInfo).is_ok());
        assert_eq!(c.epoch.load(SeqCst), start + 2);
    }
    #[test]
    fn private_session_is_exclusive_and_disconnect_stops_control() {
        let c = control();
        let begin = Request::PrivateLogin { begin: true };
        assert!(c.authorize(0, Level::Mouse, &begin).is_err());
        c.authorize(0, Level::Full, &begin).unwrap();
        assert!(c.authorize(1, Level::Full, &Request::CursorPosition).is_err());
        assert!(c.authorize(1, Level::Full, &Request::PrivateLogin { begin: false }).is_err());
        c.leave(0);
        assert_eq!(c.reason(), Some(EMERGENCY));
        assert!(!c.pause(LOCAL));
    }
}
