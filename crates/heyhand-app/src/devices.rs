//! The remote computers the app knows: which there are, what each is called,
//! which are connected, and which of them a tool call from the AI is for.

use crate::session::{lock, Session, SharedView, Status, View};
use anyhow::{anyhow, bail, Result};
use heyhand_cli::computer::Output;
use heyhand_cli::mcp::{DEVICE, LIST_DEVICES};
use heyhand_core::pairing::Pairing;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

/// The most characters a name may have.
const NAME_MAX: usize = 40;
/// How long after the AI's last call it still counts as at work.
const AT_WORK: std::time::Duration = std::time::Duration::from_secs(5 * 60);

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
}

impl Device {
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
}

pub struct Devices {
    list: Vec<Device>,
    file: PathBuf,
    next_id: u64,
}

pub type Shared = Arc<Mutex<Devices>>;

impl Devices {
    /// Reads the list kept in `file`. The first time, takes over the one
    /// remote computer that earlier versions remembered in `former`.
    pub fn load(file: &Path, former: &Path) -> Self {
        let mut devices = Self { list: Vec::new(), file: file.to_owned(), next_id: 1 };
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
                        id,
                        pairing,
                        name: text("name").and_then(|name| tidy(&name)),
                        seen: text("seen").and_then(|name| tidy(&name)),
                        wanted: entry.get("connect").and_then(Value::as_bool).unwrap_or(false),
                        view: Arc::new(Mutex::new(View::new())),
                        session: None,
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
            .map(|d| json!({ "link": d.pairing.to_url(), "name": d.name, "seen": d.seen, "connect": d.wanted }))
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
            })
            .collect()
    }

    /// Adds a device, or gives a known one (the same address) its new pairing.
    pub fn add(&mut self, pairing: Pairing) -> u64 {
        if let Some(id) = self.at(&pairing.host, pairing.port) {
            self.disconnect_quietly(id);
            if let Some(device) = self.find_mut(id) {
                device.pairing = pairing;
            }
            self.save();
            return id;
        }
        let id = self.next_id;
        self.next_id += 1;
        self.list.push(Device {
            id,
            pairing,
            name: None,
            seen: None,
            wanted: false,
            view: Arc::new(Mutex::new(View::new())),
            session: None,
        });
        self.save();
        id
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
        if let Some(device) = self.find_mut(id) {
            let session = Session::start(device.pairing.clone(), device.view.clone(), repaint);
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
        if let Some(session) = self.find_mut(id).and_then(|d| d.session.take()) {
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
    fn pick(&self, wanted: Option<&str>) -> Result<Arc<Session>> {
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
                self.list[index].session.clone().ok_or_else(|| {
                    anyhow!("{:?} is not connected; ask the user to connect it in the Heyhand app", labels[index])
                })
            }
            None => {
                let on: Vec<usize> = (0..self.list.len()).filter(|i| self.list[*i].session.is_some()).collect();
                match on.as_slice() {
                    [] => bail!("the app is not connected to a remote computer; ask the user to connect one"),
                    [only] => Ok(self.list[*only].session.clone().expect("it was just seen to have one")),
                    _ => bail!(
                        "more than one device is connected ({}): say which one in `device`",
                        quoted(&mut on.iter().copied())
                    ),
                }
            }
        }
    }

    /// The answer to `list_devices`.
    fn describe(&self) -> String {
        if self.list.is_empty() {
            return "No devices: the app knows no remote computer yet. Ask the user to add one in the Heyhand app."
                .into();
        }
        let lines: Vec<String> = self
            .rows()
            .iter()
            .map(|row| {
                let state = match (&row.status, row.on) {
                    (Status::RemotePaused, true) => "control paused on the remote computer".to_owned(),
                    _ if row.paused => "agent control paused by the user".to_owned(),
                    (Status::Connected { width, height, .. }, true) => format!("connected, screen {width} x {height}"),
                    (_, true) => "connecting: not reachable right now".to_owned(),
                    (_, false) => "not connected: the user has to connect it in the Heyhand app".to_owned(),
                };
                format!("- {:?} at {} ({state})", row.label, row.address)
            })
            .collect();
        let head = match lines.len() {
            1 => "1 device. The other tools use it without being told.".to_owned(),
            n => format!("{n} devices. Give a name as `device` to the other tools."),
        };
        format!("{head}\n{}", lines.join("\n"))
    }
}

/// Runs one of the AI's tool calls on the device it is for.
pub fn run_tool(devices: &Shared, name: &str, input: &Value) -> Result<Output> {
    if name == LIST_DEVICES {
        return Ok(Output::Text(lock(devices).describe()));
    }
    let session = lock(devices).pick(input.get(DEVICE).and_then(Value::as_str))?;
    // The rest of the input is the tool's own.
    let mut input = input.clone();
    if let Some(fields) = input.as_object_mut() {
        fields.remove(DEVICE);
    }
    session.run_tool(name, &input)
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
        let error = first.run_tool("screenshot", &json!({})).err().unwrap();
        assert!(error.to_string().contains("paused"));
        assert!(list.describe().contains("paused"));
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
        assert!(list.describe().starts_with("2 devices."));
        list.disconnect(a);
        assert!(list.pick(None).is_ok());
        assert_eq!(list.wanted(), [b]);
        list.stop_all();
        assert_eq!(list.wanted(), [b], "closing the app does not forget what was connected");
    }
}
