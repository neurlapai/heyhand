//! Blocking client for a `heyhand-host`.

use crate::code::{proof, Exchange, Secret, Side};
use crate::pairing::Pairing;
use crate::{read_frame, read_json, write_json, ImageFormat, Request, Response};
use crate::{MAX_RESPONSE_FRAME, PROTOCOL_VERSION, TLS_SERVER_NAME};
use anyhow::{anyhow, bail, Context, Result};
use rustls::pki_types::ServerName;
use rustls::{ClientConnection, StreamOwned};
use std::net::{TcpStream, ToSocketAddrs};
use std::time::Duration;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const IO_TIMEOUT: Duration = Duration::from_secs(60);
/// The longest a host may take to type one character.
const TYPING_ALLOWANCE: Duration = Duration::from_millis(100);

#[derive(Debug, Clone)]
pub struct HostInfo {
    pub width: u32,
    pub height: u32,
    pub backend: String,
    pub controls: bool,
    pub level: crate::Level,
    /// What the remote computer calls itself, if its agent says.
    pub name: String,
}

/// A failed exchange leaves the stream unusable. Callers must not replay input.
#[derive(Debug)]
pub struct ConnectionLost;

impl std::fmt::Display for ConnectionLost {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("lost the connection to the host")
    }
}

pub struct Screenshot {
    pub width: u32,
    pub height: u32,
    pub format: ImageFormat,
    /// The encoded image, in `format`.
    pub data: Vec<u8>,
    /// Where the mouse pointer was at capture, in display pixels.
    pub pointer: Option<[i32; 2]>,
}

/// Pairs with the agent at `host` using the code it shows or the password
/// set there, and returns what a controller needs to connect from then on.
pub fn pair(host: &str, port: u16, code: &str) -> Result<Pairing> {
    let with = Secret::of(code)?;
    let tcp = dial(host, port)?;
    let tls = ClientConnection::new(
        crate::tls::client_config_unpinned()?,
        ServerName::try_from(TLS_SERVER_NAME)?.to_owned(),
    )?;
    let mut stream = StreamOwned::new(tls, tcp);

    let (exchange, message) = Exchange::start_with(with, code, Side::App);
    let pair = Request::Pair { version: PROTOCOL_VERSION, message: hex::encode(message), with };
    write_json(&mut stream, &pair).context("TLS handshake with the host failed")?;
    let theirs = match read_json(&mut stream, MAX_RESPONSE_FRAME).context("lost the connection to the host")? {
        Response::Pair { message } => hex::decode(message).context("the host sent a malformed pairing message")?,
        Response::Error { message } => bail!("the host refused to pair: {message}"),
        other => bail!("unexpected answer to pair: {other:?}"),
    };
    let key = exchange.finish(&theirs)?;
    // The certificate this connection really used: an impostor in the middle
    // would have shown its own, and then the two proofs cannot match.
    let fingerprint = stream
        .conn
        .peer_certificates()
        .and_then(|certs| certs.first())
        .map(|cert| crate::tls::fingerprint(cert))
        .ok_or_else(|| anyhow!("the host showed no certificate"))?;

    let confirm = Request::PairConfirm { proof: hex::encode(proof(&key, Side::App, &fingerprint)) };
    write_json(&mut stream, &confirm).context("lost the connection to the host")?;
    match read_json(&mut stream, MAX_RESPONSE_FRAME).context("lost the connection to the host")? {
        Response::Paired { proof: theirs, token } => {
            let expected = hex::encode(proof(&key, Side::Agent, &fingerprint));
            if !crate::constant_time_eq(theirs.as_bytes(), expected.as_bytes()) {
                bail!("the computer that answered does not know the code: it is not the agent");
            }
            Ok(Pairing { host: host.to_owned(), port, fingerprint, token })
        }
        Response::Error { message } if message == "wrong code" => match with {
            Secret::Code => bail!("Wrong code. Check the code in the agent's window: it changes each time it is used"),
            // An agent from before passwords takes whatever is sent for a code.
            Secret::Password => bail!("Wrong password, or the agent on that computer has none set"),
        },
        Response::Error { message } => bail!("{message}"),
        other => bail!("unexpected answer to pair: {other:?}"),
    }
}

fn dial(host: &str, port: u16) -> Result<TcpStream> {
    let addr = (host, port)
        .to_socket_addrs()
        .with_context(|| format!("cannot resolve {host}"))?
        .next()
        .ok_or_else(|| anyhow!("{host} has no address"))?;
    let tcp = TcpStream::connect_timeout(&addr, CONNECT_TIMEOUT)
        .with_context(|| format!("cannot reach the host at {addr}"))?;
    tcp.set_nodelay(true)?;
    tcp.set_read_timeout(Some(IO_TIMEOUT))?;
    tcp.set_write_timeout(Some(IO_TIMEOUT))?;
    Ok(tcp)
}

pub struct Connection {
    stream: StreamOwned<ClientConnection, TcpStream>,
    info: HostInfo,
}

impl Connection {
    /// Connects to watch: the agent is not told of anyone acting.
    pub fn connect(pairing: &Pairing) -> Result<Self> {
        Self::connect_as(pairing, None)
    }

    /// Connects on behalf of `controller`, which the agent shows to the
    /// person at the remote computer for as long as the connection is open.
    pub fn connect_as(pairing: &Pairing, controller: Option<&str>) -> Result<Self> {
        Self::connect_with(pairing, controller, crate::Level::Full)
    }

    pub fn connect_with(pairing: &Pairing, controller: Option<&str>, level: crate::Level) -> Result<Self> {
        let tcp = dial(&pairing.host, pairing.port)?;

        let config = crate::tls::client_config(pairing.fingerprint)?;
        let tls = ClientConnection::new(config, ServerName::try_from(TLS_SERVER_NAME)?.to_owned())?;
        let mut stream = StreamOwned::new(tls, tcp);

        let hello = Request::Hello {
            version: PROTOCOL_VERSION,
            token: pairing.token.clone(),
            controller: controller.map(str::to_owned),
            level,
        };
        write_json(&mut stream, &hello).context("TLS handshake with the host failed")?;
        let info = match read_json(&mut stream, MAX_RESPONSE_FRAME)? {
            Response::Hello { version, width, height, backend, name, controls, level: ceiling } => {
                if version != PROTOCOL_VERSION {
                    bail!("the host speaks protocol {version}, this client {PROTOCOL_VERSION}");
                }
                HostInfo { width, height, backend, name, controls, level: level.min(ceiling) }
            }
            Response::Error { message } => bail!("the host refused the connection: {message}"),
            other => bail!("unexpected answer to hello: {other:?}"),
        };
        Ok(Self { stream, info })
    }

    pub fn info(&self) -> &HostInfo {
        &self.info
    }

    /// Sends a request whose answer is `Ok`.
    pub fn act(&mut self, request: &Request) -> Result<()> {
        match self.call(request)? {
            Response::Ok => Ok(()),
            other => bail!("unexpected answer: {other:?}"),
        }
    }

    pub fn system_info(&mut self) -> Result<serde_json::Value> {
        match self.call(&Request::SystemInfo)? {
            Response::SystemInfo { details } => Ok(details),
            _ => bail!("unexpected system info response"),
        }
    }

    pub fn cursor_position(&mut self) -> Result<(i32, i32)> {
        match self.call(&Request::CursorPosition)? {
            Response::Position { x, y } => Ok((x, y)),
            other => bail!("unexpected answer: {other:?}"),
        }
    }

    pub fn screenshot(
        &mut self,
        region: Option<[i32; 4]>,
        max_size: Option<(u32, u32)>,
        cursor: bool,
        format: ImageFormat,
        plain: bool,
    ) -> Result<Screenshot> {
        let request = Request::Screenshot {
            region,
            max_width: max_size.map(|s| s.0),
            max_height: max_size.map(|s| s.1),
            cursor,
            format,
            plain,
        };
        match self.call(&request)? {
            Response::Image { width, height, format, pointer } => {
                let data = read_frame(&mut self.stream, MAX_RESPONSE_FRAME).context(ConnectionLost)?;
                Ok(Screenshot { width, height, format, data, pointer })
            }
            other => bail!("unexpected answer: {other:?}"),
        }
    }

    fn call(&mut self, request: &Request) -> Result<Response> {
        if !self.info.level.allows(request) {
            bail!("{} access does not allow this action", self.info.level.label());
        }
        if matches!(request, Request::PrivateLogin { .. } | Request::SystemInfo) && !self.info.controls {
            bail!("Update Heyhand Agent to use this feature");
        }
        // Typing and holding a key take as long as the text or the hold.
        let work = match request {
            Request::Type { text } => TYPING_ALLOWANCE * text.chars().count() as u32,
            Request::HoldKey { duration_ms, .. } => Duration::from_millis(*duration_ms),
            _ => Duration::ZERO,
        };
        self.stream.sock.set_read_timeout(Some(IO_TIMEOUT + work)).context(ConnectionLost)?;
        write_json(&mut self.stream, request).context(ConnectionLost)?;
        match read_json(&mut self.stream, MAX_RESPONSE_FRAME).context(ConnectionLost)? {
            Response::Error { message } => Err(anyhow!(message)),
            response => Ok(response),
        }
    }
}
