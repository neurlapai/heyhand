//! MCP over stdio for programs that start their tools as a command: a bridge
//! to the Heyhand app running on this computer. Nothing is decided here. Every
//! message goes to the app, which asks the user, knows the remote computers
//! and shows what is done; this end holds no pairing and reaches no remote
//! computer by itself.
//!
//! The app says where it listens in a file only its user can read
//! ([`publish`]), so there is no address to copy into the AI program.

use crate::mcp;
use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// The file in the app's folder that says where its MCP server is.
pub const ENDPOINT: &str = "mcp-endpoint.json";
/// The header that carries an MCP session's id.
const SESSION: &str = "Mcp-Session-Id";
/// Longer than any tool takes: the longest `wait`, or the user thinking about a request.
const PATIENCE: Duration = Duration::from_secs(10 * 60);
/// The most one answer may hold: a screenshot is a few megabytes.
const ANSWER_MAX: u64 = 64 << 20;
/// How long what is still being answered is waited for once the program has closed its end.
const LAST_WORDS: Duration = Duration::from_secs(2);
const NOT_OPEN: &str = "Heyhand is not open on this computer. Ask the user to open the Heyhand app, then try again.";

/// Where a running app answers MCP.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Endpoint {
    /// The address with its secret.
    pub url: String,
    /// Different each time the app starts, so a session from before is not taken for a live one.
    pub instance: String,
}

/// The app's word that it is running, taken back when dropped.
pub struct Published {
    path: PathBuf,
    instance: String,
}

/// Writes where the app answers MCP into its folder, for [`serve`] to find.
pub fn publish(dir: &Path, url: &str) -> Result<Published> {
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
    let instance = format!("{}-{nanos}", std::process::id());
    let endpoint = Endpoint { url: url.to_owned(), instance: instance.clone() };
    let path = dir.join(ENDPOINT);
    // Whole or not at all: a bridge may read it at any moment.
    let fresh = dir.join(format!("{ENDPOINT}.new"));
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let written = options.open(&fresh).and_then(|mut file| file.write_all(&serde_json::to_vec(&endpoint)?));
    written
        .and_then(|()| std::fs::rename(&fresh, &path))
        .with_context(|| format!("cannot write {}", path.display()))?;
    Ok(Published { path, instance })
}

impl Drop for Published {
    fn drop(&mut self) {
        // Not the word of a copy of the app started since.
        if read(&self.path).is_some_and(|endpoint| endpoint.instance == self.instance) {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

fn read(path: &Path) -> Option<Endpoint> {
    serde_json::from_slice(&std::fs::read(path).ok()?).ok()
}

/// One AI program's line to the app.
pub struct Bridge {
    file: PathBuf,
    http: ureq::Agent,
    told: Mutex<Told>,
}

/// What the two ends have told each other.
#[derive(Default)]
struct Told {
    /// The program's hello, to say again to an app started since.
    hello: Option<String>,
    /// The session the app gave, and the instance of the app that gave it.
    session: Option<(String, String)>,
}

impl Bridge {
    /// A bridge to the app whose folder is `dir`.
    pub fn new(dir: &Path) -> Self {
        let config = ureq::Agent::config_builder()
            .timeout_connect(Some(Duration::from_secs(3)))
            .timeout_global(Some(PATIENCE))
            // The app is on this machine: never by way of a proxy.
            .proxy(None)
            .http_status_as_error(false)
            .build();
        Self { file: dir.join(ENDPOINT), http: config.into(), told: Mutex::default() }
    }

    fn told(&self) -> MutexGuard<'_, Told> {
        self.told.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Answers one JSON-RPC message with the app's answer. While the app is
    /// not running, the bridge answers what needs no app, and says of a tool
    /// call that the app has to be opened. `None` means nothing is sent back.
    ///
    /// Several messages may be answered at once, each on its own thread.
    pub fn answer(&self, line: &str) -> Option<Value> {
        let hello = is_hello(line);
        if hello {
            *self.told() = Told { hello: Some(line.to_owned()), session: None };
        }
        match self.forward(line, hello) {
            Ok(reply) => reply,
            Err(error) => {
                self.told().session = None;
                mcp::handle_text(line, &mut |_, _| bail!("{error:#}"))
            }
        }
    }

    fn forward(&self, line: &str, hello: bool) -> Result<Option<Value>> {
        let Some(endpoint) = read(&self.file) else { bail!(NOT_OPEN) };
        let session = {
            let mut told = self.told();
            // An app started since knows nothing of the session before.
            if told.session.as_ref().is_some_and(|(instance, _)| *instance != endpoint.instance) {
                told.session = None;
            }
            if told.session.is_none() && !hello {
                // Said while the others wait, so that they join the same session.
                if let Some(hello) = told.hello.clone() {
                    let (_, given) = self.post(&endpoint, &hello, None)?;
                    told.session = given.map(|id| (endpoint.instance.clone(), id));
                }
            }
            told.session.as_ref().map(|(_, id)| id.clone())
        };
        let (reply, given) = match self.post(&endpoint, line, session.as_deref()) {
            // The app no longer knows the session: say hello again, once.
            Err(error) if session.is_some() && !hello && error.is::<Unknown>() => {
                let mut told = self.told();
                let Some(again) = told.hello.clone() else { bail!(NOT_OPEN) };
                let (_, fresh) = self.post(&endpoint, &again, None)?;
                told.session = fresh.clone().map(|id| (endpoint.instance.clone(), id));
                drop(told);
                self.post(&endpoint, line, fresh.as_deref())?
            }
            other => other?,
        };
        if let Some(id) = given {
            self.told().session = Some((endpoint.instance.clone(), id));
        }
        Ok(reply)
    }

    /// Sends one message, and returns the answer with the session id the app gave, if it gave one.
    fn post(&self, endpoint: &Endpoint, body: &str, session: Option<&str>) -> Result<(Option<Value>, Option<String>)> {
        let mut request = self.http.post(&endpoint.url).header("Content-Type", "application/json");
        if let Some(id) = session {
            request = request.header(SESSION, id);
        }
        // Nothing answering there is an app that was closed without saying so.
        let mut response = request.send(body).map_err(|_| anyhow::anyhow!(NOT_OPEN))?;
        let given = response.headers().get(SESSION).and_then(|id| id.to_str().ok()).map(str::to_owned);
        let reply = match response.status().as_u16() {
            200 => {
                let text = response.body_mut().with_config().limit(ANSWER_MAX).read_to_string()?;
                Some(serde_json::from_str(&text).context("the Heyhand app gave an answer that is not JSON")?)
            }
            202 => None,
            // With a session, one the app no longer knows. Without, the secret
            // is not this app's: the file is from another one.
            404 if session.is_some() => return Err(Unknown.into()),
            404 => bail!(NOT_OPEN),
            other => bail!("the Heyhand app answered with status {other}"),
        };
        Ok((reply, given))
    }

    /// Ends the session, which gives back any remote computer the program was
    /// let onto, and ends a request for one that is still waiting.
    pub fn close(&self) {
        let session = self.told().session.take();
        let (Some((instance, id)), Some(endpoint)) = (session, read(&self.file)) else { return };
        if instance == endpoint.instance {
            let _ = self.http.delete(&endpoint.url).header(SESSION, &id).call();
        }
    }
}

/// The app does not know the session it was given.
#[derive(Debug)]
struct Unknown;

impl std::fmt::Display for Unknown {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(NOT_OPEN)
    }
}

impl std::error::Error for Unknown {}

fn is_hello(line: &str) -> bool {
    serde_json::from_str::<Value>(line)
        .is_ok_and(|message| message.get("method").and_then(Value::as_str) == Some("initialize"))
}

/// Serves MCP on stdin and stdout until stdin closes, by way of the app whose folder is `dir`.
///
/// A message does not wait for the one before it: a request the user has not
/// answered yet must not hold up what the program sends meanwhile.
pub fn serve(dir: &Path) -> Result<()> {
    let bridge = Arc::new(Bridge::new(dir));
    let say = |reply: Value| -> std::io::Result<()> {
        let mut stdout = std::io::stdout().lock();
        writeln!(stdout, "{reply}")?;
        stdout.flush()
    };
    let mut result = Ok(());
    let answering = Arc::new(AtomicUsize::new(0));
    for line in std::io::stdin().lock().lines() {
        let line = match line {
            Ok(line) => line,
            Err(error) => {
                result = Err(error.into());
                break;
            }
        };
        if line.trim().is_empty() {
            continue;
        }
        // The hello comes first and alone, so everything after is in its session.
        if is_hello(&line) {
            if let Some(reply) = bridge.answer(&line) {
                if let Err(error) = say(reply) {
                    result = Err(error.into());
                    break;
                }
            }
            continue;
        }
        let (bridge, answering) = (bridge.clone(), answering.clone());
        answering.fetch_add(1, Ordering::SeqCst);
        std::thread::spawn(move || {
            if let Some(reply) = bridge.answer(&line) {
                // The program may be gone by now: then there is nobody to tell.
                let _ = say(reply);
            }
            answering.fetch_sub(1, Ordering::SeqCst);
        });
    }
    // The program closed its end. What it asked just before still gets its
    // answer; what waits longer, such as a request the user has not answered,
    // is ended with the session.
    let closed = Instant::now();
    while answering.load(Ordering::SeqCst) > 0 && closed.elapsed() < LAST_WORDS {
        std::thread::sleep(Duration::from_millis(10));
    }
    bridge.close();
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::io::Read;
    use std::net::TcpListener;

    fn folder(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("heyhand-bridge-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// An app that notes what it is sent: `(method, session header, body)`.
    type Seen = Arc<Mutex<Vec<(String, Option<String>, String)>>>;

    fn app(dir: &Path, session: &'static str) -> (Published, Seen) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/mcp/secret", listener.local_addr().unwrap());
        let seen = Seen::default();
        let noted = seen.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { return };
                let mut request = Vec::new();
                let mut byte = [0u8; 1];
                while !request.ends_with(b"\r\n\r\n") && stream.read(&mut byte).is_ok_and(|n| n == 1) {
                    request.push(byte[0]);
                }
                let head = String::from_utf8_lossy(&request).to_string();
                let field = |name: &str| {
                    let line = head.lines().find(|line| line.to_ascii_lowercase().starts_with(&format!("{name}:")))?;
                    Some(line.split_once(':')?.1.trim().to_owned())
                };
                let mut body = vec![0u8; field("content-length").and_then(|n| n.parse().ok()).unwrap_or(0)];
                stream.read_exact(&mut body).unwrap();
                let body = String::from_utf8(body).unwrap();
                let method = head.split(' ').next().unwrap_or_default().to_owned();
                noted.lock().unwrap().push((method, field("mcp-session-id"), body.clone()));
                let message: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
                let hello = message["method"] == "initialize";
                let answer = json!({ "jsonrpc": "2.0", "id": message["id"], "result": { "from": "app" } }).to_string();
                let extra = if hello { format!("Mcp-Session-Id: {session}\r\n") } else { String::new() };
                let reply = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n{extra}Content-Length: {}\r\nConnection: close\r\n\r\n{answer}",
                    answer.len()
                );
                let _ = stream.write_all(reply.as_bytes());
            }
        });
        (publish(dir, &url).unwrap(), seen)
    }

    const HELLO: &str = r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","clientInfo":{"name":"codex"}}}"#;
    const CALL: &str =
        r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"screenshot","arguments":{}}}"#;

    #[test]
    fn without_the_app_it_still_answers_and_says_to_open_it() {
        let dir = folder("closed");
        let bridge = Bridge::new(&dir);
        let hello = bridge.answer(HELLO).unwrap();
        assert_eq!(hello["result"]["serverInfo"]["name"], "heyhand");
        let tools = bridge.answer(r#"{"jsonrpc":"2.0","id":3,"method":"tools/list"}"#).unwrap();
        assert!(tools["result"]["tools"].as_array().is_some_and(|tools| !tools.is_empty()));
        let call = bridge.answer(CALL).unwrap();
        assert_eq!(call["result"]["isError"], true);
        assert!(call["result"]["content"][0]["text"].as_str().unwrap().contains("not open"), "{call}");
        assert!(bridge.answer(r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#).is_none());
    }

    #[test]
    fn every_message_goes_to_the_app_in_one_session() {
        let dir = folder("open");
        let (published, seen) = app(&dir, "first");
        let bridge = Bridge::new(&dir);
        assert_eq!(bridge.answer(HELLO).unwrap()["result"]["from"], "app");
        assert_eq!(bridge.answer(CALL).unwrap()["result"]["from"], "app");
        bridge.close();
        let seen = seen.lock().unwrap().clone();
        let told: Vec<(&str, Option<&str>)> = seen.iter().map(|(m, s, _)| (m.as_str(), s.as_deref())).collect();
        assert_eq!(told, [("POST", None), ("POST", Some("first")), ("DELETE", Some("first"))]);
        assert_eq!(seen[1].2, CALL);
        drop(published);
        assert!(!dir.join(ENDPOINT).exists(), "the app takes its word back when it closes");
    }

    #[test]
    fn an_app_started_since_is_told_who_is_calling_again() {
        let dir = folder("restarted");
        let (first, _) = app(&dir, "first");
        let bridge = Bridge::new(&dir);
        bridge.answer(HELLO).unwrap();
        // The app closes, and a tool call finds nobody.
        drop(first);
        assert_eq!(bridge.answer(CALL).unwrap()["result"]["isError"], true);
        // It is opened again: the next call says hello first, and uses the new session.
        let (_second, seen) = app(&dir, "second");
        assert_eq!(bridge.answer(CALL).unwrap()["result"]["from"], "app");
        let seen = seen.lock().unwrap().clone();
        assert_eq!(seen.len(), 2);
        assert_eq!((seen[0].1.as_deref(), seen[0].2.as_str()), (None, HELLO));
        assert_eq!((seen[1].1.as_deref(), seen[1].2.as_str()), (Some("second"), CALL));
    }
}
