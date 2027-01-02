//! The remote computers the app knows: which there are, what each is called,
//! which are connected, and which of them a tool call from the AI is for.

use crate::login::Purpose;
use crate::notifications::{Notice, Waker};
use crate::session::{lock, Session, SharedView, Status, View};
use anyhow::{anyhow, bail, Result};
use heyhand_cli::computer::Output;
use heyhand_cli::mcp::{self, DEVICE, LIST_DEVICES, RELEASE_ACCESS, REQUEST_ACCESS};
use heyhand_core::{pairing::Pairing, Level};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// The most characters a name may have.
const NAME_MAX: usize = 40;
/// How long after the AI's last call it still counts as at work.
const AT_WORK: Duration = Duration::from_secs(5 * 60);
/// How long an AI keeps its access to a computer without using it.
const IDLE: Duration = Duration::from_secs(15 * 60);
/// How long one `request_access` call waits for the user. Programs that run an
/// AI give up on a tool after about a minute; the request itself stays open.
const ANSWER_WAIT: Duration = Duration::from_secs(45);
/// How long a request nobody waits on any more stays on show.
const ASK_KEPT: Duration = Duration::from_secs(10 * 60);
/// How long after an AI's last call it counts as at work on a computer, which
/// another AI is then not given without the user being asked.
const BUSY: Duration = Duration::from_secs(60);
/// What an AI that gives no name is called.
const UNNAMED: &str = "An AI";

/// The AI that makes a tool call: its MCP session, which is what access is
/// given to, and what the program it runs in calls itself.
pub struct Caller {
    pub session: String,
    pub client: Option<String>,
}

/// An AI that was let onto a computer.
struct Access {
    level: Level,
    ai: String,
    /// The MCP session it was given to.
    holder: String,
    /// When it was last used.
    used: Instant,
}

/// An AI waiting for the user to let it onto a computer.
struct Ask {
    ai: String,
    reason: Option<String>,
    holder: String,
    /// When it last called to ask.
    asked: Instant,
}

pub struct Device {
    /// Stays the same while the app runs, whatever happens to the list.
    pub id: u64,
    pub pairing: Pairing,
    /// The name the user gave it, if they did.
    name: Option<String>,
    /// What the remote computer called itself when it was last connected.
    seen: Option<String>,
    /// Whether the user has it connected. Kept across restarts.
    wanted: bool,
    pub view: SharedView,
    session: Option<Arc<Session>>,
    /// Whether an AI is let on without the user being asked. Kept across restarts.
    open: bool,
    remembered: Level,
    access: Option<Access>,
    ask: Option<Ask>,
    /// The MCP session whose request the user turned down, until it is told.
    refused: Option<String>,
}

impl Device {
    fn new(id: u64, pairing: Pairing) -> Self {
        Self {
            id,
            pairing,
            name: None,
            seen: None,
            wanted: false,
            view: Arc::new(Mutex::new(View::new())),
            session: None,
            open: false,
            remembered: Level::Full,
            access: None,
            ask: None,
            refused: None,
        }
    }

    /// Lets `ask` onto the computer in place of whoever was on it.
    fn grant(&mut self, ask: Ask, level: Level) {
        let level = level.min(lock(&self.view).status.limit());
        if let Some(session) = &self.session {
            session.set_controller(Some(&ask.ai), level);
            session.note(format!("{} was given access", ask.ai), false);
        }
        self.access = Some(Access { level, ai: ask.ai, holder: ask.holder, used: Instant::now() });
        (self.ask, self.refused) = (None, None);
    }

    /// Takes the computer back from the AI that is on it, saying `why` in the activity list.
    fn end_access(&mut self, why: &str) {
        if let Some(access) = self.access.take() {
            if let Some(session) = &self.session {
                session.set_controller(None, Level::View);
                session.note(format!("{}'s access ended: {why}", access.ai), false);
            }
        }
    }

    /// What the remote computer calls itself, as far as is known.
    fn own_name(&self) -> Option<String> {
        match &lock(&self.view).status {
            Status::Connected { name, .. } if !name.is_empty() => Some(name.clone()),
            _ => self.seen.clone(),
        }
    }
}

/// One device as the window lists it.
pub struct Row {
    pub id: u64,
    pub label: String,
    pub address: String,
    pub status: Status,
    /// The user has it connected, whether or not the connection is up.
    pub on: bool,
    pub paused: bool,
    /// The name the user gave it, for the field that changes it.
    pub given: String,
    /// The AI that was let onto it.
    pub ai: Option<String>,
    /// The AI asking to be let onto it, and what it says it is about to do.
    pub asking: Option<(String, Option<String>)>,
    /// Whether an AI is let on without the user being asked.
    pub open: bool,
    pub level: Level,
    pub request_id: Option<String>,
}

pub struct Devices {
    list: Vec<Device>,
    file: PathBuf,
    next_id: u64,
    /// Sends desktop alerts for new requests and unexpected connection loss.
    waker: Option<Waker>,
}

pub type Shared = Arc<Mutex<Devices>>;

impl Devices {
    /// Reads the list kept in `file`. The first time, takes over the one
    /// remote computer that earlier versions remembered in `former`.
    pub fn load(file: &Path, former: &Path) -> Self {
        let mut devices = Self { list: Vec::new(), file: file.to_owned(), next_id: 1, waker: None };
        let saved = std::fs::read_to_string(file).ok().and_then(|text| serde_json::from_str::<Value>(&text).ok());
        match saved.as_ref().and_then(Value::as_array) {
            Some(entries) => {
                for entry in entries {
                    let text = |key: &str| entry.get(key).and_then(Value::as_str).map(str::to_owned);
                    let Some(pairing) = text("link").and_then(|link| Pairing::parse(&link).ok()) else { continue };
                    // Put in the list directly: `add` would write the file back before
                    // the rest of this entry, and of those after it, is read.
                    if devices.at(&pairing.host, pairing.port).is_some() {
                        continue;
                    }
                    let id = devices.next_id;
                    devices.next_id += 1;
                    devices.list.push(Device {
                        name: text("name").and_then(|name| tidy(&name)),
                        seen: text("seen").and_then(|name| tidy(&name)),
                        wanted: entry.get("connect").and_then(Value::as_bool).unwrap_or(false),
                        remembered: entry
                            .get("level")
                            .map(|l| serde_json::from_value(l.clone()).unwrap_or(Level::View))
                            .unwrap_or_default(),
                        open: entry.get("open").and_then(Value::as_bool).unwrap_or(false),
                        ..Device::new(id, pairing)
                    });
                }
            }
            None => {
                if let Some(pairing) = std::fs::read_to_string(former).ok().and_then(|link| Pairing::parse(&link).ok())
                {
                    devices.add(pairing);
                    devices.save();
                }
            }
        }
        devices
    }

    /// Writes the list. The links hold tokens, so the file is for this user only.
    fn save(&self) {
        let entries: Vec<Value> = self
            .list
            .iter()
            .map(|d| {
                json!({ "link": d.pairing.to_url(), "name": d.name, "seen": d.seen, "connect": d.wanted, "open": d.open, "level":d.remembered })
            })
            .collect();
        let _ = crate::write_private(&self.file, Value::Array(entries).to_string().as_bytes());
    }

    fn find(&self, id: u64) -> Option<&Device> {
        self.list.iter().find(|d| d.id == id)
    }

    fn find_mut(&mut self, id: u64) -> Option<&mut Device> {
        self.list.iter_mut().find(|d| d.id == id)
    }

    /// Whether the AI used one of the devices in the last few minutes.
    pub fn ai_at_work(&self) -> bool {
        let lately = |device: &Device| lock(&device.view).log.back().is_some_and(|line| line.at.elapsed() < AT_WORK);
        self.list.iter().any(lately)
    }

    pub fn view(&self, id: u64) -> Option<SharedView> {
        self.find(id).map(|d| d.view.clone())
    }

    /// The device at `host` and `port`, if it is known.
    pub fn at(&self, host: &str, port: u16) -> Option<u64> {
        self.list.iter().find(|d| d.pairing.host.eq_ignore_ascii_case(host) && d.pairing.port == port).map(|d| d.id)
    }

    /// The devices the user has connected, first to last.
    pub fn wanted(&self) -> Vec<u64> {
        self.list.iter().filter(|d| d.wanted).map(|d| d.id).collect()
    }

    pub fn first(&self) -> Option<u64> {
        self.list.first().map(|d| d.id)
    }

    /// A name for each device, no two the same: the one the user gave, else
    /// what the computer calls itself, else its address. Devices that would
    /// share a name get their address added.
    pub fn labels(&self) -> Vec<String> {
        let plain: Vec<String> = self
            .list
            .iter()
            .map(|d| d.name.clone().or_else(|| d.own_name()).unwrap_or_else(|| d.pairing.address()))
            .collect();
        let shared = |label: &str| plain.iter().filter(|other| other.eq_ignore_ascii_case(label)).count() > 1;
        plain
            .iter()
            .zip(&self.list)
            .map(|(label, d)| if shared(label) { format!("{label} ({})", d.pairing.address()) } else { label.clone() })
            .collect()
    }

    pub fn rows(&self) -> Vec<Row> {
        self.labels()
            .into_iter()
            .zip(&self.list)
            .map(|(label, d)| Row {
                id: d.id,
                label,
                address: d.pairing.address(),
                status: lock(&d.view).status.clone(),
                on: d.session.is_some(),
                paused: d.session.as_ref().is_some_and(|s| s.paused()),
                given: d.name.clone().unwrap_or_default(),
                ai: d.access.as_ref().map(|access| access.ai.clone()),
                asking: d.ask.as_ref().map(|ask| (ask.ai.clone(), ask.reason.clone())),
                open: d.open,
                level: d.access.as_ref().map_or(d.remembered, |a| a.level),
                request_id: d.ask.as_ref().map(|a| a.holder.clone()),
            })
            .collect()
    }

    /// Adds a device, or gives a known one (the same address) its new pairing.
    pub fn add(&mut self, pairing: Pairing) -> u64 {
        if let Some(id) = self.at(&pairing.host, pairing.port) {
            self.disconnect_quietly(id);
            if let Some(device) = self.find_mut(id) {
                if device.pairing != pairing {
                    device.open = false;
                    device.remembered = Level::Full;
                }
                device.pairing = pairing;
            }
            self.save();
            return id;
        }
        let id = self.next_id;
        self.next_id += 1;
        self.list.push(Device::new(id, pairing));
        self.save();
        id
    }

    /// Install before connecting so the mirror and MCP workers share the same sender.
    pub fn wake_with(&mut self, waker: impl Fn(Notice) + Send + Sync + 'static) {
        self.waker = Some(Arc::new(waker));
    }

    /// Answers the AI that is asking for a device. Letting it on takes the
    /// computer from an AI that had it; `always` also lets every later one on
    /// without asking.
    pub fn answer(&mut self, id: u64, allow: bool, always: bool, level: Level, expected: &str) {
        let Some(device) = self.find_mut(id) else { return };
        if !device.ask.as_ref().is_some_and(|ask| ask.holder == expected) {
            return;
        }
        let Some(ask) = device.ask.take() else { return };
        if allow {
            let level = level.min(lock(&device.view).status.limit());
            device.grant(ask, level);
            if always || device.open {
                device.open = always;
                device.remembered = level;
                self.save();
            }
        } else {
            if let Some(session) = &device.session {
                session.note(format!("{} was refused access", ask.ai), true);
            }
            device.refused = Some(ask.holder);
        }
    }

    /// Takes a device back from the AI that is on it.
    pub fn end_access(&mut self, id: u64) {
        if let Some(device) = self.find_mut(id) {
            device.end_access("ended in Heyhand");
        }
    }

    /// Sets whether an AI is let onto a device without the user being asked.
    pub fn set_open(&mut self, id: u64, open: bool) {
        if let Some(device) = self.find_mut(id) {
            device.open = open;
            self.save();
        }
    }

    pub fn pending_login(&self) -> Option<(String, String, Arc<crate::login::SignIn>)> {
        self.list.iter().find_map(|d| {
            let s = lock(&d.session.as_ref()?.login).clone()?;
            s.pending().then(|| (self.label_of(d.id), d.access.as_ref().map_or_else(String::new, |a| a.ai.clone()), s))
        })
    }
    /// Ends unused access and requests whose AI stopped asking.
    pub fn expire(&mut self) {
        let mut dirty = false;
        for device in &mut self.list {
            if device.session.as_ref().is_some_and(|s| s.revoked.swap(false, std::sync::atomic::Ordering::AcqRel)) {
                device.end_access("emergency stop");
                device.ask = None;
                device.open = false;
                dirty = true;
            }
            if device.access.as_ref().is_some_and(|access| access.used.elapsed() > IDLE) {
                device.end_access("not used for a while");
            }
            if device.ask.as_ref().is_some_and(|ask| ask.asked.elapsed() > ASK_KEPT) {
                device.ask = None;
            }
        }
        if dirty {
            self.save();
        }
    }

    /// Makes the AI that has a device look as if it last used it `ago`.
    #[cfg(test)]
    fn idle_for(&mut self, id: u64, ago: Duration) {
        if let Some(access) = self.find_mut(id).and_then(|d| d.access.as_mut()) {
            access.used = Instant::now().checked_sub(ago).expect("the clock has run that long");
        }
    }

    /// Ends everything an MCP session holds, as it closes.
    pub fn forget_caller(&mut self, session: &str) {
        for device in &mut self.list {
            if device.access.as_ref().is_some_and(|access| access.holder == session) {
                device.end_access("the AI's session closed");
            }
            if device.ask.as_ref().is_some_and(|ask| ask.holder == session) {
                device.ask = None;
            }
        }
    }

    /// Disconnects a device and forgets it.
    pub fn remove(&mut self, id: u64) {
        self.disconnect_quietly(id);
        self.list.retain(|d| d.id != id);
        self.save();
    }

    /// Gives a device the user's name for it; an empty one takes it away.
    pub fn rename(&mut self, id: u64, name: &str) {
        if let Some(device) = self.find_mut(id) {
            device.name = tidy(name);
            self.save();
        }
    }

    /// Connects a device and keeps it connected. `repaint` is called whenever its view changes.
    pub fn connect(&mut self, id: u64, repaint: impl Fn() + Send + Sync + 'static) {
        // A pause is the user's word and outlives the connection it was said on:
        // connecting again must not hand control back.
        let paused = self.find(id).and_then(|d| d.session.as_ref()).is_some_and(|s| s.paused());
        self.disconnect_quietly(id);
        let waker = self.waker.clone();
        if let Some(device) = self.find_mut(id) {
            let session = Session::start(device.pairing.clone(), device.view.clone(), repaint, waker);
            if paused {
                session.set_paused(true);
            }
            device.session = Some(session);
            device.wanted = true;
            self.save();
        }
    }

    pub fn set_paused(&self, id: u64, paused: bool) {
        if let Some(session) = self.find(id).and_then(|d| d.session.as_ref()) {
            session.set_paused(paused);
        }
    }

    pub fn disconnect(&mut self, id: u64) {
        self.disconnect_quietly(id);
        if let Some(device) = self.find_mut(id) {
            device.wanted = false;
            self.save();
        }
    }

    /// Ends a device's connection without changing whether the user wants it connected.
    fn disconnect_quietly(&mut self, id: u64) {
        let Some(device) = self.find_mut(id) else { return };
        // Access is to a connected computer: connecting again starts without any.
        device.end_access("the computer was disconnected");
        (device.ask, device.refused) = (None, None);
        if let Some(session) = device.session.take() {
            session.stop();
        }
    }

    /// Ends every connection, as the app closes. What was connected will be again next time.
    pub fn stop_all(&mut self) {
        for device in &mut self.list {
            if let Some(session) = device.session.take() {
                session.stop();
            }
        }
    }

    /// Remembers what each connected computer calls itself, for when it is not connected.
    pub fn learn_names(&mut self) {
        let mut learned = false;
        for device in &mut self.list {
            let name = device.own_name();
            if name.is_some() && name != device.seen {
                device.seen = name;
                learned = true;
            }
        }
        if learned {
            self.save();
        }
    }

    /// The session a tool call is for: the device it names, or the only one connected.
    #[cfg(test)]
    fn pick(&self, wanted: Option<&str>) -> Result<Arc<Session>> {
        self.pick_device(wanted).map(|(_, session)| session)
    }

    /// The same, with the device's `id`.
    fn pick_device(&self, wanted: Option<&str>) -> Result<(u64, Arc<Session>)> {
        let labels = self.labels();
        let quoted = |indices: &mut dyn Iterator<Item = usize>| {
            indices.map(|i| format!("{:?}", labels[i])).collect::<Vec<_>>().join(", ")
        };
        match wanted.map(str::trim).filter(|wanted| !wanted.is_empty()) {
            Some(wanted) => {
                let named = labels.iter().position(|label| label.eq_ignore_ascii_case(wanted));
                let addressed = || self.list.iter().position(|d| d.pairing.address().eq_ignore_ascii_case(wanted));
                let Some(index) = named.or_else(addressed) else {
                    if labels.is_empty() {
                        bail!("there is no device {wanted:?}: the app knows no remote computer yet; ask the user to add one");
                    }
                    bail!("there is no device {wanted:?}. The devices are: {}", quoted(&mut (0..labels.len())));
                };
                let session = self.list[index].session.clone().ok_or_else(|| {
                    anyhow!("{:?} is not connected; ask the user to connect it in the Heyhand app", labels[index])
                })?;
                Ok((self.list[index].id, session))
            }
            None => {
                let on: Vec<usize> = (0..self.list.len()).filter(|i| self.list[*i].session.is_some()).collect();
                match on.as_slice() {
                    [] => bail!("the app is not connected to a remote computer; ask the user to connect one"),
                    [only] => {
                        let device = &self.list[*only];
                        Ok((device.id, device.session.clone().expect("it was just seen to have one")))
                    }
                    _ => bail!(
                        "more than one device is connected ({}): say which one in `device`",
                        quoted(&mut on.iter().copied())
                    ),
                }
            }
        }
    }

    /// The name a device goes by, as in [`Self::labels`].
    fn label_of(&self, id: u64) -> String {
        let index = self.list.iter().position(|d| d.id == id);
        index.and_then(|index| self.labels().into_iter().nth(index)).unwrap_or_default()
    }

    /// The answer to `list_devices`, for the AI in MCP session `caller`.
    fn describe(&self, caller: &str) -> String {
        if self.list.is_empty() {
            return "No devices: the app knows no remote computer yet. Ask the user to add one in the Heyhand app."
                .into();
        }
        let lines: Vec<String> = self
            .rows()
            .iter()
            .zip(&self.list)
            .map(|(row, device)| {
                let access = match &device.access {
                    Some(access) if access.holder == caller => "; you have access",
                    _ if device.ask.as_ref().is_some_and(|ask| ask.holder == caller) => {
                        "; waiting for approval in Heyhand"
                    }
                    _ if matches!(row.status, Status::Connected { .. }) && row.on && !row.paused => {
                        "; call `request_access` before using it"
                    }
                    _ => "",
                };
                let state = match (&row.status, row.on) {
                    (state, true) if state.blocked().is_some() => state.blocked().unwrap().into(),
                    _ if row.paused => "agent control paused by the user".to_owned(),
                    (Status::Connected { width, height, .. }, true) => {
                        let hint = if lock(&device.view).needs_screen {
                            "; take a fresh `screenshot` before acting"
                        } else {
                            ""
                        };
                        format!("connected, screen {width} x {height}{hint}")
                    }
                    (Status::Retrying(_), true) => "reconnecting; wait, then take a fresh `screenshot`".into(),
                    (_, true) => "connecting: not reachable right now".to_owned(),
                    (_, false) => "not connected: the user has to connect it in the Heyhand app".to_owned(),
                };
                format!("- {:?} at {} ({state}{access})", row.label, row.address)
            })
            .collect();
        let head = match lines.len() {
            1 => "1 device. The other tools use it without being told.".to_owned(),
            n => format!("{n} devices. Give a name as `device` to the other tools."),
        };
        format!("{head}\n{}", lines.join("\n"))
    }
}

/// Runs one of the AI's tool calls on the device it is for. Only the AI that
/// was let onto a device may act on it.
pub fn run_tool(devices: &Shared, caller: &Caller, name: &str, input: &Value) -> Result<Output> {
    lock(devices).expire();
    if name == LIST_DEVICES {
        return Ok(Output::Text(lock(devices).describe(&caller.session)));
    }
    let (id, session) = lock(devices).pick_device(input.get(DEVICE).and_then(Value::as_str))?;
    if name == REQUEST_ACCESS {
        return request(devices, caller, id, &session, input);
    }
    let (generation, login) = {
        let mut list = lock(devices);
        let label = list.label_of(id);
        let device = list.find_mut(id).ok_or_else(|| anyhow!("{label:?} was removed from the Heyhand app"))?;
        if !device.session.as_ref().is_some_and(|current| Arc::ptr_eq(current, &session)) {
            bail!("Connection changed. Request access again.");
        }
        let mine = device.access.as_mut().filter(|access| access.holder == caller.session);
        if name == RELEASE_ACCESS {
            return Ok(Output::Text(match mine {
                Some(_) => {
                    device.end_access("released by the AI");
                    format!("Access to {label:?} released.")
                }
                None => format!("You had no access to {label:?}."),
            }));
        }
        match mine {
            Some(access) => access.used = Instant::now(),
            None => bail!(
                "you have not been let onto {label:?}: call `request_access` first, and wait for the user to allow it"
            ),
        }
        let login = if matches!(name, mcp::LOGIN | mcp::ASSISTANCE) {
            if !device.access.as_ref().is_some_and(|a| a.level == Level::Full) {
                bail!("Full control is required to hand over the screen.")
            }
            let purpose = handoff(name, input)?;
            Some(session.request_handoff(purpose)?)
        } else {
            None
        };
        (session.generation(), login)
    };
    if let Some(login) = login {
        let result = login.wait(ANSWER_WAIT);
        if !result.pending {
            let mut slot = lock(&session.login);
            if slot.as_ref().is_some_and(|active| Arc::ptr_eq(active, &login)) {
                *slot = None;
            }
        }
        return Ok(Output::Text(result.message.into()));
    }
    // The rest of the input is the tool's own.
    let mut input = input.clone();
    if let Some(fields) = input.as_object_mut() {
        fields.remove(DEVICE);
    }
    session.run_tool(generation, name, &input)
}

/// Asks the user to let the caller onto a device, and waits a while for the answer.
fn request(devices: &Shared, caller: &Caller, id: u64, session: &Session, input: &Value) -> Result<Output> {
    let said = input.get(mcp::NAME).and_then(Value::as_str);
    let ai = mcp::label(said, caller.client.as_deref()).unwrap_or_else(|| UNNAMED.to_owned());
    let reason = input.get(mcp::REASON).and_then(Value::as_str).and_then(|reason| brief(reason, mcp::REASON_MAX));
    let gone = || anyhow!("the computer was removed from the Heyhand app");
    let declined =
        || anyhow!("The user declined: you may not use this computer. Do not ask again unless they tell you to.");
    let granted = |label: &str| {
        // The remote computer shows who controls it from now, not from the first action.
        if session.paused() || session.remote_paused() {
            return Ok(Output::Text(format!("Access granted to {label:?}, but control is paused. Wait for the user to resume before taking a screenshot.")));
        }
        session.warm();
        let list = lock(devices);
        let device = list.find(id).ok_or_else(gone)?;
        let access = device
            .access
            .as_ref()
            .filter(|a| a.holder == caller.session)
            .ok_or_else(|| anyhow!("Access changed while connecting"))?;
        let mode = access.level.min(lock(&device.view).status.limit()).label();
        Ok(Output::Text(format!(
            "Access to {label:?} granted ({mode}). Take a screenshot to see its screen, and call `release_access` when your work there is done."
        )))
    };
    {
        let mut list = lock(devices);
        let label = list.label_of(id);
        let device = list.find_mut(id).ok_or_else(gone)?;
        if session.login_active() {
            bail!(heyhand_core::PRIVATE);
        }
        if let Some(access) = device.access.as_mut().filter(|access| access.holder == caller.session) {
            access.used = Instant::now();
            drop(list);
            return granted(&label);
        }
        if let Some(reason) = lock(&device.view).status.blocked() {
            bail!(reason);
        }
        // The answer to a request that stopped waiting before the user turned it down.
        if device.refused.as_deref() == Some(caller.session.as_str()) {
            device.refused = None;
            return Err(declined());
        }
        let ask = Ask { ai: ai.clone(), reason, holder: caller.session.clone(), asked: Instant::now() };
        // Not asking is for a computer that is free, or left by an AI that went
        // without giving it back, as a program that is closed does. Taking it
        // from one at work is the user's to decide.
        if device.open && device.access.as_ref().is_none_or(|access| access.used.elapsed() > BUSY) {
            device.grant(ask, device.remembered);
            drop(list);
            return granted(&label);
        }
        let asked_already = device.ask.as_ref().is_some_and(|ask| ask.holder == caller.session);
        (device.ask, device.refused) = (Some(ask), None);
        if !asked_already {
            session.note(format!("{ai} asks for access"), false);
            if let Some(waker) = &list.waker {
                waker(Notice::Access);
            }
        }
    }
    let until = Instant::now() + ANSWER_WAIT;
    loop {
        std::thread::sleep(Duration::from_millis(150));
        let mut list = lock(devices);
        let label = list.label_of(id);
        let device = list.find_mut(id).ok_or_else(gone)?;
        if device.access.as_ref().is_some_and(|access| access.holder == caller.session) {
            drop(list);
            return granted(&label);
        }
        if device.refused.as_deref() == Some(caller.session.as_str()) {
            device.refused = None;
            return Err(declined());
        }
        match device.ask.as_mut().filter(|ask| ask.holder == caller.session) {
            // Still wanted: the request stays on show.
            Some(ask) => ask.asked = Instant::now(),
            None => bail!("the request was withdrawn: {label:?} was disconnected, or another request took its place"),
        }
        if Instant::now() >= until {
            return Ok(Output::Text(format!(
                "Not granted yet: the user has not answered. The request for {label:?} is waiting in the Heyhand app on this computer. Tell the user, then call `request_access` again to keep waiting."
            )));
        }
    }
}

fn handoff(name: &str, input: &Value) -> Result<Purpose> {
    let args = input.as_object().ok_or_else(|| anyhow!("Expected an object."))?;
    if args.get(DEVICE).is_some_and(|v| !v.is_string()) {
        bail!("Expected a computer name.");
    }
    if name == mcp::LOGIN {
        if args.keys().any(|k| k != DEVICE) {
            bail!("Only device is accepted for private sign-in.");
        }
        return Ok(Purpose::Login);
    }
    if args.keys().any(|k| k != DEVICE && k != mcp::REASON) {
        bail!("Only device and reason are accepted for assistance.");
    }
    let reason = args.get(mcp::REASON).and_then(Value::as_str).unwrap_or_default();
    if reason.trim().is_empty()
        || reason.chars().count() > mcp::REASON_MAX
        || reason.chars().any(|c| c.is_control() || matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'))
    {
        bail!("Give one short reason for assistance (up to {} characters).", mcp::REASON_MAX);
    }
    Ok(Purpose::Assistance(reason.split_whitespace().collect::<Vec<_>>().join(" ")))
}

/// Text on one line, cut to `max` characters. `None` if nothing is left.
fn brief(text: &str, max: usize) -> Option<String> {
    // A line break is a gap between words, not nothing.
    let text: String = text.chars().map(|c| if c.is_control() { ' ' } else { c }).collect();
    let words = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut short: String = words.chars().take(max).collect();
    if words.chars().count() > max {
        short.push('…');
    }
    Some(short).filter(|text| !text.is_empty())
}

/// A name as it is kept: trimmed, on one line and not too long. `None` if nothing is left.
fn tidy(name: &str) -> Option<String> {
    let name: String = name.chars().filter(|c| !c.is_control()).collect();
    let name: String = name.trim().chars().take(NAME_MAX).collect();
    Some(name.trim().to_owned()).filter(|name| !name.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pairing(host: &str) -> Pairing {
        Pairing { host: host.into(), port: heyhand_core::DEFAULT_PORT, fingerprint: [7; 32], token: "t".into() }
    }

    fn devices(name: &str) -> Devices {
        let dir = std::env::temp_dir().join(format!("heyhand-devices-test-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Devices::load(&dir.join("devices.json"), &dir.join("remote"))
    }

    #[test]
    fn assistance_requires_a_short_plain_reason_and_no_extra_fields() {
        for input in [
            json!({}),
            json!({"reason":"  "}),
            json!({"reason":"a".repeat(141)}),
            json!({"reason":"one\ntwo"}),
            json!({"reason":"help","coordinate":[1,2]}),
            json!({"reason":"help","device":true}),
        ] {
            assert!(handoff(mcp::ASSISTANCE, &input).is_err());
        }
        let args = json!({"device":"Lab", "reason":" Choose   a workspace "});
        assert!(handoff(mcp::LOGIN, &args).is_err());
        assert!(matches!(handoff(mcp::ASSISTANCE, &args),Ok(Purpose::Assistance(r)) if r=="Choose a workspace"));
    }

    #[test]
    fn names_are_the_users_then_the_computers_then_the_address() {
        let mut list = devices("names");
        let (a, b, c) = (list.add(pairing("10.0.0.1")), list.add(pairing("10.0.0.2")), list.add(pairing("10.0.0.3")));
        list.find_mut(b).unwrap().seen = Some("office-pc".into());
        list.rename(c, "  Build  server ");
        assert_eq!(list.labels(), ["10.0.0.1", "office-pc", "Build  server"]);
        // Two with one name are told apart by their addresses.
        list.rename(a, "office-PC");
        assert_eq!(list.labels(), ["office-PC (10.0.0.1)", "office-pc (10.0.0.2)", "Build  server"]);
        list.rename(a, "");
        assert_eq!(list.labels()[0], "10.0.0.1", "an empty name takes the user's name away");
    }

    #[test]
    fn the_list_survives_a_restart_and_takes_over_the_old_file() {
        let mut list = devices("restart");
        let id = list.add(pairing("10.0.0.9"));
        list.rename(id, "Den");
        let again = Devices::load(&list.file, Path::new("/nonexistent"));
        assert_eq!(again.labels(), ["Den"]);
        assert!(again.wanted().is_empty(), "never connected, so not connected at start");
        // Reading the list does not wear it away: a third run finds the same.
        let third = Devices::load(&list.file, Path::new("/nonexistent"));
        assert_eq!(third.labels(), again.labels());

        let fresh = devices("former");
        let former = fresh.file.with_file_name("remote");
        std::fs::write(&former, pairing("10.0.0.7").to_url()).unwrap();
        let taken = Devices::load(&fresh.file, &former);
        assert_eq!(taken.labels(), ["10.0.0.7"]);
        assert!(fresh.file.exists(), "and it is kept in the new file from then on");
    }

    #[test]
    fn emergency_clears_automatic_approval_and_the_current_grant() {
        let mut list = devices("emergency");
        let id = list.add(pairing("127.0.0.1"));
        list.connect(id, || {});
        list.set_open(id, true);
        let device = list.find_mut(id).unwrap();
        device.grant(Ask { ai: "Test".into(), reason: None, holder: "one".into(), asked: Instant::now() }, Level::Full);
        device.session.as_ref().unwrap().revoked.store(true, std::sync::atomic::Ordering::Release);
        list.expire();
        assert!(list.find(id).unwrap().access.is_none());
        let saved = Devices::load(&list.file, Path::new("/nonexistent"));
        assert!(!saved.list[0].open);
        list.stop_all();
    }

    #[test]
    fn remembered_access_is_scoped_to_the_approved_pairing() {
        let mut list = devices("remember-level");
        let id = list.add(pairing("127.0.0.1"));
        list.find_mut(id).unwrap().ask =
            Some(Ask { ai: "AI".into(), reason: None, holder: "current".into(), asked: Instant::now() });
        list.answer(id, true, true, Level::Full, "previous");
        assert!(list.find(id).unwrap().access.is_none());
        list.answer(id, true, true, Level::View, "current");
        let mut saved = Devices::load(&list.file, Path::new("/nonexistent"));
        assert!(saved.list[0].open);
        assert_eq!(saved.list[0].remembered, Level::View);
        let mut another = pairing("127.0.0.1");
        another.token = "changed".into();
        saved.add(another);
        assert!(!saved.list[0].open);
    }

    #[test]
    fn the_same_address_is_the_same_device() {
        let mut list = devices("same");
        let first = list.add(pairing("10.0.0.1"));
        let mut renewed = pairing("10.0.0.1");
        renewed.token = "new".into();
        assert_eq!(list.add(renewed), first);
        assert_eq!(list.list.len(), 1);
        assert_eq!(list.list[0].pairing.token, "new");
    }

    #[test]
    fn pausing_is_local_to_the_selected_computer() {
        let mut list = devices("pause");
        let a = list.add(pairing("127.0.0.1"));
        let b = list.add(pairing("127.0.0.2"));
        list.connect(a, || {});
        list.connect(b, || {});
        list.set_paused(a, true);
        let first = list.pick(Some("127.0.0.1")).unwrap();
        let error = first.run_tool(first.generation(), "screenshot", &json!({})).err().unwrap();
        assert!(error.to_string().contains("paused"));
        assert!(list.describe("").contains("paused"));
        assert!(!list.pick(Some("127.0.0.2")).unwrap().paused());
        list.set_paused(a, false);
        assert!(!first.paused());
        // Connecting again does not take a pause away.
        list.set_paused(a, true);
        list.connect(a, || {});
        assert!(list.pick(Some("127.0.0.1")).unwrap().paused());
        assert_eq!(list.wanted(), [a, b]);
        list.stop_all();
    }

    #[test]
    fn an_ai_acts_only_after_the_user_lets_it_on() {
        let mut list = devices("access");
        let (tx, notices) = std::sync::mpsc::channel();
        list.wake_with(move |notice| tx.send(notice).unwrap());
        let a = list.add(pairing("127.0.0.1"));
        // Nothing answers at the address; that the call gets as far as the network is what is checked.
        list.connect(a, || {});
        let shared: Shared = Arc::new(Mutex::new(list));
        let caller = |session: &str| Caller { session: session.into(), client: Some("Claude Code".into()) };
        let call = |session: &str, tool: &str| match run_tool(&shared, &caller(session), tool, &json!({})) {
            Ok(Output::Text(text)) => text,
            Ok(Output::Png(_)) => "picture".into(),
            Err(error) => format!("error: {error:#}"),
        };
        assert!(call("one", "screenshot").contains("call `request_access` first"));

        // The request waits for the user, who sees who asks.
        let asking = {
            let shared = shared.clone();
            std::thread::spawn(move || {
                let input = json!({"name": "Claude", "reason": "Check  the\nbuild"});
                run_tool(
                    &shared,
                    &Caller { session: "one".into(), client: Some("Claude Code".into()) },
                    REQUEST_ACCESS,
                    &input,
                )
                .map(|_| ())
                .map_err(|error| error.to_string())
            })
        };
        let seen = loop {
            if let Some(asking) = lock(&shared).rows()[0].asking.clone() {
                break asking;
            }
            std::thread::sleep(Duration::from_millis(20));
        };
        assert!(call("one", LIST_DEVICES).contains("waiting for approval"));
        assert_eq!(notices.try_recv().unwrap(), Notice::Access);
        assert_eq!(seen, ("Claude Code".to_owned(), Some("Check the build".to_owned())));
        lock(&shared).answer(a, false, false, Level::Full, "one");
        assert!(asking.join().unwrap().unwrap_err().contains("declined"));
        assert!(call("one", "screenshot").contains("request_access"));

        // Let on, it is the one that may act, and nobody else.
        let asking = {
            let shared = shared.clone();
            std::thread::spawn(move || {
                run_tool(&shared, &Caller { session: "one".into(), client: None }, REQUEST_ACCESS, &json!({})).is_ok()
            })
        };
        while lock(&shared).rows()[0].asking.is_none() {
            std::thread::sleep(Duration::from_millis(20));
        }
        lock(&shared).answer(a, true, false, Level::Full, "one");
        assert!(asking.join().unwrap());
        assert_eq!(lock(&shared).rows()[0].ai.as_deref(), Some(UNNAMED));
        assert!(!call("one", "screenshot").contains("request_access"), "it gets as far as the network");
        assert!(call("two", "screenshot").contains("call `request_access` first"));
        assert!(call("two", RELEASE_ACCESS).contains("had no access"));
        assert!(call("one", RELEASE_ACCESS).contains("released"));
        assert!(lock(&shared).rows()[0].ai.is_none());
        assert!(call("one", "screenshot").contains("request_access"));

        // Told not to ask, the app lets the next one on at once; a closed session gives it back.
        lock(&shared).set_open(a, true);
        assert!(call("two", REQUEST_ACCESS).contains("granted"));
        assert_eq!(lock(&shared).rows()[0].ai.as_deref(), Some("Claude Code"));
        // Another AI does not take the computer from it unasked.
        let third = {
            let shared = shared.clone();
            std::thread::spawn(move || {
                run_tool(&shared, &Caller { session: "three".into(), client: None }, REQUEST_ACCESS, &json!({})).is_ok()
            })
        };
        while lock(&shared).rows()[0].asking.is_none() {
            std::thread::sleep(Duration::from_millis(20));
        }
        lock(&shared).answer(a, false, false, Level::Full, "three");
        assert!(!third.join().unwrap());
        // One that went quiet, as a closed program does, is replaced without a question.
        lock(&shared).idle_for(a, BUSY + Duration::from_secs(1));
        assert!(call("three", REQUEST_ACCESS).contains("granted"));
        assert!(call("two", "screenshot").contains("request_access"));
        // And one that is left alone long enough loses the computer.
        lock(&shared).idle_for(a, IDLE + Duration::from_secs(1));
        lock(&shared).expire();
        assert!(lock(&shared).rows()[0].ai.is_none());
        assert!(call("two", REQUEST_ACCESS).contains("granted"));
        lock(&shared).forget_caller("two");
        assert!(lock(&shared).rows()[0].ai.is_none());
        // Disconnecting ends access as well.
        assert!(call("two", REQUEST_ACCESS).contains("granted"));
        lock(&shared).disconnect(a);
        assert!(lock(&shared).rows()[0].ai.is_none());
        let again = Devices::load(&lock(&shared).file.clone(), Path::new("/nonexistent"));
        assert!(again.rows()[0].open, "not asking is remembered");
        lock(&shared).stop_all();
    }

    #[test]
    fn a_call_goes_to_the_device_it_names_or_the_only_one_connected() {
        let mut list = devices("pick");
        let problem = |list: &Devices, wanted: Option<&str>| list.pick(wanted).err().unwrap().to_string();
        assert!(problem(&list, None).contains("not connected to a remote computer"));
        let (a, b) = (list.add(pairing("127.0.0.1")), list.add(pairing("127.0.0.2")));
        list.rename(a, "Den");
        list.rename(b, "Office");
        assert!(problem(&list, Some("Kitchen")).contains(r#"The devices are: "Den", "Office""#));
        assert!(problem(&list, Some("den")).contains("is not connected"));
        // Nothing answers at these addresses; a session keeps trying, which is all this needs.
        list.connect(a, || {});
        assert!(list.pick(None).is_ok(), "the only one connected needs no name");
        assert!(list.pick(Some("DEN")).is_ok() && list.pick(Some("127.0.0.1")).is_ok());
        list.connect(b, || {});
        assert!(problem(&list, None).contains(r#"more than one device is connected ("Den", "Office")"#));
        assert!(list.pick(Some("Office")).is_ok());
        assert!(list.describe("").starts_with("2 devices."));
        list.disconnect(a);
        assert!(list.pick(None).is_ok());
        assert_eq!(list.wanted(), [b]);
        list.stop_all();
        assert_eq!(list.wanted(), [b], "closing the app does not forget what was connected");
    }
}
