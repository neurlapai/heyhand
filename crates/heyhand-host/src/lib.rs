//! The agent's server, for the machine to be controlled. It serves screenshots
//! and injects mouse and keyboard input for a controller that presents the
//! token from the pairing URL. The `heyhand-host` and `heyhand-agent` programs run it.

mod arrow;
mod control;
mod info;
mod keys;
#[cfg(all(unix, not(target_os = "macos")))]
mod layout;
#[cfg(all(unix, not(target_os = "macos")))]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(all(unix, not(target_os = "macos")))]
mod wayland;
#[cfg(windows)]
mod windows;
#[cfg(all(unix, not(target_os = "macos")))]
mod x11;

use anyhow::{anyhow, bail, Context, Result};
use heyhand_core::code::{self, Exchange, Secret, Side};
use heyhand_core::pairing::Pairing;
use heyhand_core::{fit, read_json, write_frame, write_json, Button, ImageFormat, Request, Response};
use heyhand_core::{MAX_REQUEST_FRAME, PROTOCOL_VERSION};
use image::codecs::jpeg::JpegEncoder;
use image::codecs::png::{CompressionType, FilterType, PngEncoder};
use image::{imageops, ExtendedColorType, ImageEncoder};
#[cfg(all(unix, not(target_os = "macos")))]
use linux::Linux as Desktop;
#[cfg(target_os = "macos")]
use macos::MacOs as Desktop;
use rustls::{ServerConfig, ServerConnection, StreamOwned};
use std::net::{IpAddr, SocketAddr, TcpListener, TcpStream, UdpSocket};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
#[cfg(windows)]
use windows::Windows as Desktop;

#[cfg(windows)]
pub fn windows_protected() -> bool {
    windows::reachable().is_err()
}

const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
/// Pause before each attempt to pair with a code. Attempts are taken one at a
/// time, so this is how fast codes can be guessed.
const PAIR_DELAY: Duration = Duration::from_secs(1);
/// Wrong codes accepted before the code is replaced and pairing is locked.
const PAIR_TRIES: u32 = 5;
/// How long pairing is locked after that the first time; each time doubles it.
const FIRST_LOCK: Duration = Duration::from_secs(60);
const LONGEST_LOCK: Duration = Duration::from_secs(3600);
/// How long a controller has to answer in the middle of pairing.
const PAIR_ANSWER_TIMEOUT: Duration = Duration::from_secs(3);
/// Characters typed before other connections get a turn.
const TYPE_PIECE: usize = 16;
const MAX_HOLD: Duration = Duration::from_secs(60);
const MAX_TEXT_CHARS: usize = 20_000;
const MAX_REPEAT: u32 = 100;
const MAX_SCROLL: u32 = 100;
const JPEG_QUALITY: u8 = 75;

/// How to run the server. `Default` listens on every address, port 7890.
/// Tells why the screen is no longer shared, once it is not.
type Watch = Box<dyn Fn() -> Option<String> + Send + Sync>;

pub struct Config {
    /// Address to listen on.
    pub listen: SocketAddr,
    /// Host name or address to put in the pairing URL, if not this machine's
    /// address on its network.
    pub advertise: Option<String>,
    /// X display to control, if not `$DISPLAY`. Naming one chooses X11 even in a Wayland session.
    pub display: Option<String>,
    /// Use X11 even in a Wayland session, where it reaches XWayland applications only.
    pub x11: bool,
    /// Where the certificate, key and token are kept.
    pub state_dir: Option<PathBuf>,
    /// Replace the certificate and token.
    pub reset: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            listen: SocketAddr::from(([0, 0, 0, 0], heyhand_core::DEFAULT_PORT)),
            advertise: None,
            display: None,
            x11: false,
            state_dir: None,
            reset: false,
        }
    }
}

/// Something that happened on a connection, for whoever shows it to the person
/// at this machine.
#[derive(Clone, Debug)]
pub enum Event {
    /// A paired controller opened a connection. `controller` names who acts
    /// through it, if the controller said; a connection without one may only
    /// be there to watch the screen.
    Connected {
        peer: String,
        controller: Option<String>,
    },
    Disconnected {
        peer: String,
    },
    /// A request. `what` is the request itself, for a log; `summary` says it
    /// for a person. `watching` marks the requests that only look, `studying`
    /// those of them that look for the AI and not for the mirror, `pressing`
    /// those that press a mouse button.
    Action {
        peer: String,
        what: String,
        summary: String,
        watching: bool,
        studying: bool,
        pressing: bool,
    },
    /// A connection that was refused or broke.
    Failed {
        peer: String,
        error: String,
    },
    /// A controller paired using the code.
    Paired {
        peer: String,
    },
    /// The pairing code was replaced: after it was used, or after wrong guesses.
    NewCode {
        code: String,
    },
    /// Too many wrong codes: pairing with a code is refused for a while.
    PairingLocked {
        minutes: u64,
    },
}

struct Identity {
    cert: Vec<u8>,
    key: Vec<u8>,
    token: String,
}

struct Shared {
    desktop: Mutex<Desktop>,
    backend: &'static str,
    /// Tells why the screen is no longer shared, on a desktop that can stop the sharing.
    stopped: Mutex<Option<Watch>>,
    /// The display the server was asked to control, to open it again.
    #[cfg_attr(not(all(unix, not(target_os = "macos"))), allow(dead_code))]
    display: (Option<String>, bool),
    /// What a paired controller presents. Replacing it forgets them all.
    token: Mutex<String>,
    /// Counts replacements of the token, so open connections notice.
    generation: AtomicU64,
    state_dir: PathBuf,
    control: control::Control,
    /// Mouse buttons held down, with the connection that pressed each.
    held: Mutex<Vec<(u64, Button)>>,
    notify: Box<dyn Fn(Event) + Send + Sync>,
    /// Fingerprint of the certificate every connection is served with.
    fingerprint: [u8; 32],
    code: Mutex<CodeState>,
    /// Held for the length of one attempt to pair.
    pair_gate: Mutex<()>,
    /// A password controllers may pair with in place of the code, if one is set.
    password: Mutex<Option<String>>,
    /// Called before and after a capture that must show the screen plain.
    around_capture: Mutex<Option<Arc<AroundCapture>>>,
}

type AroundCapture = dyn Fn(bool) + Send + Sync;

/// Written on the mouse events the agent posts on macOS, so that whoever
/// watches the mouse can tell them from a person's.
pub const POSTED_MARK: i64 = 0x4845_5948;

/// The pairing code on show, and the wrong guesses made at it.
struct CodeState {
    code: String,
    wrong: u32,
    /// Lockouts in a row, without a pairing in between.
    locks: u32,
    locked_until: Option<Instant>,
}

impl Shared {
    fn code(&self) -> String {
        self.code.lock().unwrap_or_else(|e| e.into_inner()).code.clone()
    }

    fn token(&self) -> String {
        self.token.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Puts a new code on show. After wrong guesses (`lock`), pairing is also
    /// refused for a while, longer each time: otherwise a patient guesser
    /// would get there in the end.
    fn replace_code(&self, lock: bool) -> Result<()> {
        let code = code::generate()?;
        let locked = {
            let mut state = self.code.lock().unwrap_or_else(|e| e.into_inner());
            state.code = code.clone();
            state.wrong = 0;
            if lock {
                let wait = (FIRST_LOCK * 2u32.saturating_pow(state.locks)).min(LONGEST_LOCK);
                state.locks += 1;
                state.locked_until = Some(Instant::now() + wait);
                Some(wait)
            } else {
                state.locks = 0;
                state.locked_until = None;
                None
            }
        };
        (self.notify)(Event::NewCode { code });
        if let Some(wait) = locked {
            (self.notify)(Event::PairingLocked { minutes: wait.as_secs().div_ceil(60) });
        }
        Ok(())
    }

    /// How much longer pairing with a code is refused.
    fn pairing_locked(&self) -> Option<Duration> {
        let until = self.code.lock().unwrap_or_else(|e| e.into_inner()).locked_until?;
        Some(until.saturating_duration_since(Instant::now())).filter(|left| !left.is_zero())
    }

    /// Releases the buttons held by one connection, or by all of them.
    fn release(&self, connection: Option<u64>) {
        let mut held = self.held.lock().unwrap_or_else(|e| e.into_inner());
        let (mine, others) = held.drain(..).partition(|(id, _)| connection.is_none_or(|c| c == *id));
        *held = others;
        drop(held);
        let mine: Vec<(u64, Button)> = mine;
        for (_, button) in mine {
            let _ = lock(&self.desktop).button(button, false);
        }
    }
}

/// A running server. It keeps serving until the program ends.
pub struct Server {
    /// The pairing, apart from the token.
    pairing: Pairing,
    /// The address in the pairing URL.
    pub host: String,
    pub listen: SocketAddr,
    pub width: u32,
    pub height: u32,
    /// The kind of desktop being controlled.
    pub backend: &'static str,
    shared: Arc<Shared>,
}

impl Server {
    /// Opens the desktop, starts listening and returns. `notify` is called from
    /// the connections' threads.
    pub fn start(config: Config, notify: impl Fn(Event) + Send + Sync + 'static) -> Result<Self> {
        let state_dir = match config.state_dir {
            Some(dir) => dir,
            None => default_state_dir()?,
        };
        let identity = load_identity(&state_dir, config.reset)?;
        #[cfg(all(unix, not(target_os = "macos")))]
        let (desktop, backend, stopped) = {
            let desktop = Desktop::open(config.display.as_deref(), config.x11, &state_dir)?;
            let (backend, stopped) = (desktop.name(), desktop.watch());
            (desktop, backend, stopped)
        };
        #[cfg(not(all(unix, not(target_os = "macos"))))]
        let (desktop, backend, stopped) = (Desktop::open(config.display.as_deref())?, Desktop::NAME, None);
        let (width, height) = desktop.size()?;
        let tls = heyhand_core::tls::server_config(identity.cert.clone(), identity.key)?;
        let listener = TcpListener::bind(config.listen)
            .with_context(|| format!("cannot listen on {} (is the agent already running?)", config.listen))?;

        let host = config.advertise.unwrap_or_else(|| match config.listen.ip() {
            ip if ip.is_unspecified() => lan_address().map_or_else(|| "THIS-MACHINE".to_owned(), |ip| ip.to_string()),
            ip => ip.to_string(),
        });
        let pairing = Pairing {
            host: host.clone(),
            port: config.listen.port(),
            fingerprint: heyhand_core::tls::fingerprint(&identity.cert),
            token: String::new(),
        };
        let shared = Arc::new(Shared {
            desktop: Mutex::new(desktop),
            backend,
            stopped: Mutex::new(stopped),
            display: (config.display.clone(), config.x11),
            token: Mutex::new(identity.token),
            generation: AtomicU64::new(0),
            state_dir: state_dir.clone(),
            control: control::Control::new(&state_dir),
            held: Mutex::new(Vec::new()),
            notify: Box::new(notify),
            fingerprint: pairing.fingerprint,
            code: Mutex::new(CodeState { code: code::generate()?, wrong: 0, locks: 0, locked_until: None }),
            pair_gate: Mutex::new(()),
            password: Mutex::new(load_password(&state_dir)),
            around_capture: Mutex::new(None),
        });
        let for_listener = shared.clone();
        std::thread::spawn(move || {
            let next_id = AtomicU64::new(0);
            for stream in listener.incoming() {
                let Ok(stream) = stream else { continue };
                let (tls, shared) = (tls.clone(), for_listener.clone());
                let id = next_id.fetch_add(1, Ordering::Relaxed);
                std::thread::spawn(move || {
                    let peer = stream.peer_addr().map(|a| a.to_string()).unwrap_or_default();
                    if let Err(error) = serve(stream, tls, &shared, id, &peer) {
                        (shared.notify)(Event::Failed { peer, error: format!("{error:#}") });
                    }
                });
            }
        });
        Ok(Self { pairing, host, listen: config.listen, width, height, backend, shared })
    }

    /// Has `around` called with `true` before and `false` after each screen
    /// capture that a controller asks to be plain: whatever this program
    /// itself shows on the screen should be gone in between.
    pub fn around_plain_captures(&self, around: impl Fn(bool) + Send + Sync + 'static) {
        *self.shared.around_capture.lock().unwrap_or_else(|e| e.into_inner()) = Some(Arc::new(around));
    }

    /// Why the screen is no longer shared, if the person at this computer
    /// stopped the sharing through their desktop. Controllers are refused until
    /// [`Self::share_again`].
    pub fn stopped(&self) -> Option<String> {
        self.shared.stopped.lock().unwrap_or_else(|e| e.into_inner()).as_ref().and_then(|watch| watch())
    }

    /// Asks the desktop for the screen again after the sharing was stopped.
    /// This can wait for the person at this computer, as starting did.
    pub fn share_again(&self) -> Result<()> {
        #[cfg(all(unix, not(target_os = "macos")))]
        {
            let (display, x11) = &self.shared.display;
            let desktop = Desktop::open(display.as_deref(), *x11, &self.shared.state_dir)?;
            *self.shared.stopped.lock().unwrap_or_else(|e| e.into_inner()) = desktop.watch();
            *lock(&self.shared.desktop) = desktop;
        }
        Ok(())
    }

    /// What a controller needs to connect without a code. Anyone who has it
    /// can control this desktop.
    pub fn pairing_url(&self) -> String {
        Pairing { token: self.shared.token(), ..self.pairing.clone() }.to_url()
    }

    /// Makes every controller pair again: replaces the token, which also
    /// changes the pairing URL, and closes the connections that are open.
    pub fn forget_controllers(&self) -> Result<()> {
        let mut secret = [0u8; 32];
        getrandom::getrandom(&mut secret).map_err(|e| anyhow!("no random source: {e}"))?;
        let token = hex::encode(secret);
        write_private(&self.shared.state_dir.join("token"), token.as_bytes())?;
        *self.shared.token.lock().unwrap_or_else(|e| e.into_inner()) = token;
        self.shared.generation.fetch_add(1, Ordering::Relaxed);
        self.shared.release(None);
        self.shared.replace_code(false)
    }

    /// Sets the password controllers may pair with in place of the code, or
    /// with `None` takes it away. Unlike the code it stays the same until it
    /// is changed here; computers already paired are not affected either way.
    pub fn set_password(&self, password: Option<&str>) -> Result<()> {
        let file = self.shared.state_dir.join(PASSWORD_FILE);
        match password {
            Some(password) => {
                code::check_password(password).map_err(|why| anyhow!("{why}"))?;
                write_private(&file, password.as_bytes())?;
            }
            None => match std::fs::remove_file(&file) {
                Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
                    return Err(error).with_context(|| format!("cannot remove {}", file.display()));
                }
                _ => {}
            },
        }
        *self.shared.password.lock().unwrap_or_else(|e| e.into_inner()) = password.map(str::to_owned);
        Ok(())
    }

    /// The password controllers may pair with, if one is set.
    pub fn password(&self) -> Option<String> {
        self.shared.password.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// How much longer pairing with a code is refused after wrong codes.
    pub fn pairing_locked(&self) -> Option<Duration> {
        self.shared.pairing_locked()
    }

    /// The code a controller can pair with, knowing only this machine's
    /// address. It changes when used and after wrong guesses.
    pub fn code(&self) -> String {
        self.shared.code()
    }

    pub fn paused(&self) -> bool {
        self.pause_reason().is_some()
    }
}

fn serve(tcp: TcpStream, tls: Arc<ServerConfig>, shared: &Shared, id: u64, peer: &str) -> Result<()> {
    tcp.set_nodelay(true)?;
    tcp.set_read_timeout(Some(HANDSHAKE_TIMEOUT))?;
    let mut stream = StreamOwned::new(ServerConnection::new(tls)?, tcp);

    let generation = shared.generation.load(Ordering::SeqCst);
    let stops = shared.control.stops.load(Ordering::SeqCst);
    let (controller, level) = match read_json(&mut stream, MAX_REQUEST_FRAME)? {
        Request::Hello { version, token: given, controller, level }
            if heyhand_core::constant_time_eq(given.as_bytes(), shared.token().as_bytes()) =>
        {
            if version != PROTOCOL_VERSION {
                let message = format!("this host speaks protocol {PROTOCOL_VERSION}, not {version}");
                write_json(&mut stream, &Response::Error { message })?;
                bail!("protocol version {version} is not supported");
            }
            let (width, height) = lock(&shared.desktop).size()?;
            let hello = Response::Hello {
                version: PROTOCOL_VERSION,
                width,
                height,
                backend: shared.backend.into(),
                name: computer_name(),
                controls: true,
                level: *shared.control.limit.lock().unwrap(),
            };
            write_json(&mut stream, &hello)?;
            (controller.as_deref().and_then(controller_name), level)
        }
        Request::Pair { version, message, with } => return pair(&mut stream, shared, version, &message, with, peer),
        _ => {
            // Slow down guessing; the token itself is 256 random bits.
            std::thread::sleep(Duration::from_secs(1));
            write_json(&mut stream, &Response::Error { message: "wrong token".into() })?;
            bail!("refused: wrong token");
        }
    };
    (shared.notify)(Event::Connected { peer: peer.to_owned(), controller });
    // A controller may be idle for a long time between requests.
    stream.sock.set_read_timeout(None)?;

    let result = serve_requests(&mut stream, shared, id, peer, level, generation, stops);
    shared.control.leave(id);
    // Nothing this controller pressed stays down after it leaves, however it
    // left. Other controllers' buttons are theirs to release.
    shared.release(Some(id));
    (shared.notify)(Event::Disconnected { peer: peer.to_owned() });
    result
}

/// Gives the token to a controller that proves it knows the code on show.
fn pair(
    stream: &mut StreamOwned<ServerConnection, TcpStream>,
    shared: &Shared,
    version: u32,
    message: &str,
    with: Secret,
    peer: &str,
) -> Result<()> {
    if version != PROTOCOL_VERSION {
        let message = format!("this host speaks protocol {PROTOCOL_VERSION}, not {version}");
        write_json(stream, &Response::Error { message })?;
        bail!("protocol version {version} is not supported");
    }
    if shared.control.reason().is_some() || shared.control.private() {
        let message = heyhand_core::CONTROL_PAUSED.into();
        write_json(stream, &Response::Error { message })?;
        bail!("refused to pair while paused");
    }
    if let Some(left) = shared.pairing_locked() {
        let minutes = left.as_secs().div_ceil(60);
        let message = format!("too many wrong tries: the agent accepts no code or password for another {minutes} min");
        write_json(stream, &Response::Error { message })?;
        bail!("refused to pair: locked after wrong codes");
    }
    // Each attempt is one guess at the code: take them one at a time, slowly.
    let _gate = shared.pair_gate.lock().unwrap_or_else(|e| e.into_inner());
    std::thread::sleep(PAIR_DELAY);

    let secret = match with {
        Secret::Code => shared.code(),
        Secret::Password => match shared.password.lock().unwrap_or_else(|e| e.into_inner()).clone() {
            Some(password) => password,
            None => {
                let message = "this agent has no password set: use the code it shows".into();
                write_json(stream, &Response::Error { message })?;
                bail!("refused to pair: no password is set");
            }
        },
    };
    let (exchange, mine) = Exchange::start_with(with, &secret, Side::Agent);
    write_json(stream, &Response::Pair { message: hex::encode(mine) })?;
    let key = hex::decode(message).ok().and_then(|theirs| exchange.finish(&theirs).ok());
    // The gate is held meanwhile, so a silent controller must not hold it long.
    stream.sock.set_read_timeout(Some(PAIR_ANSWER_TIMEOUT))?;
    let Request::PairConfirm { proof: theirs } = read_json(stream, MAX_REQUEST_FRAME)? else {
        bail!("pairing was not completed");
    };
    let known = key.as_ref().is_some_and(|key| {
        let expected = hex::encode(code::proof(key, Side::App, &shared.fingerprint));
        heyhand_core::constant_time_eq(theirs.as_bytes(), expected.as_bytes())
    });
    let Some(key) = key.filter(|_| known) else {
        let spent = {
            let mut state = shared.code.lock().unwrap_or_else(|e| e.into_inner());
            state.wrong += 1;
            state.wrong >= PAIR_TRIES
        };
        if spent {
            shared.replace_code(true)?;
        }
        write_json(stream, &Response::Error { message: "wrong code".into() })?;
        bail!("refused: wrong pairing code");
    };
    if shared.control.reason().is_some() || shared.control.private() {
        bail!("Pairing paused")
    }
    match with {
        // A code is good for one pairing.
        Secret::Code => shared.replace_code(false)?,
        // A password stays; the count of wrong tries starts again.
        Secret::Password => {
            let mut state = shared.code.lock().unwrap_or_else(|e| e.into_inner());
            (state.wrong, state.locks, state.locked_until) = (0, 0, None);
        }
    }
    let proof = hex::encode(code::proof(&key, Side::Agent, &shared.fingerprint));
    write_json(stream, &Response::Paired { proof, token: shared.token() })?;
    (shared.notify)(Event::Paired { peer: peer.to_owned() });
    Ok(())
}

fn serve_requests(
    stream: &mut StreamOwned<ServerConnection, TcpStream>,
    shared: &Shared,
    id: u64,
    peer: &str,
    level: heyhand_core::Level,
    generation: u64,
    stops: u64,
) -> Result<()> {
    loop {
        let request: Request = match read_json(stream, MAX_REQUEST_FRAME) {
            Ok(request) => request,
            Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(()),
            Err(e) => return Err(e.into()),
        };
        let guard = control::Guard { shared, epoch: shared.control.epoch.load(Ordering::SeqCst) };
        // Serialize private handoff and authorization with device I/O. No
        // socket writes while holding the gate.
        let gate = shared.control.gate.lock().unwrap_or_else(|e| e.into_inner());
        let emergency = shared.control.stops.load(Ordering::SeqCst) != stops;
        let error = if emergency {
            Some(heyhand_core::EMERGENCY.to_owned())
        } else if shared.generation.load(Ordering::SeqCst) != generation {
            Some("Pairing revoked. Pair again.".into())
        } else {
            guard.check().and_then(|_| shared.control.authorize(id, level, &request)).err().map(|e| e.to_string())
        };
        if let Some(message) = error {
            drop(gate);
            write_json(stream, &Response::Error { message })?;
            if emergency || shared.generation.load(Ordering::SeqCst) != generation {
                return Ok(());
            }
            continue;
        }
        if let Request::PrivateLogin { begin } = request {
            if begin {
                shared.release(None);
            }
            drop(gate);
            write_json(stream, &Response::Ok)?;
            continue;
        }
        let private = shared.control.private();
        if !private {
            (shared.notify)(Event::Action {
                peer: peer.to_owned(),
                what: describe(&request),
                summary: summarize(&request),
                watching: matches!(request, Request::Screenshot { .. } | Request::CursorPosition),
                studying: matches!(request, Request::Screenshot { plain: true, .. }),
                pressing: matches!(request, Request::Click { .. } | Request::MouseDown { .. } | Request::Drag { .. }),
            });
        }
        let pressed = match &request {
            Request::MouseDown { button } => Some((*button, true)),
            Request::MouseUp { button } => Some((*button, false)),
            _ => None,
        };
        let result = run(shared, request, &guard);
        match result {
            Ok((response, image)) => {
                if let Some((button, down)) = pressed {
                    let mut held = shared.held.lock().unwrap_or_else(|e| e.into_inner());
                    held.retain(|entry| *entry != (id, button));
                    if down {
                        held.push((id, button));
                    }
                }
                if guard.check().is_err() {
                    shared.release(Some(id));
                    drop(gate);
                    write_json(
                        stream,
                        &Response::Error { message: "Control interrupted. Check before repeating any action.".into() },
                    )?;
                    continue;
                }
                drop(gate);
                write_json(stream, &response)?;
                if let Some(bytes) = image {
                    write_frame(stream, &bytes)?;
                }
            }
            Err(error) => {
                drop(gate);
                let message = if private {
                    "Private interaction failed. Check the remote screen.".into()
                } else {
                    format!("{error:#}")
                };
                write_json(stream, &Response::Error { message })?;
            }
        }
    }
}

fn lock(desktop: &Mutex<Desktop>) -> std::sync::MutexGuard<'_, Desktop> {
    desktop.lock().unwrap_or_else(|e| e.into_inner())
}

/// Check for interruption between small chunks of text.
fn run(shared: &Shared, request: Request, guard: &control::Guard<'_>) -> Result<(Response, Option<Vec<u8>>)> {
    guard.check()?;
    #[cfg(windows)]
    windows::reachable()?;
    let desktop = &shared.desktop;
    match request {
        Request::Type { text } if text.chars().count() <= MAX_TEXT_CHARS => {
            let text = zeroize::Zeroizing::new(text);
            // Text is refused whole, before its first piece is on the screen.
            #[cfg(all(unix, not(target_os = "macos")))]
            lock(desktop).check_text(&text)?;
            let chars = zeroize::Zeroizing::new(text.chars().collect::<Vec<char>>());
            for piece in chars.chunks(TYPE_PIECE) {
                guard.check()?;
                let chunk = zeroize::Zeroizing::new(piece.iter().collect::<String>());
                lock(desktop).type_text(&chunk)?;
                std::thread::sleep(Duration::from_millis(1));
            }
            Ok((Response::Ok, None))
        }
        request => {
            let around = shared.around_capture.lock().unwrap_or_else(|e| e.into_inner()).clone();
            execute(&mut lock(desktop), request, around.as_deref(), guard)
        }
    }
}

fn execute(
    x: &mut Desktop,
    request: Request,
    around_capture: Option<&AroundCapture>,
    guard: &control::Guard<'_>,
) -> Result<(Response, Option<Vec<u8>>)> {
    let size = x.size()?;
    let on_screen = |p: [i32; 2]| -> Result<[i32; 2]> {
        if p[0] < 0 || p[1] < 0 || p[0] >= size.0 as i32 || p[1] >= size.1 as i32 {
            bail!("({}, {}) is outside the {}x{} display", p[0], p[1], size.0, size.1);
        }
        Ok(p)
    };
    let ok = (Response::Ok, None);
    Ok(match request {
        Request::Hello { .. } | Request::Pair { .. } | Request::PairConfirm { .. } => bail!("already connected"),
        Request::SystemInfo => (Response::SystemInfo { details: info::details(x, size, guard.shared.backend) }, None),
        Request::PrivateLogin { .. } => bail!("private login handled before I/O"),
        Request::Screenshot { region, max_width, max_height, cursor, format, plain } => {
            let [x0, y0, x1, y1] = region.unwrap_or([0, 0, size.0 as i32, size.1 as i32]);
            if x0 < 0 || y0 < 0 || x1 > size.0 as i32 || y1 > size.1 as i32 || x0 >= x1 || y0 >= y1 {
                bail!("region [{x0}, {y0}, {x1}, {y1}] is not inside the {}x{} display", size.0, size.1);
            }
            let (w, h) = ((x1 - x0) as u32, (y1 - y0) as u32);
            let around = around_capture.filter(|_| plain);
            if let Some(around) = around {
                around(true);
            }
            let captured = x.capture(x0, y0, w, h, cursor);
            if let Some(around) = around {
                around(false);
            }
            let mut image = captured?;
            let (tw, th) = fit(w, h, max_width.unwrap_or(w), max_height.unwrap_or(h));
            if (tw, th) != (w, h) {
                image = imageops::resize(&image, tw, th, imageops::FilterType::Triangle);
            }
            let mut bytes = Vec::new();
            match format {
                ImageFormat::Png => PngEncoder::new_with_quality(
                    &mut bytes,
                    CompressionType::Fast,
                    FilterType::Adaptive,
                )
                .write_image(image.as_raw(), tw, th, ExtendedColorType::Rgb8)?,
                ImageFormat::Jpeg => JpegEncoder::new_with_quality(&mut bytes, JPEG_QUALITY).write_image(
                    image.as_raw(),
                    tw,
                    th,
                    ExtendedColorType::Rgb8,
                )?,
            }
            let pointer = x.pointer().ok().map(|(px, py)| [px, py]);
            (Response::Image { width: tw, height: th, format, pointer }, Some(bytes))
        }
        Request::CursorPosition => {
            let (px, py) = x.pointer()?;
            (Response::Position { x: px, y: py }, None)
        }
        Request::MouseMove { x: px, y: py } => {
            let p = on_screen([px, py])?;
            x.move_to(p[0], p[1])?;
            ok
        }
        Request::Click { at, button, count, modifiers } => {
            if !(1..=3).contains(&count) {
                bail!("a click count is 1 to 3");
            }
            if let Some(p) = at.map(on_screen).transpose()? {
                x.move_to(p[0], p[1])?;
            }
            guard.check()?;
            x.with_modifiers(modifiers.as_deref(), |x| x.click(button, count))?;
            ok
        }
        Request::MouseDown { button } => {
            x.button(button, true)?;
            ok
        }
        Request::MouseUp { button } => {
            x.button(button, false)?;
            ok
        }
        Request::Drag { from, to, button, modifiers } => {
            let (from, to) = (on_screen(from)?, on_screen(to)?);
            guard.check()?;
            x.with_modifiers(modifiers.as_deref(), |x| x.drag(from, to, button))?;
            ok
        }
        Request::Scroll { at, dx, dy, modifiers } => {
            if dx.unsigned_abs() > MAX_SCROLL || dy.unsigned_abs() > MAX_SCROLL {
                bail!("a scroll is at most {MAX_SCROLL} notches");
            }
            if let Some(p) = at.map(on_screen).transpose()? {
                x.move_to(p[0], p[1])?;
            }
            guard.check()?;
            x.with_modifiers(modifiers.as_deref(), |x| x.scroll(dx, dy))?;
            ok
        }
        Request::Type { text } => {
            if text.chars().count() > MAX_TEXT_CHARS {
                bail!("text is over the {MAX_TEXT_CHARS} character limit");
            }
            x.type_text(&text)?;
            ok
        }
        Request::Key { combo, repeat } => {
            if !(1..=MAX_REPEAT).contains(&repeat) {
                bail!("repeat is 1 to {MAX_REPEAT}");
            }
            for _ in 0..repeat {
                guard.check()?;
                x.key_combo(&combo, 1)?;
            }
            ok
        }
        Request::HoldKey { combo, duration_ms } => {
            let duration = Duration::from_millis(duration_ms);
            if duration > MAX_HOLD {
                bail!("a key is held for at most {} seconds", MAX_HOLD.as_secs());
            }
            x.hold_combo(&combo, duration, guard)?;
            ok
        }
    })
}

/// One log line for a request. Typed text is not logged: it may be a password.
fn describe(request: &Request) -> String {
    match request {
        Request::Type { text } => format!("type {} characters", text.chars().count()),
        Request::Hello { .. } | Request::Pair { .. } | Request::PairConfirm { .. } => "hello".into(),
        other => serde_json::to_string(other).unwrap_or_default(),
    }
}

fn summarize(request: &Request) -> String {
    let button = |b: &Button| match b {
        Button::Left => "left",
        Button::Middle => "middle",
        Button::Right => "right",
    };
    let held = |modifiers: &Option<String>| match modifiers.as_deref().filter(|m| !m.is_empty()) {
        Some(keys) => format!(" holding {keys}"),
        None => String::new(),
    };
    match request {
        Request::Hello { .. } | Request::Pair { .. } | Request::PairConfirm { .. } => "Connect".into(),
        Request::SystemInfo => "Read system information".into(),
        Request::PrivateLogin { .. } => "Private control".into(),
        Request::Screenshot { .. } => "Look at the screen".into(),
        Request::CursorPosition => "Read the pointer position".into(),
        Request::MouseMove { x, y } => format!("Move the pointer to {x}, {y}"),
        Request::Click { at, button: b, count, modifiers } => {
            let times = match count {
                2 => "Double-click",
                3 => "Triple-click",
                _ => "Click",
            };
            let place = at.map_or_else(String::new, |[x, y]| format!(" at {x}, {y}"));
            format!("{times} the {} button{place}{}", button(b), held(modifiers))
        }
        Request::MouseDown { button: b } => format!("Press the {} button", button(b)),
        Request::MouseUp { button: b } => format!("Release the {} button", button(b)),
        Request::Drag { from, to, modifiers, .. } => {
            format!("Drag from {}, {} to {}, {}{}", from[0], from[1], to[0], to[1], held(modifiers))
        }
        Request::Scroll { dx, dy, .. } => match (dx, dy) {
            (0, dy) if *dy < 0 => "Scroll up".into(),
            (0, _) => "Scroll down".into(),
            (dx, _) if *dx < 0 => "Scroll left".into(),
            _ => "Scroll right".into(),
        },
        Request::Type { text } => format!("Type {} characters", text.chars().count()),
        Request::Key { combo, .. } => format!("Press {combo}"),
        Request::HoldKey { combo, duration_ms } => {
            format!("Hold {combo} for {:.1} s", *duration_ms as f64 / 1000.0)
        }
    }
}

/// This machine's address on the network it reaches the internet through.
/// Connecting a UDP socket picks the route and sends nothing.
fn lan_address() -> Option<IpAddr> {
    let socket = UdpSocket::bind("0.0.0.0:0").ok()?;
    socket.connect("192.0.2.1:9").ok()?;
    socket.local_addr().ok().map(|addr| addr.ip()).filter(|ip| !ip.is_unspecified())
}

#[derive(Clone, Copy)]
pub enum PermissionKind {
    Screen,
    Input,
}

/// Something the person at this computer still has to allow before it can
/// be controlled. Only macOS asks.
pub struct Permission {
    pub kind: PermissionKind,
    /// What it lets the agent do.
    pub purpose: &'static str,
    /// The list in the system's settings that the agent is turned on in.
    pub list: &'static str,
    /// Opens that list, given to the system's `open` command.
    pub link: &'static str,
}

pub fn missing_permissions() -> Vec<Permission> {
    #[cfg(target_os = "macos")]
    return macos::missing_permissions();
    #[cfg(not(target_os = "macos"))]
    Vec::new()
}

/// Has the system ask the person at this computer for what is still missing.
pub fn ask_for_permissions() {
    #[cfg(target_os = "macos")]
    macos::ask_for_permissions();
}

/// Whether the server starts only after the person at this computer allows
/// it, which may take them a while. A Wayland session asks so.
pub fn asks_before_starting() -> bool {
    #[cfg(all(unix, not(target_os = "macos")))]
    return linux::wayland_session();
    #[cfg(not(all(unix, not(target_os = "macos"))))]
    false
}

/// What is known of the screen a Wayland session shares with this program, while it shares one.
#[cfg(all(unix, not(target_os = "macos")))]
pub use wayland::{sight as shared_screen, Sight};

pub fn default_state_dir() -> Result<PathBuf> {
    heyhand_core::config_dir("heyhand-agent", &["farhand-agent", "rcu-host"])
        .ok_or_else(|| anyhow!("set --state-dir: none of XDG_CONFIG_HOME, APPDATA and HOME is set"))
}

fn load_identity(dir: &Path, reset: bool) -> Result<Identity> {
    let (cert, key, token) = (dir.join("cert.der"), dir.join("key.der"), dir.join("token"));
    if reset || !(cert.exists() && key.exists() && token.exists()) {
        std::fs::create_dir_all(dir).with_context(|| format!("cannot create {}", dir.display()))?;
        let generated = rcgen::generate_simple_self_signed(vec![heyhand_core::TLS_SERVER_NAME.to_owned()])?;
        let mut secret = [0u8; 32];
        getrandom::getrandom(&mut secret).map_err(|e| anyhow!("no random source: {e}"))?;
        write_private(&cert, generated.cert.der())?;
        write_private(&key, &generated.key_pair.serialize_der())?;
        write_private(&token, hex::encode(secret).as_bytes())?;
    }
    let read = |path: &Path| std::fs::read(path).with_context(|| format!("cannot read {}", path.display()));
    Ok(Identity { cert: read(&cert)?, key: read(&key)?, token: String::from_utf8(read(&token)?)?.trim().to_owned() })
}

/// The most characters of a controller's name that are shown.
const CONTROLLER_NAME_MAX: usize = 40;

/// A controller's name as it is shown here: on one line and not too long. It
/// is what the other side says of itself, so it is a label and nothing more.
fn controller_name(given: &str) -> Option<String> {
    let name: String = given.chars().map(|c| if c.is_control() { ' ' } else { c }).collect();
    let name: String =
        name.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(CONTROLLER_NAME_MAX).collect();
    Some(name.trim().to_owned()).filter(|name| !name.is_empty())
}

/// What this computer calls itself, for controllers to show: its host name
/// without a domain. Empty if the system does not say.
pub fn computer_name() -> String {
    #[cfg(windows)]
    let name = std::env::var("COMPUTERNAME").unwrap_or_default();
    #[cfg(unix)]
    let name = {
        extern "C" {
            fn gethostname(name: *mut std::ffi::c_char, length: usize) -> std::ffi::c_int;
        }
        let mut bytes = [0u8; 256];
        // One byte short, so the name always ends within the buffer.
        match unsafe { gethostname(bytes.as_mut_ptr().cast(), bytes.len() - 1) } {
            0 => String::from_utf8_lossy(bytes.split(|b| *b == 0).next().unwrap_or_default()).into_owned(),
            _ => String::new(),
        }
    };
    let name = name.split('.').next().unwrap_or_default().trim();
    name.chars().filter(|c| !c.is_control()).take(64).collect()
}

/// Where the password is kept, in the state directory.
const PASSWORD_FILE: &str = "password";

/// The password that was set, if the one on file is fit to be one.
fn load_password(dir: &Path) -> Option<String> {
    let password = std::fs::read_to_string(dir.join(PASSWORD_FILE)).ok()?;
    let password = password.trim_end_matches(['\r', '\n']).to_owned();
    code::check_password(&password).is_ok().then_some(password)
}

fn write_private(path: &Path, bytes: &[u8]) -> Result<()> {
    use std::io::Write;
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options
        .open(path)
        .and_then(|mut file| file.write_all(bytes))
        .with_context(|| format!("cannot write {}", path.display()))
}
