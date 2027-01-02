//! Wire protocol shared by the controller (`heyhand-cli`) and the remote daemon (`heyhand-host`).
//!
//! A connection is TLS over TCP. Each message is a frame: a big-endian `u32`
//! length followed by that many bytes. Requests and responses are JSON frames;
//! a [`Response::Image`] is followed by one extra frame holding the image bytes.
//! All coordinates on the wire are pixels of the remote display.

pub mod client;
pub mod code;
pub mod pairing;
pub mod tls;

use serde::{Deserialize, Serialize};
use std::io::{self, Read, Write};

/// Existing wire message for a deliberate pause. The mirror can wait on the same connection.
pub const CONTROL_PAUSED: &str = "control is paused at the remote computer: someone there has to resume it";

pub const PROTECTED: &str =
    "Windows is locked or waiting for local approval. Wait for the user on the remote computer.";
pub const TAKEN_OVER: &str = "Local activity detected. Wait for the user to resume control in Heyhand Agent.";
pub const EMERGENCY: &str = "Emergency stop. The local user must resume and approve a new session.";
pub const PRIVATE: &str = "Private control in progress. Wait for the user to finish in Heyhand.";

/// Ordered by capability. The Agent always enforces its own upper bound.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Level {
    View,
    Mouse,
    #[default]
    Full,
}
impl Level {
    pub const ALL: [Level; 3] = [Self::View, Self::Mouse, Self::Full];
    pub fn label(self) -> &'static str {
        match self {
            Self::View => "View only",
            Self::Mouse => "Mouse only",
            Self::Full => "Full control",
        }
    }

    pub fn allows(self, request: &Request) -> bool {
        use Request::*;
        match request {
            Screenshot { .. } | CursorPosition | SystemInfo => true,
            Click { modifiers, .. } | Drag { modifiers, .. } | Scroll { modifiers, .. } => {
                self >= Self::Mouse && (modifiers.is_none() || self == Self::Full)
            }
            MouseMove { .. } | MouseDown { .. } | MouseUp { .. } => self >= Self::Mouse,
            Type { .. } | Key { .. } | HoldKey { .. } | PrivateLogin { .. } => self == Self::Full,
            _ => false,
        }
    }
}

pub const PROTOCOL_VERSION: u32 = 1;
pub const DEFAULT_PORT: u16 = 7890;
/// The name both sides put in the TLS handshake. Trust comes from the pinned
/// certificate fingerprint, not from this name.
pub const TLS_SERVER_NAME: &str = "rcu-host";

pub const MAX_REQUEST_FRAME: usize = 1 << 20;
pub const MAX_RESPONSE_FRAME: usize = 256 << 20;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Button {
    Left,
    Middle,
    Right,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ImageFormat {
    /// Lossless. What a model reads.
    #[default]
    Png,
    /// Smaller and faster to make. What a live view shows.
    Jpeg,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Request {
    /// Must be the first request. The host answers with [`Response::Hello`].
    Hello {
        version: u32,
        token: String,
        /// Who will act through this connection, such as `Claude Code`: the
        /// program the person at the controller let use this computer. Absent
        /// on a connection that only watches, and from a controller that does
        /// not say.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        controller: Option<String>,
        #[serde(default)]
        level: Level,
    },
    /// Sent first, in place of `Hello`, by a controller that has the code the
    /// agent shows and nothing else. `message` is its half of the key
    /// exchange, in hex. The host answers with [`Response::Pair`].
    Pair {
        version: u32,
        message: String,
        /// Whether the exchange was started with the code or with the
        /// agent's password.
        #[serde(default)]
        with: code::Secret,
    },
    /// Follows `Pair`: proof that the controller has the key. The host answers
    /// with [`Response::Paired`] and closes.
    PairConfirm {
        proof: String,
    },
    /// Captures the display, or `region` (`[x0, y0, x1, y1]`) of it. The image
    /// is scaled down to fit `max_width` x `max_height`, keeping its aspect.
    Screenshot {
        #[serde(default)]
        region: Option<[i32; 4]>,
        #[serde(default)]
        max_width: Option<u32>,
        #[serde(default)]
        max_height: Option<u32>,
        /// Draw the mouse pointer into the image.
        #[serde(default)]
        cursor: bool,
        #[serde(default)]
        format: ImageFormat,
        /// The picture is for the controlling program to work from, not to
        /// show a person: where the remote system cannot leave its on-screen
        /// indicator out of a capture by itself, it takes it off the screen
        /// for this one.
        #[serde(default)]
        plain: bool,
    },
    SystemInfo,
    PrivateLogin {
        begin: bool,
    },
    CursorPosition,
    MouseMove {
        x: i32,
        y: i32,
    },
    /// Clicks `count` times at `at`, or at the pointer when `at` is absent.
    /// `modifiers` is a `+`-joined list of keys held during the click.
    Click {
        #[serde(default)]
        at: Option<[i32; 2]>,
        button: Button,
        count: u8,
        #[serde(default)]
        modifiers: Option<String>,
    },
    MouseDown {
        button: Button,
    },
    MouseUp {
        button: Button,
    },
    Drag {
        from: [i32; 2],
        to: [i32; 2],
        button: Button,
        #[serde(default)]
        modifiers: Option<String>,
    },
    /// Wheel notches: positive `dy` scrolls down, positive `dx` scrolls right.
    Scroll {
        #[serde(default)]
        at: Option<[i32; 2]>,
        dx: i32,
        dy: i32,
        #[serde(default)]
        modifiers: Option<String>,
    },
    Type {
        text: String,
    },
    /// Presses a key or a `+`-joined combination such as `ctrl+s`.
    Key {
        combo: String,
        repeat: u32,
    },
    HoldKey {
        combo: String,
        duration_ms: u64,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Response {
    Ok,
    Hello {
        version: u32,
        width: u32,
        height: u32,
        backend: String,
        /// What the remote computer calls itself. Empty from an agent that does not say.
        #[serde(default)]
        name: String,
        #[serde(default)]
        controls: bool,
        #[serde(default)]
        level: Level,
    },
    SystemInfo {
        details: serde_json::Value,
    },
    /// The image bytes follow in the next frame. `pointer` is where the mouse
    /// pointer was at capture, in display pixels.
    Image {
        width: u32,
        height: u32,
        #[serde(default)]
        format: ImageFormat,
        #[serde(default)]
        pointer: Option<[i32; 2]>,
    },
    Position {
        x: i32,
        y: i32,
    },
    /// The host's half of the key exchange, in hex.
    Pair {
        message: String,
    },
    /// Proof that the host has the key, and the token to connect with.
    Paired {
        proof: String,
        token: String,
    },
    Error {
        message: String,
    },
}

pub fn write_frame(w: &mut impl Write, payload: &[u8]) -> io::Result<()> {
    let len =
        u32::try_from(payload.len()).map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "frame too large"))?;
    w.write_all(&len.to_be_bytes())?;
    w.write_all(payload)?;
    w.flush()
}

pub fn read_frame(r: &mut impl Read, max: usize) -> io::Result<Vec<u8>> {
    let mut len = [0u8; 4];
    r.read_exact(&mut len)?;
    let len = u32::from_be_bytes(len) as usize;
    if len > max {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("frame of {len} bytes is over the {max} byte limit"),
        ));
    }
    let mut buf = vec![0u8; len];
    r.read_exact(&mut buf)?;
    Ok(buf)
}

pub fn write_json(w: &mut impl Write, value: &impl Serialize) -> io::Result<()> {
    write_frame(w, &zeroize::Zeroizing::new(serde_json::to_vec(value)?))
}

pub fn read_json<T: for<'de> Deserialize<'de>>(r: &mut impl Read, max: usize) -> io::Result<T> {
    let frame = zeroize::Zeroizing::new(read_frame(r, max)?);
    serde_json::from_slice(&frame).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
}

/// The largest size with the aspect of `w` x `h` that fits `max_w` x `max_h`,
/// never larger than the source.
pub fn fit(w: u32, h: u32, max_w: u32, max_h: u32) -> (u32, u32) {
    let scale = (f64::from(max_w) / f64::from(w)).min(f64::from(max_h) / f64::from(h)).min(1.0);
    let side = |v: u32| ((f64::from(v) * scale).round() as u32).max(1);
    (side(w), side(h))
}

/// Compares two secrets without stopping at the first difference.
pub fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// Where a program of this project keeps its files: `name` under the user's
/// configuration directory, which on Windows is `%APPDATA%`. The first directory
/// found under one of the `former` names, which the program had under the
/// product's earlier names, is renamed to it.
pub fn config_dir(name: &str, former: &[&str]) -> Option<std::path::PathBuf> {
    use std::path::PathBuf;
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .or_else(|| std::env::var_os("APPDATA"))
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".config")))?;
    let dir = base.join(name);
    if !dir.exists() {
        if let Some(old) = former.iter().map(|old| base.join(old)).find(|old| old.is_dir()) {
            // If this fails the program starts afresh, as on a first run.
            let _ = std::fs::rename(&old, &dir);
        }
    }
    Some(dir)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn previous_agents_do_not_advertise_private_sign_in() {
        let response: Response =
            serde_json::from_str(r#"{"type":"hello","version":1,"width":800,"height":600,"backend":"test"}"#).unwrap();
        assert!(matches!(response, Response::Hello { controls: false, level: Level::Full, .. }));
        let request: Request = serde_json::from_str(r#"{"op":"hello","version":1,"token":"test"}"#).unwrap();
        assert!(matches!(request, Request::Hello { level: Level::Full, .. }));
    }

    #[test]
    fn frames_round_trip() {
        let mut buf = Vec::new();
        write_json(&mut buf, &Request::Key { combo: "ctrl+s".into(), repeat: 2 }).unwrap();
        let back: Request = read_json(&mut buf.as_slice(), MAX_REQUEST_FRAME).unwrap();
        assert!(matches!(back, Request::Key { combo, repeat: 2 } if combo == "ctrl+s"));
    }

    #[test]
    fn oversized_frame_is_refused() {
        let mut buf = Vec::new();
        write_frame(&mut buf, &[0u8; 64]).unwrap();
        assert!(read_frame(&mut buf.as_slice(), 16).is_err());
    }

    #[test]
    fn optional_request_fields_default() {
        let r: Request = serde_json::from_str(r#"{"op":"screenshot"}"#).unwrap();
        assert!(matches!(r, Request::Screenshot { region: None, cursor: false, .. }));
    }

    #[test]
    fn fits_within_bounds_keeping_aspect() {
        assert_eq!(fit(1920, 1080, 1280, 1280), (1280, 720));
        assert_eq!(fit(1080, 1920, 1280, 1280), (720, 1280));
        assert_eq!(fit(800, 600, 1280, 1280), (800, 600), "never enlarged");
        assert_eq!(fit(4000, 10, 100, 100), (100, 1));
    }

    #[test]
    fn secrets_compare() {
        assert!(constant_time_eq(b"abc", b"abc"));
        assert!(!constant_time_eq(b"abc", b"abd"));
        assert!(!constant_time_eq(b"abc", b"abcd"));
    }
}
