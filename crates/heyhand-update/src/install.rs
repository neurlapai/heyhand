//! Fetches a build, checks it, puts it in place of the running one and starts it.
//!
//! The running copy is kept under another name until the new one has shown
//! that it starts on this machine; if anything fails before that, the old copy
//! is back where it was.

use crate::manifest::Asset;
use crate::Product;
use anyhow::{anyhow, bail, Context, Result};
use sha2::{Digest, Sha256};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// No build is anywhere near this size: a download that claims more is refused.
const SIZE_MAX: u64 = 400 * 1024 * 1024;
/// The file in an app's own folder that tells a fresh start what to clear away.
const MARKER: &str = "updated";
/// How long a new build gets to say who it is.
const CHECK_TIME: Duration = Duration::from_secs(20);

/// What gets replaced: the executable, or on macOS the whole `.app` it is in.
struct Place {
    target: PathBuf,
    /// The folder the target is in. The download goes here too, so that
    /// putting it in place is a rename and never a copy across disks.
    dir: PathBuf,
}

impl Place {
    fn find() -> Result<Place> {
        let exe = std::env::current_exe()
            .and_then(|exe| exe.canonicalize())
            .context("cannot tell where Heyhand runs from")?;
        let target = if cfg!(target_os = "macos") {
            if exe.components().any(|part| part.as_os_str() == "AppTranslocation") {
                bail!("Move Heyhand to the Applications folder and open it from there, then it can update itself");
            }
            // Heyhand.app/Contents/MacOS/heyhand
            let bundle = exe.ancestors().nth(3).filter(|dir| dir.extension().is_some_and(|ext| ext == "app"));
            bundle.ok_or_else(|| anyhow!("This copy does not run from an app, so it cannot update itself"))?.to_owned()
        } else {
            exe
        };
        let dir = target.parent().ok_or_else(|| anyhow!("cannot tell which folder Heyhand is in"))?.to_owned();
        Ok(Place { target, dir })
    }

    fn name(&self) -> String {
        self.target.file_name().unwrap_or_default().to_string_lossy().into_owned()
    }

    /// Where the download is kept until it is checked.
    fn download(&self) -> PathBuf {
        let name = if cfg!(target_os = "macos") { ".heyhand-update.zip".to_owned() } else { self.fresh_name() };
        self.dir.join(name)
    }

    fn fresh_name(&self) -> String {
        // Windows starts only what is named like a program.
        format!(".heyhand-update-{}", self.name())
    }

    /// Where the running copy waits while the new one starts.
    fn old(&self) -> PathBuf {
        self.dir.join(format!(".heyhand-old-{}", self.name()))
    }

    /// The executable inside a copy of the target that is at `at`.
    fn executable(&self, at: &Path) -> Result<PathBuf> {
        if !cfg!(target_os = "macos") {
            return Ok(at.to_owned());
        }
        let exe = std::env::current_exe()?;
        let name = exe.file_name().ok_or_else(|| anyhow!("cannot tell the program's name"))?;
        Ok(at.join("Contents").join("MacOS").join(name))
    }
}

/// Installs `asset` and starts it. Returns only on failure, with everything as it was;
/// on success the process ends, and the new one takes over.
///
/// `progress` hears how much of the download is there, in percent. `may_swap` is
/// asked once more just before the running copy is replaced.
pub fn install(
    product: Product,
    version: &str,
    asset: &Asset,
    state_dir: &Path,
    progress: &dyn Fn(u8),
    may_swap: &dyn Fn() -> bool,
) -> Result<()> {
    let place = Place::find()?;
    let download = place.download();
    let unpacked = place.dir.join(".heyhand-update-unpacked");
    let clear = || {
        let _ = std::fs::remove_file(&download);
        let _ = std::fs::remove_dir_all(&unpacked);
    };
    clear();
    let result = (|| {
        fetch(asset, &download, progress)?;
        let fresh = prepare(&place, &download, &unpacked)?;
        let said = say_who(&place.executable(&fresh)?).context("the new version does not start on this computer")?;
        if said != crate::identity(product, version) {
            bail!("the download is not {}: it says {said:?}", crate::identity(product, version));
        }
        if !may_swap() {
            bail!("this computer is in use: the update waits until it is free");
        }
        swap(&place, &fresh, state_dir)
    })();
    clear();
    if result.is_ok() {
        // The new copy is starting: this one makes way for it.
        std::process::exit(0);
    }
    result
}

/// Downloads the asset, and keeps it only if its size and SHA-256 are the manifest's.
fn fetch(asset: &Asset, to: &Path, progress: &dyn Fn(u8)) -> Result<()> {
    if asset.size == 0 || asset.size > SIZE_MAX {
        bail!("the update says it is {} bytes, which cannot be right", asset.size);
    }
    // The folder the app is in may not be the user's to write to.
    let folder = to.parent().unwrap_or(to).display();
    let cannot = || format!("Heyhand cannot write to {folder}. Install the new version by hand");
    let mut file = std::fs::File::create(to).with_context(cannot)?;
    let mut response =
        crate::http(Duration::from_secs(30 * 60)).get(&asset.url).call().context("cannot download the update")?;
    let mut body = response.body_mut().as_reader();
    let (mut hash, mut have, mut buffer) = (Sha256::new(), 0u64, vec![0u8; 64 * 1024]);
    loop {
        let read = body.read(&mut buffer).context("the download broke off")?;
        if read == 0 {
            break;
        }
        have += read as u64;
        if have > asset.size {
            bail!("the download is larger than the release says");
        }
        hash.update(&buffer[..read]);
        file.write_all(&buffer[..read]).with_context(cannot)?;
        progress((have * 100 / asset.size) as u8);
    }
    file.flush()?;
    if have != asset.size {
        bail!("the download is {have} bytes, the release says {}", asset.size);
    }
    if hex::encode(hash.finalize()) != asset.sha256.to_ascii_lowercase() {
        bail!("the download is not the file the release was signed for");
    }
    Ok(())
}

/// Turns the checked download into something that can take the target's place.
#[cfg(not(target_os = "macos"))]
fn prepare(_place: &Place, download: &Path, _unpacked: &Path) -> Result<PathBuf> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(download, std::fs::Permissions::from_mode(0o755))?;
    }
    Ok(download.to_owned())
}

/// Unpacks the app with `ditto`, which keeps its signature whole, and has macOS check that signature.
#[cfg(target_os = "macos")]
fn prepare(place: &Place, download: &Path, unpacked: &Path) -> Result<PathBuf> {
    let done = Command::new("/usr/bin/ditto").args(["-x", "-k"]).arg(download).arg(unpacked).status();
    if !done.is_ok_and(|status| status.success()) {
        bail!("cannot unpack the update");
    }
    // The one app in it, whatever this copy has been renamed to.
    let _ = place;
    let apps = std::fs::read_dir(unpacked)?.filter_map(|entry| Some(entry.ok()?.path()));
    let mut apps = apps.filter(|path| path.is_dir() && path.extension().is_some_and(|ext| ext == "app"));
    let (Some(fresh), None) = (apps.next(), apps.next()) else { bail!("the update does not hold one app") };
    let checked = Command::new("/usr/bin/codesign").args(["--verify", "--deep", "--strict"]).arg(&fresh).status();
    if !checked.is_ok_and(|status| status.success()) {
        bail!("macOS does not accept the signature of the new version");
    }
    Ok(fresh)
}

/// Runs a build just far enough for it to say what it is.
fn say_who(exe: &Path) -> Result<String> {
    let mut child = Command::new(exe)
        .arg(crate::SELF_CHECK)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .with_context(|| format!("cannot start {}", exe.display()))?;
    let started = Instant::now();
    loop {
        match child.try_wait()? {
            Some(status) if status.success() => break,
            Some(status) => bail!("it stopped at once ({status})"),
            None if started.elapsed() > CHECK_TIME => {
                let _ = child.kill();
                let _ = child.wait();
                bail!("it did not answer");
            }
            None => std::thread::sleep(Duration::from_millis(50)),
        }
    }
    let mut said = String::new();
    if let Some(mut out) = child.stdout.take() {
        out.read_to_string(&mut said)?;
    }
    Ok(said.trim().to_owned())
}

/// Puts the new copy where the running one is and starts it.
fn swap(place: &Place, fresh: &Path, state_dir: &Path) -> Result<()> {
    let mut old = place.old();
    remove(&old);
    // A copy from the update before can still be running, as the bridge of an
    // AI program left open (`heyhand mcp`), and Windows keeps its file: this
    // one then waits under another name.
    if old.exists() {
        let name = old.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
        old.set_file_name(format!("{name}-{}", std::process::id()));
        remove(&old);
    }
    let cannot = || format!("Heyhand cannot write to {}. Install the new version by hand", place.dir.display());
    std::fs::rename(&place.target, &old).with_context(cannot)?;
    let back = || {
        remove(&place.target);
        let _ = std::fs::rename(&old, &place.target);
        let _ = std::fs::remove_file(state_dir.join(MARKER));
    };
    if let Err(error) = std::fs::rename(fresh, &place.target) {
        back();
        return Err(error).with_context(cannot);
    }
    // The new copy clears the old one away once this process is gone.
    let _ = std::fs::write(state_dir.join(MARKER), old.to_string_lossy().as_bytes());
    let arguments = std::env::args_os().skip(1);
    let started = if cfg!(target_os = "macos") {
        let open = Command::new("/usr/bin/open").arg("-n").arg(&place.target).arg("--args").args(arguments).status();
        open.and_then(|status| match status.success() {
            true => Ok(()),
            false => Err(std::io::Error::other("macOS did not open it")),
        })
    } else {
        Command::new(&place.target).args(arguments).stdin(Stdio::null()).spawn().map(|_| ())
    };
    if let Err(error) = started {
        back();
        return Err(error).context("the new version could not be started, so the one before is back");
    }
    Ok(())
}

fn remove(path: &Path) {
    if path.is_dir() {
        let _ = std::fs::remove_dir_all(path);
    } else {
        let _ = std::fs::remove_file(path);
    }
}

/// For the start of a run: if this is the first one after an update, waits for the
/// copy before to be gone and clears it away. Says whether an update just happened.
pub fn settle(state_dir: &Path) -> bool {
    let marker = state_dir.join(MARKER);
    let Ok(old) = std::fs::read_to_string(&marker) else { return false };
    // The copy before is ending: give it the moment it needs to let go of what
    // this one is about to take, its port above all.
    std::thread::sleep(Duration::from_millis(1500));
    let old = PathBuf::from(old.trim());
    // Only ever what an update left behind.
    if old.file_name().is_some_and(|name| name.to_string_lossy().starts_with(".heyhand-old-")) {
        remove(&old);
    }
    let _ = std::fs::remove_file(&marker);
    true
}
