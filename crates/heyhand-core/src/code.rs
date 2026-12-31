//! Pairing with a short code. The agent shows its address and a code; the app
//! asks for both and gets the pairing (certificate fingerprint and token) from
//! the agent itself.
//!
//! A short code cannot be sent or hashed for the other side to check: whoever
//! sits between the two could try every code against what it saw. So the two
//! sides run SPAKE2, a key exchange that gives them the same key only if they
//! used the same code, and gives anyone else one guess per attempt. Each side
//! then proves it has the key, over the fingerprint of the certificate the
//! connection used, which ties the code to this connection.

use anyhow::{anyhow, Result};
use sha2::{Digest, Sha256};
use spake2::{Ed25519Group, Identity, Password, Spake2};

/// Digits in a code.
pub const CODE_DIGITS: usize = 8;
/// The fewest and the most characters a password may have.
pub const PASSWORD_MIN: usize = 8;
pub const PASSWORD_MAX: usize = 128;

/// What a controller pairs with.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Secret {
    /// The code the agent shows, which changes each time it is used.
    #[default]
    Code,
    /// A password set at the agent, which stays until it is changed there.
    Password,
}

impl Secret {
    /// Which of the two `typed` is. A password is never all digits, so the
    /// two cannot be mistaken for each other.
    pub fn of(typed: &str) -> Result<Self> {
        if is_code(typed) {
            Ok(Self::Code)
        } else if let Err(why) = check_password(typed.trim()) {
            Err(anyhow!("enter the {CODE_DIGITS}-digit code the agent shows, or its password ({why})"))
        } else {
            Ok(Self::Password)
        }
    }

    /// `typed` as both sides put it into the key exchange.
    pub fn canonical(self, typed: &str) -> String {
        match self {
            Self::Code => normalize(typed),
            Self::Password => typed.trim().to_owned(),
        }
    }
}

/// Says what is wrong with `password` as a password for an agent, if anything is.
pub fn check_password(password: &str) -> std::result::Result<(), String> {
    let length = password.chars().count();
    if length < PASSWORD_MIN {
        Err(format!("a password has at least {PASSWORD_MIN} characters"))
    } else if length > PASSWORD_MAX {
        Err(format!("a password has at most {PASSWORD_MAX} characters"))
    } else if password.chars().all(|c| c.is_ascii_digit() || c.is_whitespace() || c == '-') {
        Err("a password needs something other than digits, so it cannot be taken for a code".to_owned())
    } else if password != password.trim() {
        Err("a password cannot begin or end with a space".to_owned())
    } else {
        Ok(())
    }
}

const APP: &[u8] = b"heyhand";
const AGENT: &[u8] = b"heyhand-agent";

/// Which end of the pairing this is.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Side {
    /// The controller, which starts.
    App,
    Agent,
}

/// One side of a key exchange in progress.
pub struct Exchange(Spake2<Ed25519Group>);

impl Exchange {
    /// Starts an exchange for `code`. The bytes go to the other side.
    pub fn start(code: &str, side: Side) -> (Self, Vec<u8>) {
        Self::start_with(Secret::Code, code, side)
    }

    /// Starts an exchange for a code or a password.
    pub fn start_with(kind: Secret, secret: &str, side: Side) -> (Self, Vec<u8>) {
        let password = Password::new(kind.canonical(secret));
        let (app, agent) = (Identity::new(APP), Identity::new(AGENT));
        let (state, message) = match side {
            Side::App => Spake2::start_a(&password, &app, &agent),
            Side::Agent => Spake2::start_b(&password, &app, &agent),
        };
        (Self(state), message)
    }

    /// Takes the other side's bytes and gives the key. The keys of the two
    /// sides are equal only if their codes were.
    pub fn finish(self, their_message: &[u8]) -> Result<Vec<u8>> {
        self.0.finish(their_message).map_err(|_| anyhow!("the other side sent a malformed pairing message"))
    }
}

/// What `side` sends to show it has `key`, for the connection whose
/// certificate has `fingerprint`.
pub fn proof(key: &[u8], side: Side, fingerprint: &[u8; 32]) -> [u8; 32] {
    let mut hash = Sha256::new();
    hash.update(b"rcu pairing proof v1");
    hash.update(match side {
        Side::App => APP,
        Side::Agent => AGENT,
    });
    hash.update(fingerprint);
    hash.update(key);
    hash.finalize().into()
}

/// A code as typed, without the spaces and dashes people add.
pub fn normalize(code: &str) -> String {
    code.chars().filter(|c| !c.is_whitespace() && *c != '-').collect()
}

/// Whether `code` has the shape of a code.
pub fn is_code(code: &str) -> bool {
    let code = normalize(code);
    code.len() == CODE_DIGITS && code.bytes().all(|b| b.is_ascii_digit())
}

/// A new random code.
pub fn generate() -> Result<String> {
    let limit = 10u32.pow(CODE_DIGITS as u32);
    loop {
        let mut bytes = [0u8; 4];
        getrandom::getrandom(&mut bytes).map_err(|e| anyhow!("no random source: {e}"))?;
        let n = u32::from_le_bytes(bytes);
        // Drop the top of the range, so every code is equally likely.
        if n < u32::MAX - u32::MAX % limit {
            return Ok(format!("{:0width$}", n % limit, width = CODE_DIGITS));
        }
    }
}

/// A code in two groups, as shown to people.
pub fn display(code: &str) -> String {
    let code = normalize(code);
    match code.len() {
        CODE_DIGITS => format!("{} {}", &code[..CODE_DIGITS / 2], &code[CODE_DIGITS / 2..]),
        _ => code,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keys(app_code: &str, agent_code: &str) -> (Vec<u8>, Vec<u8>) {
        let (app, to_agent) = Exchange::start(app_code, Side::App);
        let (agent, to_app) = Exchange::start(agent_code, Side::Agent);
        (app.finish(&to_app).unwrap(), agent.finish(&to_agent).unwrap())
    }

    #[test]
    fn the_same_code_gives_the_same_key() {
        let (app, agent) = keys("1234 5678", "12345678");
        assert_eq!(app, agent);
        let fingerprint = [7u8; 32];
        assert_eq!(proof(&app, Side::App, &fingerprint), proof(&agent, Side::App, &fingerprint));
    }

    #[test]
    fn a_wrong_code_gives_different_keys() {
        let (app, agent) = keys("12345678", "12345679");
        assert_ne!(app, agent);
    }

    #[test]
    fn a_proof_is_for_one_side_and_one_certificate() {
        let (key, _) = keys("12345678", "12345678");
        let proof_here = proof(&key, Side::App, &[1; 32]);
        assert_ne!(proof_here, proof(&key, Side::Agent, &[1; 32]), "cannot be echoed back");
        assert_ne!(proof_here, proof(&key, Side::App, &[2; 32]), "cannot be moved to another connection");
    }

    #[test]
    fn a_password_is_told_from_a_code() {
        assert_eq!(Secret::of("1234 5678").unwrap(), Secret::Code);
        assert_eq!(Secret::of("correct horse").unwrap(), Secret::Password);
        assert_eq!(Secret::of("1234567a").unwrap(), Secret::Password);
        assert!(Secret::of("short").is_err());
        assert!(Secret::of("123456789").is_err(), "nine digits are neither");
        assert!(check_password("12345678").is_err() && check_password("1234-5678-90").is_err());
        assert!(check_password(" padded pass").is_err());
        assert!(check_password("pass word 1").is_ok(), "spaces inside are part of it");
    }

    #[test]
    fn a_password_is_used_as_typed() {
        let (app, to_agent) = Exchange::start_with(Secret::Password, " blue-sky 42 ", Side::App);
        let (agent, to_app) = Exchange::start_with(Secret::Password, "blue-sky 42", Side::Agent);
        assert_eq!(app.finish(&to_app).unwrap(), agent.finish(&to_agent).unwrap(), "only the ends are trimmed");
        let (app, to_agent) = Exchange::start_with(Secret::Password, "bluesky42", Side::App);
        let (agent, to_app) = Exchange::start_with(Secret::Password, "blue-sky 42", Side::Agent);
        assert_ne!(app.finish(&to_app).unwrap(), agent.finish(&to_agent).unwrap(), "dashes and spaces count");
    }

    #[test]
    fn garbage_is_refused() {
        let (app, _) = Exchange::start("12345678", Side::App);
        assert!(app.finish(b"not a point").is_err());
    }

    #[test]
    fn codes_are_eight_digits() {
        for _ in 0..50 {
            let code = generate().unwrap();
            assert!(is_code(&code), "{code}");
        }
        assert!(is_code("1234-5678") && is_code(" 1234 5678 "));
        assert!(!is_code("1234567") && !is_code("1234567a") && !is_code("heyhand://x"));
        assert_eq!(display("12345678"), "1234 5678");
    }
}
