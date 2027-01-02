//! Updates over the air for the two Heyhand apps.
//!
//! Each app asks now and then whether a newer release exists, shows that one
//! does, and on the user's word (or by itself, if they chose so) downloads it,
//! checks it and restarts as the new version.
//!
//! Nothing is installed unless the release's manifest is signed with the key
//! this build was made with ([`manifest`]), the download has the size and
//! SHA-256 the manifest gives, the version is higher than this one, and the
//! new build starts on this machine ([`install`]). A build made without a key
//! never updates itself.

pub mod install;
pub mod manifest;

use anyhow::{bail, Context, Result};
use manifest::{Asset, Manifest, Version, MANIFEST, SIGNATURE};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

pub use install::settle;

/// The version of this build.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Where releases are published. `latest/download` always answers with the newest one.
const SOURCE: &str = "https://github.com/neurlapai/heyhand/releases/latest/download";
/// Names another place to ask, for trying a release before it is published.
/// What comes from there is checked against the same key.
const SOURCE_ENV: &str = "HEYHAND_UPDATE_URL";

/// The public half of the release key, as hex: from `release-key.txt`, or for a
/// trial build from `HEYHAND_UPDATE_KEY` at build time. Empty means no updates.
const KEY: &str = match option_env!("HEYHAND_UPDATE_KEY") {
    Some(key) => key,
    None => include_str!("../release-key.txt"),
};

/// The argument that makes an app say what it is and stop.
pub const SELF_CHECK: &str = "--self-check";

const FIRST_CHECK: Duration = Duration::from_secs(4);
const BETWEEN_CHECKS: Duration = Duration::from_secs(6 * 60 * 60);
/// How often an update that waits for the computer to be free looks again.
const BETWEEN_TRIES: Duration = Duration::from_secs(30);
const MANIFEST_MAX: u64 = 256 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Product {
    /// The app on the computer that has the AI.
    App,
    /// The agent on the remote computer.
    Agent,
}

impl Product {
    pub fn id(self) -> &'static str {
        match self {
            Product::App => "app",
            Product::Agent => "agent",
        }
    }
}

/// The key this build checks updates with, if it has one.
pub fn key() -> Option<&'static str> {
    Some(KEY.trim()).filter(|key| !key.is_empty())
}

/// What a build answers to [`SELF_CHECK`].
pub fn identity(product: Product, version: &str) -> String {
    format!("heyhand-{} {version}", product.id())
}

/// To be called first thing in `main`: answers [`SELF_CHECK`] and stops, before
/// the app opens or takes anything.
pub fn answer_self_check(product: Product) {
    if std::env::args().nth(1).as_deref() == Some(SELF_CHECK) {
        println!("{}", identity(product, VERSION));
        std::process::exit(0);
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Stage {
    /// This build has no key, so it does not update itself.
    Off,
    /// Not asked yet.
    Idle,
    Checking,
    /// This is the newest version.
    Current,
    /// A newer version is there.
    Available,
    /// Downloading it, with how much is there in percent.
    Downloading(u8),
    /// A check the user asked for, or an install, failed.
    Failed(String),
}

/// What the window shows.
#[derive(Clone, Debug)]
pub struct Status {
    pub stage: Stage,
    /// The newer version, once one is found.
    pub version: Option<String>,
    /// What the release says is new.
    pub notes: String,
    /// Whether updates install themselves.
    pub auto: bool,
}

struct Found {
    version: String,
    notes: String,
    asset: Asset,
}

struct Shared {
    stage: Stage,
    found: Option<Found>,
    auto: bool,
}

enum Order {
    Check,
    Install,
    /// Nothing to do but look again at what is waiting.
    Wake,
}

/// The app's hold on its updates. Cheap to keep around; the work is on a thread of its own.
pub struct Updater {
    shared: Arc<Mutex<Shared>>,
    orders: Sender<Order>,
    settings: PathBuf,
}

fn lock(shared: &Mutex<Shared>) -> MutexGuard<'_, Shared> {
    shared.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

impl Updater {
    /// Starts looking for updates. `state_dir` is the app's own folder, where the
    /// choice to install automatically is kept. `busy` says whether the computer
    /// is in use right now: nothing installs itself while it is, and the agent is
    /// not replaced at all. `repaint` is called when there is news.
    pub fn start(
        product: Product,
        state_dir: &Path,
        busy: impl Fn() -> bool + Send + 'static,
        repaint: impl Fn() + Send + 'static,
    ) -> Updater {
        let settings = state_dir.join("updates.json");
        let auto = std::fs::read(&settings)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
            .and_then(|value| value.get("auto").and_then(serde_json::Value::as_bool))
            .unwrap_or(false);
        let stage = if key().is_some() { Stage::Idle } else { Stage::Off };
        let shared = Arc::new(Mutex::new(Shared { stage, found: None, auto }));
        let (orders, inbox) = mpsc::channel();
        if key().is_some() {
            let worker = Worker {
                product,
                state_dir: state_dir.to_owned(),
                shared: shared.clone(),
                busy: Box::new(busy),
                repaint: Box::new(repaint),
            };
            std::thread::spawn(move || worker.run(inbox));
        }
        Updater { shared, orders, settings }
    }

    pub fn status(&self) -> Status {
        let shared = lock(&self.shared);
        Status {
            stage: shared.stage.clone(),
            version: shared.found.as_ref().map(|found| found.version.clone()),
            notes: shared.found.as_ref().map(|found| found.notes.clone()).unwrap_or_default(),
            auto: shared.auto,
        }
    }

    /// Chooses whether updates install themselves, and keeps the choice.
    pub fn set_auto(&self, auto: bool) {
        lock(&self.shared).auto = auto;
        let _ = std::fs::write(&self.settings, serde_json::json!({ "auto": auto }).to_string());
        // Something may be waiting for just this.
        let _ = self.orders.send(Order::Wake);
    }

    /// Asks now, and says so if asking fails.
    pub fn check(&self) {
        let _ = self.orders.send(Order::Check);
    }

    /// Installs the version that was found, and restarts as it.
    pub fn install(&self) {
        let _ = self.orders.send(Order::Install);
    }
}

struct Worker {
    product: Product,
    state_dir: PathBuf,
    shared: Arc<Mutex<Shared>>,
    busy: Box<dyn Fn() -> bool + Send>,
    repaint: Box<dyn Fn() + Send>,
}

impl Worker {
    fn set(&self, stage: Stage) {
        lock(&self.shared).stage = stage;
        (self.repaint)();
    }

    fn run(self, inbox: mpsc::Receiver<Order>) {
        let mut next_check = Instant::now() + FIRST_CHECK;
        // An update that failed to install itself is not tried again until the next check.
        let mut gave_up = false;
        loop {
            let waiting = {
                let shared = lock(&self.shared);
                shared.found.is_some() && shared.auto && !gave_up
            };
            let until = if waiting { next_check.min(Instant::now() + BETWEEN_TRIES) } else { next_check };
            let (asked, install) = match inbox.recv_timeout(until.saturating_duration_since(Instant::now())) {
                Ok(Order::Check) => (true, false),
                Ok(Order::Install) => (false, true),
                Ok(Order::Wake) => (false, false),
                Err(RecvTimeoutError::Timeout) => (false, false),
                Err(RecvTimeoutError::Disconnected) => return,
            };
            if asked || Instant::now() >= next_check {
                self.check(asked);
                next_check = Instant::now() + BETWEEN_CHECKS;
                gave_up = false;
            }
            let ready = {
                let shared = lock(&self.shared);
                shared.auto && !gave_up && shared.stage == Stage::Available
            };
            let by_itself = ready && !(self.busy)();
            if install || by_itself {
                // Comes back only if it did not happen. Held back by the computer
                // being in use, it is tried again once that is over.
                gave_up = !self.install(!install);
            }
        }
    }

    /// Asks whether a newer version exists. Trouble is kept quiet unless the user asked.
    fn check(&self, asked: bool) {
        let before = lock(&self.shared).stage.clone();
        if matches!(before, Stage::Downloading(_)) {
            return;
        }
        if asked {
            self.set(Stage::Checking);
        }
        let stage = match look(self.product) {
            Ok(Some(found)) => {
                lock(&self.shared).found = Some(found);
                Stage::Available
            }
            Ok(None) => {
                lock(&self.shared).found = None;
                Stage::Current
            }
            Err(error) if asked => Stage::Failed(format!("{error:#}")),
            // As it was: an update found earlier is still there.
            Err(_) => before,
        };
        self.set(stage);
    }

    /// Installs what was found. Returns only if that did not happen: `true` if
    /// it was held back because the computer is in use, `false` if it failed.
    fn install(&self, by_itself: bool) -> bool {
        let (version, asset) = match &lock(&self.shared).found {
            Some(found) => (found.version.clone(), found.asset.clone()),
            None => return false,
        };
        self.set(Stage::Downloading(0));
        let progress = |percent: u8| {
            let mut shared = lock(&self.shared);
            if shared.stage != Stage::Downloading(percent) {
                shared.stage = Stage::Downloading(percent);
                drop(shared);
                (self.repaint)();
            }
        };
        // A remote computer that someone is using is never pulled from under them,
        // and nothing restarts by itself under work that began during the download.
        let held = std::cell::Cell::new(false);
        let may_swap = || {
            held.set((self.product == Product::Agent || by_itself) && (self.busy)());
            !held.get()
        };
        let result = install::install(self.product, &version, &asset, &self.state_dir, &progress, &may_swap);
        match result {
            Err(_) if held.get() && by_itself => self.set(Stage::Available),
            Err(error) => self.set(Stage::Failed(format!("{error:#}"))),
            Ok(()) => {}
        }
        held.get() && by_itself
    }
}

/// An HTTP client that says nothing about who is asking.
pub(crate) fn http(time: Duration) -> ureq::Agent {
    ureq::Agent::config_builder().timeout_global(Some(time)).user_agent("heyhand-update").build().into()
}

/// Fetches the newest release's manifest and returns the build for this machine,
/// if the release is newer than this build.
fn look(product: Product) -> Result<Option<Found>> {
    let Some(key) = key() else { return Ok(None) };
    let source = std::env::var(SOURCE_ENV).ok().filter(|source| !source.is_empty());
    let source = source.as_deref().unwrap_or(SOURCE).trim_end_matches('/');
    let http = http(Duration::from_secs(30));
    let get = |name: &str| -> Result<Option<Vec<u8>>> {
        match http.get(format!("{source}/{name}")).call() {
            Ok(mut response) => Ok(Some(response.body_mut().with_config().limit(MANIFEST_MAX).read_to_vec()?)),
            // Nothing is published yet.
            Err(ureq::Error::StatusCode(404)) => Ok(None),
            Err(error) => Err(error).context("cannot reach the place updates come from"),
        }
    };
    let (Some(manifest), Some(signature)) = (get(MANIFEST)?, get(SIGNATURE)?) else { return Ok(None) };
    newer(product, VERSION, &Manifest::verified(key, &manifest, &signature)?)
}

/// The build in `manifest` for this product and machine, if its version is above `current`.
fn newer(product: Product, current: &str, manifest: &Manifest) -> Result<Option<Found>> {
    if Version::parse(&manifest.version)? <= Version::parse(current)? {
        return Ok(None);
    }
    let Some(asset) = manifest.asset(product.id(), std::env::consts::OS, std::env::consts::ARCH) else {
        // A release without a build for this kind of machine.
        return Ok(None);
    };
    if asset.sha256.len() != 64 {
        bail!("the update's manifest is not complete");
    }
    Ok(Some(Found { version: manifest.version.clone(), notes: manifest.notes.clone(), asset: asset.clone() }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn manifest(version: &str) -> Manifest {
        let asset = |product: &str| Asset {
            product: product.into(),
            os: std::env::consts::OS.into(),
            arch: std::env::consts::ARCH.into(),
            url: format!("https://example.com/{product}"),
            sha256: "ab".repeat(32),
            size: 10,
        };
        Manifest { version: version.into(), notes: "New".into(), assets: vec![asset("agent")] }
    }

    #[test]
    fn both_apps_receive_the_same_signed_multiline_notes() {
        let mut release = manifest("0.1.2");
        let mut app = release.assets[0].clone();
        app.product = "app".into();
        release.assets.push(app);
        release.notes = "Control\n• Private sign-in\n• Emergency stop\n\nSetup\n• Guided setup".into();

        let secret = manifest::new_key().unwrap();
        let public = manifest::public_key(&secret).unwrap();
        let bytes = serde_json::to_vec(&release).unwrap();
        let signature = manifest::sign(&secret, &bytes).unwrap();
        let verified = Manifest::verified(&public, &bytes, signature.as_bytes()).unwrap();
        for product in [Product::App, Product::Agent] {
            let update = newer(product, "0.1.1", &verified).unwrap().unwrap();
            assert_eq!(update.notes, release.notes);
        }
    }

    #[test]
    fn only_a_higher_version_is_an_update() {
        let found = newer(Product::Agent, "0.1.0", &manifest("0.2.0")).unwrap().expect("newer");
        assert_eq!((found.version.as_str(), found.asset.url.as_str()), ("0.2.0", "https://example.com/agent"));
        // The same version and an older one are left alone: nobody can push a build back.
        assert!(newer(Product::Agent, "0.2.0", &manifest("0.2.0")).unwrap().is_none());
        assert!(newer(Product::Agent, "0.3.0", &manifest("0.2.9")).unwrap().is_none());
        // No build for this product.
        assert!(newer(Product::App, "0.1.0", &manifest("0.2.0")).unwrap().is_none());
        assert!(newer(Product::Agent, "0.1.0", &manifest("soon")).is_err());
    }
}
