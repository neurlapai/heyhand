//! MCP over HTTP, on this machine only. The AI is given one URL; its tool
//! calls arrive here and go through the app, so the window shows them.

use crate::{devices, session};
use anyhow::{anyhow, Context, Result};
use heyhand_cli::mcp;
use serde_json::Value;
use std::collections::HashMap;
use std::io::Read;
use std::sync::{Arc, Mutex};
use tiny_http::{Header, Method, Request, Response, Server};

const MAX_BODY: u64 = 1 << 20;

/// The devices tool calls go to.
pub type Target = devices::Shared;

/// The header that carries an MCP session's id, given out in answer to `initialize`.
const SESSION: &str = "Mcp-Session-Id";
/// The most sessions remembered. An AI program opens one each time it starts.
const SESSIONS_MAX: usize = 256;

/// The MCP sessions given out, each with what the program behind it calls
/// itself, and the order they began in.
#[derive(Default)]
struct Book {
    known: HashMap<String, (u64, Option<String>)>,
    begun: u64,
}

type Sessions = Arc<Mutex<Book>>;

impl Book {
    /// Notes a session that begins, letting go of the oldest when there are too many.
    fn begin(&mut self, id: String, client: Option<String>) {
        if self.known.len() >= SESSIONS_MAX {
            if let Some(oldest) = self.known.iter().min_by_key(|(_, (order, _))| *order).map(|(id, _)| id.clone()) {
                self.known.remove(&oldest);
            }
        }
        self.begun += 1;
        self.known.insert(id, (self.begun, client));
    }

    /// Whose message this is. A tool call is only taken in a session given
    /// out here: access to a remote computer belongs to one session, so a
    /// call that names none, or one of its own making, is nobody's. The
    /// refusals are the ones MCP gives them, as HTTP statuses.
    fn caller(&self, given: Option<&str>, tool_call: bool) -> Result<devices::Caller, u16> {
        match given.and_then(|id| Some((id, self.known.get(id)?))) {
            Some((id, (_, client))) => Ok(devices::Caller { session: id.to_owned(), client: client.clone() }),
            None if !tool_call => Ok(devices::Caller { session: String::new(), client: None }),
            // The program has to say hello again.
            None if given.is_some() => Err(404),
            None => Err(400),
        }
    }
}

/// Starts the server and returns the URL to give to an AI.
pub fn start(port: u16, token: &str, target: Target) -> Result<String> {
    let server = Server::http(("127.0.0.1", port))
        .map_err(|e| anyhow!("{e}"))
        .with_context(|| format!("cannot serve MCP on 127.0.0.1:{port}"))?;
    let path = format!("/mcp/{token}");
    let url = format!("http://127.0.0.1:{port}{path}");
    let sessions = Sessions::default();
    std::thread::spawn(move || {
        for request in server.incoming_requests() {
            let (path, target, sessions) = (path.clone(), target.clone(), sessions.clone());
            // One thread per request: a long `wait` must not hold up the next message.
            std::thread::spawn(move || answer(request, &path, &target, &sessions));
        }
    });
    Ok(url)
}

fn answer(mut request: Request, path: &str, target: &Target, sessions: &Sessions) {
    let given = request.headers().iter().find(|h| h.field.equiv(SESSION)).map(|h| h.value.as_str().to_owned());
    let given = given.filter(|id| id.len() <= 64 && id.chars().all(|c| c.is_ascii_alphanumeric()));
    let plain = |status: u16, text: &str| Response::from_string(text).with_status_code(status).boxed();
    // The secret in the path is what admits a client.
    let response = if !heyhand_core::constant_time_eq(request.url().as_bytes(), path.as_bytes()) {
        plain(404, "not found")
    } else if !local_origin(&request) {
        // A web page in a browser on this machine must not be able to drive the remote computer.
        plain(403, "forbidden origin")
    } else if *request.method() == Method::Delete {
        // The AI program is closing its session: what it held is given back.
        if let Some(id) = &given {
            session::lock(sessions).known.remove(id);
            session::lock(target).forget_caller(id);
        }
        plain(200, "")
    } else if *request.method() != Method::Post {
        plain(405, "use POST").with_header(header("Allow", "POST, DELETE")).boxed()
    } else {
        let mut body = String::new();
        match request.as_reader().take(MAX_BODY).read_to_string(&mut body) {
            Err(_) => plain(400, "unreadable body"),
            Ok(_) => {
                // A hello starts a session, and says what the program is called.
                let message = serde_json::from_str::<Value>(&body).ok();
                let method = message.as_ref().and_then(|message| message.get("method")).and_then(Value::as_str);
                let started = message.as_ref().filter(|_| method == Some("initialize")).and_then(|message| {
                    let id = new_session()?;
                    session::lock(sessions).begin(id.clone(), mcp::client_name(message));
                    Some(id)
                });
                let id = started.as_deref().or(given.as_deref());
                let caller = session::lock(sessions).caller(id, method == Some("tools/call"));
                match caller {
                    Err(400) => plain(400, "a tool call needs the Mcp-Session-Id given in answer to initialize"),
                    Err(status) => plain(status, "unknown session: initialize again"),
                    Ok(caller) => {
                        let reply =
                            mcp::handle_text(&body, &mut |name, input| devices::run_tool(target, &caller, name, input));
                        match reply {
                            Some(reply) => {
                                let response = Response::from_string(reply.to_string())
                                    .with_header(header("Content-Type", "application/json"));
                                match &started {
                                    Some(id) => response.with_header(header(SESSION, id)).boxed(),
                                    None => response.boxed(),
                                }
                            }
                            // A notification: accepted, nothing to say.
                            None => Response::empty(202).boxed(),
                        }
                    }
                }
            }
        }
    };
    let _ = request.respond(response);
}

/// Whether the request is free of a foreign `Origin`. MCP clients send none;
/// browsers always send one for cross-site requests.
fn local_origin(request: &Request) -> bool {
    request.headers().iter().find(|h| h.field.equiv("Origin")).is_none_or(|origin| is_local(origin.value.as_str()))
}

fn is_local(origin: &str) -> bool {
    let host = origin.split_once("://").map_or(origin, |(_, rest)| rest);
    // Drop a port, but leave the colons of a bare IPv6 address alone.
    let host = match host.rsplit_once(':') {
        Some((name, port)) if !port.is_empty() && port.chars().all(|c| c.is_ascii_digit()) => name,
        _ => host,
    };
    matches!(host, "127.0.0.1" | "localhost" | "[::1]")
}

fn header(name: &str, value: &str) -> Header {
    Header::from_bytes(name.as_bytes(), value.as_bytes()).expect("the header is plain text")
}

/// An id for a new MCP session, which nobody else can guess.
fn new_session() -> Option<String> {
    let mut random = [0u8; 16];
    getrandom::getrandom(&mut random).ok()?;
    Some(hex::encode(random))
}

#[cfg(test)]
mod tests {
    use super::{is_local, Book, SESSIONS_MAX};

    #[test]
    fn a_tool_call_is_only_taken_in_a_session_given_out_here() {
        let mut book = Book::default();
        book.begin("abc".into(), Some("Codex".into()));
        let caller = book.caller(Some("abc"), true).unwrap();
        assert_eq!((caller.session.as_str(), caller.client.as_deref()), ("abc", Some("Codex")));
        // No session, or one of the program's own making: nobody's call.
        assert_eq!(book.caller(None, true).err(), Some(400));
        assert_eq!(book.caller(Some("made-up"), true).err(), Some(404));
        assert_eq!(book.caller(Some(""), true).err(), Some(404));
        // What uses no remote computer is answered all the same, as nobody in particular.
        let anyone = book.caller(None, false).unwrap();
        assert!(anyone.session.is_empty() && anyone.client.is_none());
        assert!(book.caller(Some("made-up"), false).unwrap().session.is_empty());
    }

    #[test]
    fn too_many_sessions_push_out_the_oldest_only() {
        let mut book = Book::default();
        for n in 0..=SESSIONS_MAX {
            book.begin(format!("s{n}"), None);
        }
        assert_eq!(book.known.len(), SESSIONS_MAX);
        assert_eq!(book.caller(Some("s0"), true).err(), Some(404));
        assert!(book.caller(Some("s1"), true).is_ok() && book.caller(Some(&format!("s{SESSIONS_MAX}")), true).is_ok());
    }

    #[test]
    fn only_this_machine_is_a_local_origin() {
        assert!(is_local("http://127.0.0.1:7891"));
        assert!(is_local("http://localhost"));
        assert!(is_local("http://[::1]:3000"));
        assert!(!is_local("https://example.com"));
        assert!(!is_local("http://localhost.example.com"));
        assert!(!is_local("null"));
    }
}
