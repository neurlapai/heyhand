//! `heyhand-release` is for whoever publishes Heyhand.
//!
//! `keygen` makes the release key, once. Its secret half signs every release
//! and stays with the publisher, outside the source tree; its public half goes
//! into `crates/heyhand-update/release-key.txt`, so every build made from then
//! on accepts only what that key signed.
//!
//! `manifest` describes the builds of one release and signs the description.
//! The two files it writes are uploaded to the release beside the builds.

use anyhow::{bail, Context, Result};
use clap::{Parser, Subcommand};
use heyhand_update::manifest::{self, Asset, Manifest, Version, MANIFEST, SIGNATURE};
use sha2::{Digest, Sha256};
use std::io::Write;
use std::path::{Path, PathBuf};

#[derive(Parser)]
#[command(version, about = "Makes Heyhand's release key and signs releases")]
struct Args {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Makes a new release key: writes the secret half to a file and prints the public half.
    Keygen {
        /// Where the secret half goes. Keep it out of the source tree, and keep a copy somewhere safe.
        #[arg(long)]
        out: PathBuf,
    },
    /// Prints the public half of a release key.
    Public {
        #[arg(long, env = "HEYHAND_RELEASE_KEY")]
        key: PathBuf,
    },
    /// Writes and signs the manifest of a release.
    ///
    /// The builds are named `heyhand-PRODUCT-OS-ARCH`, with `.exe` on Windows
    /// and `.zip` on macOS (the zipped app): `heyhand-agent-windows-x86_64.exe`,
    /// `heyhand-app-macos-aarch64.zip`, `heyhand-agent-linux-x86_64`.
    Manifest {
        /// The file with the secret half of the release key.
        #[arg(long, env = "HEYHAND_RELEASE_KEY")]
        key: PathBuf,
        /// The version being released, as 1.2.3.
        #[arg(long)]
        version: String,
        /// What is new, in a line or two. Shown where the update is offered.
        #[arg(long, default_value = "")]
        notes: String,
        /// Where the builds will be downloaded from. By default the GitHub release `v<version>`.
        #[arg(long)]
        base_url: Option<String>,
        /// The folder the manifest and its signature are written to.
        #[arg(long, default_value = ".")]
        out: PathBuf,
        /// Sign even though builds from this source tree would not accept the key. For trials only.
        #[arg(long)]
        trial: bool,
        /// The builds of this release.
        #[arg(required = true)]
        builds: Vec<PathBuf>,
    },
}

fn main() {
    if let Err(error) = run() {
        eprintln!("heyhand-release: {error:#}");
        std::process::exit(1);
    }
}

fn run() -> Result<()> {
    match Args::parse().command {
        Command::Keygen { out } => keygen(&out),
        Command::Public { key } => {
            println!("{}", manifest::public_key(&secret(&key)?)?);
            Ok(())
        }
        Command::Manifest { key, version, notes, base_url, out, trial, builds } => {
            let base = base_url
                .unwrap_or_else(|| format!("https://github.com/neurlapai/heyhand/releases/download/v{version}"));
            sign(&secret(&key)?, &version, &notes, &base, &out, trial, &builds)
        }
    }
}

fn keygen(out: &Path) -> Result<()> {
    let key = manifest::new_key()?;
    // Never over a key that exists: losing it would cut every installed copy off from updates.
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(out).with_context(|| format!("cannot create {}", out.display()))?;
    writeln!(file, "{}", hex::encode(&key))?;
    println!("{}", manifest::public_key(&key)?);
    eprintln!(
        "\nThe secret half is in {}. Whoever has it can publish updates: keep it out of the\n\
         source tree and keep a copy somewhere safe. If it is lost, installed copies can no longer be updated.\n\
         The line above is the public half. Put it in crates/heyhand-update/release-key.txt and commit that.",
        out.display()
    );
    Ok(())
}

fn secret(path: &Path) -> Result<Vec<u8>> {
    let text = std::fs::read_to_string(path).with_context(|| format!("cannot read the key {}", path.display()))?;
    hex::decode(text.trim()).context("the key file does not hold a Heyhand release key")
}

fn sign(
    secret: &[u8],
    version: &str,
    notes: &str,
    base: &str,
    out: &Path,
    trial: bool,
    builds: &[PathBuf],
) -> Result<()> {
    // Exactly as the builds say it, or none of them would be taken for this release.
    let Version(major, minor, patch) = Version::parse(version)?;
    if version != format!("{major}.{minor}.{patch}") {
        bail!("write the version as {major}.{minor}.{patch}");
    }
    let public = manifest::public_key(secret)?;
    if !trial && heyhand_update::key() != Some(public.as_str()) {
        bail!(
            "builds from this source tree would refuse this release: crates/heyhand-update/release-key.txt \
             does not hold this key's public half ({public})"
        );
    }
    let mut assets = Vec::new();
    for build in builds {
        let name = build.file_name().and_then(|name| name.to_str()).context("a build has no readable name")?;
        // What an earlier run wrote into the same folder.
        if name == MANIFEST || name == SIGNATURE {
            continue;
        }
        let (product, os, arch) = parts(name)?;
        let bytes = std::fs::read(build).with_context(|| format!("cannot read {}", build.display()))?;
        if assets.iter().any(|a: &Asset| (a.product.as_str(), a.os.as_str(), a.arch.as_str()) == (product, os, arch)) {
            bail!("two builds for {product} on {os} {arch}");
        }
        assets.push(Asset {
            product: product.to_owned(),
            os: os.to_owned(),
            arch: arch.to_owned(),
            url: format!("{}/{name}", base.trim_end_matches('/')),
            sha256: hex::encode(Sha256::digest(&bytes)),
            size: bytes.len() as u64,
        });
    }
    let manifest = Manifest { version: version.to_owned(), notes: notes.to_owned(), assets };
    let bytes = serde_json::to_vec_pretty(&manifest)?;
    let signature = manifest::sign(secret, &bytes)?;
    // What was just written must be what the apps will accept.
    Manifest::verified(&public, &bytes, signature.as_bytes())?;
    std::fs::create_dir_all(out)?;
    std::fs::write(out.join(MANIFEST), &bytes)?;
    std::fs::write(out.join(SIGNATURE), &signature)?;
    for asset in &manifest.assets {
        println!("{} {} {}: {} bytes", asset.product, asset.os, asset.arch, asset.size);
    }
    println!("Wrote {MANIFEST} and {SIGNATURE} to {}. Upload both with the builds.", out.display());
    Ok(())
}

/// Reads `heyhand-PRODUCT-OS-ARCH[.exe|.zip]`.
fn parts(name: &str) -> Result<(&str, &str, &str)> {
    let stem = name.strip_suffix(".exe").or_else(|| name.strip_suffix(".zip")).unwrap_or(name);
    let mut fields = stem.splitn(4, '-');
    let found = (fields.next(), fields.next(), fields.next(), fields.next());
    let (Some("heyhand"), Some(product), Some(os), Some(arch)) = found else {
        bail!("{name} is not named heyhand-PRODUCT-OS-ARCH");
    };
    if !matches!(product, "app" | "agent")
        || !matches!(os, "windows" | "macos" | "linux")
        || !matches!(arch, "x86_64" | "aarch64")
    {
        bail!("{name} is not named for a product (app, agent), a system (windows, macos, linux) and x86_64 or aarch64");
    }
    let ending = match os {
        "windows" => ".exe",
        "macos" => ".zip",
        _ => "",
    };
    if name != format!("{stem}{ending}") {
        bail!("{name} should end in {ending:?} for {os}");
    }
    Ok((product, os, arch))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_are_told_apart_by_name() {
        assert_eq!(parts("heyhand-agent-windows-x86_64.exe").unwrap(), ("agent", "windows", "x86_64"));
        assert_eq!(parts("heyhand-app-macos-aarch64.zip").unwrap(), ("app", "macos", "aarch64"));
        assert_eq!(parts("heyhand-agent-linux-x86_64").unwrap(), ("agent", "linux", "x86_64"));
        for bad in
            ["heyhand-agent.exe", "heyhand-agent-windows-x86_64", "heyhand-cli-linux-x86_64", "agent-linux-x86_64"]
        {
            assert!(parts(bad).is_err(), "{bad}");
        }
    }
}
