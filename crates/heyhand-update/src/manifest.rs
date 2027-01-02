//! What a release says about itself, and the check that it is genuine.
//!
//! A release carries a manifest, `heyhand-update.json`, and beside it the
//! manifest's Ed25519 signature. The apps accept a manifest only if the
//! signature fits the key they were built with, so whoever serves the files
//! cannot change what gets installed.

use anyhow::{anyhow, bail, Context, Result};
use aws_lc_rs::signature::{Ed25519KeyPair, KeyPair, UnparsedPublicKey, ED25519};
use serde::{Deserialize, Serialize};

/// The manifest's file name in a release.
pub const MANIFEST: &str = "heyhand-update.json";
/// The file with the manifest's signature, as hex.
pub const SIGNATURE: &str = "heyhand-update.json.sig";

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Manifest {
    /// The version the release brings, as `1.2.3`.
    pub version: String,
    /// Plain-text release notes displayed by both desktop apps.
    #[serde(default)]
    pub notes: String,
    pub assets: Vec<Asset>,
}

/// One downloadable build.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Asset {
    /// `app` or `agent`.
    pub product: String,
    /// `windows`, `macos` or `linux`.
    pub os: String,
    /// `x86_64` or `aarch64`.
    pub arch: String,
    pub url: String,
    /// The file's SHA-256, as hex.
    pub sha256: String,
    /// The file's size in bytes.
    pub size: u64,
}

impl Manifest {
    /// Reads a manifest, but only once its signature is known to fit `key`.
    pub fn verified(key: &str, manifest: &[u8], signature: &[u8]) -> Result<Manifest> {
        let key = hex::decode(key.trim()).context("the update key in this build is not hex")?;
        let signature = std::str::from_utf8(signature).ok().and_then(|text| hex::decode(text.trim()).ok());
        let signature = signature.ok_or_else(|| anyhow!("the update's signature is not readable"))?;
        UnparsedPublicKey::new(&ED25519, key)
            .verify(manifest, &signature)
            .map_err(|_| anyhow!("the update is not signed by Heyhand's release key"))?;
        serde_json::from_slice(manifest).context("the update's manifest is not readable")
    }

    /// The build for one product on one kind of machine.
    pub fn asset(&self, product: &str, os: &str, arch: &str) -> Option<&Asset> {
        self.assets.iter().find(|a| a.product == product && a.os == os && a.arch == arch)
    }
}

/// A version of three numbers, as `1.2.3`. Anything else is not a release.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Version(pub u64, pub u64, pub u64);

impl Version {
    pub fn parse(text: &str) -> Result<Version> {
        let mut parts = text.trim().split('.').map(|part| match part.bytes().all(|b| b.is_ascii_digit()) {
            true => part.parse::<u64>().ok(),
            false => None,
        });
        match (parts.next(), parts.next(), parts.next(), parts.next()) {
            (Some(Some(major)), Some(Some(minor)), Some(Some(patch)), None) => Ok(Version(major, minor, patch)),
            _ => bail!("{text:?} is not a version like 1.2.3"),
        }
    }
}

/// Makes a new signing key. Returned in the form [`sign`] takes; to be kept secret.
pub fn new_key() -> Result<Vec<u8>> {
    let key = Ed25519KeyPair::generate_pkcs8(&aws_lc_rs::rand::SystemRandom::new())
        .map_err(|_| anyhow!("cannot make a key"))?;
    Ok(key.as_ref().to_vec())
}

fn pair(secret: &[u8]) -> Result<Ed25519KeyPair> {
    Ed25519KeyPair::from_pkcs8(secret).map_err(|_| anyhow!("this is not a Heyhand signing key"))
}

/// The public half of a signing key, as the hex the apps are built with.
pub fn public_key(secret: &[u8]) -> Result<String> {
    Ok(hex::encode(pair(secret)?.public_key().as_ref()))
}

/// Signs a manifest's bytes. The result is the content of the signature file.
pub fn sign(secret: &[u8], manifest: &[u8]) -> Result<String> {
    Ok(hex::encode(pair(secret)?.sign(manifest).as_ref()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn manifest() -> Vec<u8> {
        let asset = Asset {
            product: "agent".into(),
            os: "linux".into(),
            arch: "x86_64".into(),
            url: "https://example.com/heyhand-agent".into(),
            sha256: "00".repeat(32),
            size: 7,
        };
        serde_json::to_vec(&Manifest { version: "1.2.3".into(), notes: String::new(), assets: vec![asset] }).unwrap()
    }

    #[test]
    fn only_a_manifest_signed_with_the_key_is_read() {
        let (secret, other) = (new_key().unwrap(), new_key().unwrap());
        let key = public_key(&secret).unwrap();
        let bytes = manifest();
        let signature = sign(&secret, &bytes).unwrap();

        let read = Manifest::verified(&key, &bytes, signature.as_bytes()).unwrap();
        assert_eq!(read.version, "1.2.3");
        assert!(read.asset("agent", "linux", "x86_64").is_some());
        assert!(read.asset("app", "linux", "x86_64").is_none());

        // Signed by someone else.
        let forged = sign(&other, &bytes).unwrap();
        assert!(Manifest::verified(&key, &bytes, forged.as_bytes()).is_err());
        // Changed after signing.
        let mut changed = bytes.clone();
        let at = changed.iter().position(|b| *b == b'7').unwrap();
        changed[at] = b'8';
        assert!(Manifest::verified(&key, &changed, signature.as_bytes()).is_err());
        // No signature, and no key.
        assert!(Manifest::verified(&key, &bytes, b"").is_err());
        assert!(Manifest::verified("", &bytes, signature.as_bytes()).is_err());
    }

    #[test]
    fn versions_compare_by_number() {
        let v = |text| Version::parse(text).unwrap();
        assert!(v("0.10.0") > v("0.9.9"));
        assert!(v("1.0.0") > v("0.99.99"));
        assert_eq!(v("1.2.3"), v(" 1.2.3\n"));
        for bad in ["1.2", "1.2.3.4", "1.2.x", "v1.2.3", "1.2.3-beta", "", "1..3", "+1.2.3"] {
            assert!(Version::parse(bad).is_err(), "{bad}");
        }
    }
}
