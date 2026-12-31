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

/// What the program behind each MCP session calls itself. The entry under the
/// empty id is for programs that do not send the id back: the latest to say hello.
type Sessions = Arc<Mutex<HashMap<String, Option<String>>>>;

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
            session::lock(sessions).remove(id);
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
                let hello = serde_json::from_str::<Value>(&body)
                    .ok()
                    .filter(|message| message.get("method").and_then(Value::as_str) == Some("initialize"));
                let started = hello.as_ref().and_then(|message| {
                    let id = new_session()?;
                    let name = mcp::client_name(message);
                    let mut sessions = session::lock(sessions);
                    if sessions.len() >= SESSIONS_MAX {
                        sessions.clear();
                    }
                    sessions.insert(id.clone(), name.clone());
                    sessions.insert(String::new(), name);
                    Some(id)
                });
                let id = started.clone().or(given).unwrap_or_default();
                let client = session::lock(sessions).get(&id).cloned().flatten();
                let caller = devices::Caller { session: id, client };
                let reply = mcp::handle_text(&body, &mut |name, input| devices::run_tool(target, &caller, name, input));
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
    use super::is_local;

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
