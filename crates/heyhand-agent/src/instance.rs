//! One desktop Agent per state directory. A second launch only requests
//! focus. It must never start a second server or change the pairing.
use std::fs::{self, File, OpenOptions};
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

pub struct Instance {
    _lock: File,
    request: PathBuf,
}

impl Instance {
    pub fn claim(dir: &Path) -> io::Result<Option<Self>> {
        fs::create_dir_all(dir)?;
        let lock =
            OpenOptions::new().read(true).write(true).create(true).truncate(false).open(dir.join("agent.lock"))?;
        let request = dir.join("show-agent");
        match lock.try_lock() {
            Ok(()) => Ok(Some(Self { _lock: lock, request })),
            Err(fs::TryLockError::WouldBlock) => {
                // Coalesce simultaneous launches. Never write into an existing file.
                match File::create_new(request) {
                    Ok(_) => Ok(None),
                    Err(e) if e.kind() == ErrorKind::AlreadyExists => Ok(None),
                    Err(e) => Err(e),
                }
            }
            Err(fs::TryLockError::Error(e)) => Err(e),
        }
    }

    pub fn watch(self, ctx: eframe::egui::Context) -> Arc<Self> {
        let instance = Arc::new(self);
        let weak = Arc::downgrade(&instance);
        std::thread::spawn(move || loop {
            std::thread::sleep(Duration::from_millis(400));
            let Some(running) = weak.upgrade() else { return };
            if running.take_request() {
                super::bring_back(Some(&ctx));
            }
        });
        instance
    }

    fn take_request(&self) -> bool {
        self.request.exists() && fs::remove_file(&self.request).is_ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn duplicate_requests_focus_and_crash_leftovers_do_not_block_restart() {
        let dir = std::env::temp_dir().join(format!("heyhand-instance-{}", std::process::id()));
        let first = Instance::claim(&dir).unwrap().unwrap();
        assert!(Instance::claim(&dir).unwrap().is_none());
        assert!(Instance::claim(&dir).unwrap().is_none());
        assert!(first.take_request());
        assert!(!first.take_request());
        drop(first);
        assert!(Instance::claim(&dir).unwrap().is_some());
        fs::remove_file(dir.join("agent.lock")).unwrap();
        fs::remove_dir(dir).unwrap();
    }
}
