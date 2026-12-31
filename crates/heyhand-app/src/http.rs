//! MCP over HTTP, on this machine only. The AI is given one URL; its tool
//! calls arrive here and go through the app, so the window shows them.

use crate::session::Session;
use anyhow::{anyhow, Context, Result};
use heyhand_cli::mcp;
use std::io::Read;
use std::sync::{Arc, Mutex};
use tiny_http::{Header, Method, Request, Response, Server};

const MAX_BODY: u64 = 1 << 20;

/// The session tool calls go to, if the app is connected.
pub type Target = Arc<Mutex<Option<Arc<Session>>>>;

/// Starts the server and returns the URL to give to an AI.
pub fn start(port: u16, token: &str, target: Target) -> Result<String> {
    let server = Server::http(("127.0.0.1", port))
        .map_err(|e| anyhow!("{e}"))
        .with_context(|| format!("cannot serve MCP on 127.0.0.1:{port}"))?;
    let path = format!("/mcp/{token}");
    let url = format!("http://127.0.0.1:{port}{path}");
    std::thread::spawn(move || {
        for request in server.incoming_requests() {
            let (path, target) = (path.clone(), target.clone());
            // One thread per request: a long `wait` must not hold up the next message.
            std::thread::spawn(move || answer(request, &path, &target));
        }
    });
    Ok(url)
}

fn answer(mut request: Request, path: &str, target: &Target) {
    let plain = |status: u16, text: &str| Response::from_string(text).with_status_code(status).boxed();
    // The secret in the path is what admits a client.
    let response = if !heyhand_core::constant_time_eq(request.url().as_bytes(), path.as_bytes()) {
        plain(404, "not found")
    } else if !local_origin(&request) {
        // A web page in a browser on this machine must not be able to drive the remote computer.
        plain(403, "forbidden origin")
    } else if *request.method() != Method::Post {
        plain(405, "use POST").with_header(header("Allow", "POST")).boxed()
    } else {
        let mut body = String::new();
        match request.as_reader().take(MAX_BODY).read_to_string(&mut body) {
            Err(_) => plain(400, "unreadable body"),
            Ok(_) => {
                let session = crate::session::lock(target).clone();
                let reply = mcp::handle_text(&body, &mut |name, input| match &session {
                    Some(session) => session.run_tool(name, input),
                    None => Err(anyhow!("the app is not connected to a remote computer; ask the user to connect it")),
                });
                match reply {
                    Some(reply) => Response::from_string(reply.to_string())
                        .with_header(header("Content-Type", "application/json"))
                        .boxed(),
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
    Header::from_bytes(name.as_bytes(), value.as_bytes()).expect("a static header is valid")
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
