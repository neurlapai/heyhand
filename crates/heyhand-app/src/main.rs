//! `heyhand` runs on the computer that has the AI. It connects to the agent on
//! a remote computer, offers control through an MCP bridge, and mirrors
//! the remote screen so a person can watch what the AI does.

// No console window on Windows: everything is said in the app's own window.
#![cfg_attr(windows, windows_subsystem = "windows")]

mod connect_ai;
mod devices;
mod http;
mod integrations;
mod login;
mod session;
use heyhand_core::Level;

use anyhow::{Context, Result};
use clap::Parser;
use devices::{Devices, Row};
use eframe::egui;
use heyhand_core::pairing::{parse_address, Pairing};
use heyhand_ui::{
    caption, dialog, dialog_actions, popup, text, Brand, Icon, Product, RowStyle, Weight, AMBER, CYAN, FAINT, GREEN,
    ICE, MUTED, RED, SELECTED, TEXT,
};
use session::{lock, Status};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Drawn under the ripple, so it shows on a screen of any colour.
const OUTLINE: egui::Color32 = egui::Color32::from_rgba_premultiplied(3, 12, 17, 200);
const SIDE_WIDTH: f32 = 296.0;
const CLICK_FADE: Duration = Duration::from_millis(700);
/// How large the remote pointer is drawn, in points.
const POINTER_SIDE: f32 = 34.0;
/// How fast the drawn pointer closes on the real one: the share of the gap covered per second.
const POINTER_GLIDE: f32 = 12.0;

#[derive(Parser)]
#[command(version, about = "Connect an AI to a remote computer and watch what it does")]
struct Args {
    /// Pairing link of a remote agent, to add and connect at startup without a code.
    #[arg(long, env = "HEYHAND_REMOTE", hide_env_values = true)]
    connect: Option<String>,

    /// Port on this machine where the AI reaches the MCP server.
    #[arg(long, default_value_t = 7891)]
    mcp_port: u16,

    /// Where the MCP secret and the remote computers are kept.
    #[arg(long, env = "HEYHAND_APP_CONFIG", global = true)]
    config_dir: Option<PathBuf>,

    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(clap::Subcommand)]
enum Command {
    /// Serve the tools to an MCP client over stdio, by way of the Heyhand app
    /// already running on this computer. For AI programs that start their
    /// tools as a command: no window opens, and there is no address to copy.
    Mcp,
}

fn main() {
    heyhand_update::answer_self_check(heyhand_update::Product::App);
    // Without a console a crash would leave no trace: keep it in a file.
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        if let Some(dir) = heyhand_core::config_dir("heyhand", &["farhand", "rcu-app"]) {
            let _ = std::fs::create_dir_all(&dir);
            let _ = std::fs::write(dir.join("crash.log"), info.to_string());
        }
        previous(info);
    }));
    if let Err(error) = run() {
        complain(&format!("Heyhand cannot start.\n\n{error:#}"));
        std::process::exit(1);
    }
}

/// Reports a failure that the window cannot show.
fn complain(message: &str) {
    eprintln!("heyhand: {message}");
    #[cfg(windows)]
    {
        use windows_sys::Win32::UI::WindowsAndMessaging::{MessageBoxW, MB_ICONERROR, MB_OK};
        let wide = |text: &str| text.encode_utf16().chain([0]).collect::<Vec<u16>>();
        let (text, title) = (wide(message), wide("Heyhand"));
        unsafe { MessageBoxW(std::ptr::null_mut(), text.as_ptr(), title.as_ptr(), MB_OK | MB_ICONERROR) };
    }
}

fn run() -> Result<()> {
    let args = Args::parse();
    let custom_config = args.config_dir.is_some();
    let config_dir = match args.config_dir {
        Some(dir) => dir,
        None => default_config_dir()?,
    };
    if let Some(Command::Mcp) = args.command {
        // An AI program that goes away mid-message is an ordinary ending,
        // and nothing for a window to report.
        if let Err(error) = heyhand_cli::bridge::serve(&config_dir) {
            eprintln!("heyhand mcp: {error:#}");
            std::process::exit(1);
        }
        return Ok(());
    }
    std::fs::create_dir_all(&config_dir).with_context(|| format!("cannot create {}", config_dir.display()))?;

    // Right after an update the copy before may still be letting go of the MCP port.
    heyhand_update::settle(&config_dir);

    let bridge = integrations::Bridge::current(custom_config.then_some(config_dir.as_path()));
    let mut devices = Devices::load(&config_dir.join("devices.json"), &config_dir.join("remote"));
    let given = args.connect.as_deref().map(Pairing::parse).transpose()?.map(|pairing| devices.add(pairing));
    // What was connected when the app closed is connected again, and so is the one asked for.
    let mut to_connect = devices.wanted();
    to_connect.extend(given.filter(|id| !to_connect.contains(id)));
    let selected = given.or_else(|| to_connect.first().copied()).or_else(|| devices.first());
    let devices = Arc::new(Mutex::new(devices));

    // The MCP URL stays the same across restarts, so the AI is set up once.
    let token = mcp_token(&config_dir.join("mcp-token"))?;
    let mcp_url = http::start(args.mcp_port, &token, devices.clone())?;
    // Where an AI program started with `heyhand mcp` finds this app, for as long as it runs.
    let _published = heyhand_cli::bridge::publish(&config_dir, &mcp_url)?;

    let viewport = heyhand_ui::viewport(Product::App, "Heyhand")
        .with_app_id("heyhand")
        .with_inner_size([1320.0, 820.0])
        .with_min_inner_size([820.0, 520.0]);
    let options = eframe::NativeOptions { viewport, ..Default::default() };
    eframe::run_native(
        "heyhand",
        options,
        Box::new(move |cc| {
            let (ctx, used) = (cc.egui_ctx.clone(), devices.clone());
            // A request is the user's to answer wherever the window is, also
            // minimized, when it draws nothing by itself.
            let asked = ctx.clone();
            lock(&devices).wake_with(move || {
                asked.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
                asked.send_viewport_cmd(egui::ViewportCommand::Focus);
                asked.send_viewport_cmd(egui::ViewportCommand::RequestUserAttention(egui::UserAttentionType::Critical));
                asked.request_repaint();
            });
            // Access runs out whether or not the window is drawn.
            let timed = devices.clone();
            std::thread::spawn(move || loop {
                std::thread::sleep(Duration::from_secs(20));
                lock(&timed).expire();
            });
            // An update does not install itself in the middle of the AI's work.
            let (busy, repaint) = (move || lock(&used).ai_at_work(), move || ctx.request_repaint());
            let updater = heyhand_update::Updater::start(heyhand_update::Product::App, &config_dir, busy, repaint);
            Ok(Box::new(App {
                brand: Brand::install(&cc.egui_ctx, Product::App),
                sidebar: true,
                fit: true,
                updater,
                devices,
                to_connect,
                selected,
                adding: false,
                address: String::new(),
                code: String::new(),
                pairing: None,
                mcp_url,
                renaming: None,
                forgetting: None,
                error: None,
                connect_ai: connect_ai::ConnectAi::new(bridge),
                texture: None,
                shown: None,
                ring: None,
                always: false,
                grant: Level::Full,
                request_key: None,
                login: Default::default(),
                started: Instant::now(),
            }))
        }),
    )
    .map_err(|e| anyhow::anyhow!("cannot open the window: {e}"))
}

/// How tall the list of computers gets before it scrolls: three rows plus a hint of the next.
const DEVICES_HEIGHT: f32 = 204.0;

struct App {
    brand: Brand,
    sidebar: bool,
    fit: bool,
    /// Looks for newer versions of the app.
    updater: heyhand_update::Updater,
    /// The remote computers, shared with the MCP server.
    devices: devices::Shared,
    /// Those to connect as soon as the window is up.
    to_connect: Vec<u64>,
    /// The device whose screen the mirror shows.
    selected: Option<u64>,
    /// Whether the pairing dialog is open.
    adding: bool,
    /// The address of a computer to add, in its text field.
    address: String,
    /// The code the agent shows, or its password, in its text field.
    code: String,
    /// A pairing that is under way.
    pairing: Option<Receiver<Result<Pairing, String>>>,
    mcp_url: String,
    /// The device being renamed, and the name as typed so far.
    renaming: Option<(u64, String)>,
    forgetting: Option<(u64, String)>,
    /// Why the last Connect did not start.
    error: Option<String>,
    connect_ai: connect_ai::ConnectAi,
    texture: Option<egui::TextureHandle>,
    /// The device and the frame the texture shows.
    shown: Option<(u64, u64)>,
    /// Where the pointer is drawn, as a fraction of the display.
    ring: Option<(f32, f32)>,
    /// Whether the box that stops the asking is ticked in the request on show.
    always: bool,
    grant: Level,
    request_key: Option<(u64, String)>,
    login: login::LoginDialog,
    started: Instant,
}

impl App {
    /// Adds the computer in the fields, pairing with it first if it is new.
    fn add(&mut self, ctx: &egui::Context) {
        self.pairing = None;
        self.error = None;
        let typed = self.address.trim().to_owned();
        // A whole pairing link works in place of an address and a code.
        if typed.starts_with("heyhand://") {
            match Pairing::parse(&typed) {
                Ok(pairing) => self.added(pairing, ctx),
                Err(error) => self.error = Some(format!("{error:#}")),
            }
            return;
        }
        let (host, port) = match parse_address(&typed) {
            Ok(address) => address,
            Err(error) => {
                self.error = Some(format!("{error:#}"));
                return;
            }
        };
        if heyhand_core::code::normalize(&self.code).is_empty() {
            // Known already: it needs no code again.
            let known = lock(&self.devices).at(&host, port);
            match known {
                Some(id) => {
                    self.connect(id, ctx);
                    self.address.clear();
                    self.adding = false;
                }
                None => {
                    self.error =
                        Some("Enter the code shown in the agent's window on that computer, or its password".into())
                }
            }
            return;
        }
        // Pairing waits on the network: keep it off the window's thread.
        let (sender, receiver) = mpsc::channel();
        let (code, ctx) = (self.code.clone(), ctx.clone());
        std::thread::spawn(move || {
            let result = heyhand_core::client::pair(&host, port, &code).map_err(|error| format!("{error:#}"));
            let _ = sender.send(result);
            ctx.request_repaint();
        });
        self.pairing = Some(receiver);
    }

    /// Takes the result of a pairing that has finished.
    fn finish_pairing(&mut self, ctx: &egui::Context) {
        let Some(result) = self.pairing.as_ref().and_then(|receiver| receiver.try_recv().ok()) else { return };
        self.pairing = None;
        match result {
            Ok(pairing) => self.added(pairing, ctx),
            Err(error) => {
                // Shown where the address was typed, also if that was closed meanwhile.
                self.error = Some(error);
                self.adding = true;
            }
        }
    }

    /// Keeps a computer that was just paired with, connects it and shows it.
    fn added(&mut self, pairing: Pairing, ctx: &egui::Context) {
        let id = lock(&self.devices).add(pairing);
        self.address.clear();
        self.code.clear();
        self.adding = false;
        self.connect(id, ctx);
    }

    fn connect(&mut self, id: u64, ctx: &egui::Context) {
        let ctx = ctx.clone();
        lock(&self.devices).connect(id, move || ctx.request_repaint());
        self.select(id);
    }

    /// Shows a device's screen in the mirror.
    fn select(&mut self, id: u64) {
        if self.selected != Some(id) {
            self.selected = Some(id);
            (self.texture, self.shown, self.ring) = (None, None, None);
        }
    }

    fn state(row: &Row) -> (egui::Color32, String) {
        let (color, words) = match (&row.status, row.on) {
            (_, false) => (FAINT, "Disconnected"),
            (Status::Protected, _) => (AMBER, "Waiting for Windows"),
            (Status::Emergency, _) => (RED, "Emergency stop"),
            (Status::Private, _) => (CYAN, "Private sign-in"),
            (Status::LocalActivity, _) => (AMBER, "Local control"),
            (Status::RemotePaused, _) => (AMBER, "Paused remotely"),
            (Status::Retrying(_), _) => (RED, "Retrying…"),
            _ if row.paused => (AMBER, "Agent paused"),
            _ if row.asking.is_some() => (AMBER, "Access requested"),
            (Status::Connected { .. }, _) => match &row.ai {
                Some(ai) => return (CYAN, format!("In use by {ai}")),
                None => (GREEN, "Ready"),
            },
            _ => (AMBER, "Connecting…"),
        };
        (color, words.to_owned())
    }

    /// Puts the request of an AI to be let onto a computer to the user, in a
    /// dialog over the window that stays until it is answered. One at a time.
    fn request_dialog(&mut self, ctx: &egui::Context) {
        let rows = lock(&self.devices).rows();
        let Some((row, ai, reason)) =
            rows.iter().find_map(|row| row.asking.as_ref().map(|(ai, reason)| (row, ai, reason)))
        else {
            self.always = false;
            self.request_key = None;
            return;
        };
        let Some(key) = &row.request_id else { return };
        if self.request_key.as_ref() != Some(&(row.id, key.clone())) {
            self.request_key = Some((row.id, key.clone()));
            self.always = false;
            self.grant = row.level;
        }
        // Only an answer closes it: a press beside it or Escape must not decide for the user.
        dialog(ctx, "access-request", 380., |ui| {
            ui.horizontal(|ui| {
                ui.add(self.brand.glyph(Icon::Lock, 22., CYAN));
                ui.label(text("Allow access?", Weight::Bold, 20.));
            });
            ui.add(egui::Label::new(text(format!("{ai} wants to use {}", row.label), Weight::SemiBold, 16.)).wrap());
            if let Some(current) = &row.ai {
                ui.add(egui::Label::new(text(format!("It takes the place of {current}."), Weight::Medium, 14.)).wrap());
            }
            if let Some(reason) = reason {
                egui::Frame::new().fill(SELECTED).corner_radius(12).inner_margin(egui::Margin::symmetric(12, 10)).show(
                    ui,
                    |ui| {
                        ui.set_width(ui.available_width());
                        ui.add(egui::Label::new(text(format!("“{reason}”"), Weight::Medium, 14.)).wrap());
                    },
                );
            }
            let limit = row.status.limit();
            self.grant = self.grant.min(limit);
            if limit != Level::Full {
                ui.label(text(format!("Agent limit · {}", limit.label()), Weight::Medium, 13.).color(AMBER));
            }
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 6.;
                for (level, label) in [
                    (Level::View, "View only · screen and system info"),
                    (Level::Mouse, "Mouse only · view, click and scroll"),
                    (Level::Full, "Full control · mouse and keyboard"),
                ] {
                    ui.add_enabled_ui(level <= limit, |ui| ui.radio_value(&mut self.grant, level, label));
                }
            });
            ui.checkbox(&mut self.always, text("Don't ask again for this computer", Weight::Medium, 13.))
                .on_hover_text("You can turn asking back on in the computer's menu.");
            ui.add_space(4.);
            ui.horizontal(|ui| {
                let width = (ui.available_width() - ui.spacing().item_spacing.x) / 2.;
                if ui.add_sized([width, 40.], egui::Button::new("Deny").corner_radius(20)).clicked() {
                    lock(&self.devices).answer(row.id, false, false, self.grant, key);
                    self.always = false;
                }
                if ui.add_sized([width, 40.], heyhand_ui::primary("Allow")).clicked() {
                    lock(&self.devices).answer(row.id, true, self.always, self.grant, key);
                    self.always = false;
                }
            });
        });
    }

    fn device_menu(&mut self, ui: &mut egui::Ui, row: &Row) {
        let button = self.brand.tool(ui, Icon::More, "Computer options");
        popup(&button, egui::RectAlign::BOTTOM_END, 234., |ui| {
            egui::Frame::new().inner_margin(egui::Margin::symmetric(9, 6)).show(ui, |ui| {
                ui.add(egui::Label::new(text(&row.label, Weight::Bold, 15.)).truncate());
                ui.add(egui::Label::new(text(&row.address, Weight::Medium, 12.).color(FAINT)).truncate());
            });
            let (icon, label) = if row.on { (Icon::Unplug, "Disconnect") } else { (Icon::Link, "Connect") };
            if self.brand.menu_row(ui, icon, label, RowStyle::Action).clicked() {
                if row.on {
                    lock(&self.devices).disconnect(row.id);
                } else {
                    self.connect(row.id, ui.ctx());
                }
                ui.close();
            }
            if let Some(ai) = &row.ai {
                if self
                    .brand
                    .menu_row(ui, Icon::Close, "End AI access", RowStyle::Action)
                    .on_hover_text(format!("Take {} back from {ai}.", row.label))
                    .clicked()
                {
                    lock(&self.devices).end_access(row.id);
                    ui.close();
                }
            }
            if self
                .brand
                .menu_row(ui, Icon::Lock, "Ask before AI access", RowStyle::Toggle(!row.open))
                .on_hover_text("When this is off, an AI that asks for this computer gets it without you being asked.")
                .clicked()
            {
                lock(&self.devices).set_open(row.id, !row.open);
            }
            if self.brand.menu_row(ui, Icon::Edit, "Rename", RowStyle::Action).clicked() {
                self.renaming = Some((row.id, row.given.clone()));
                self.sidebar = true;
                ui.close();
            }
            if self.brand.menu_row(ui, Icon::Trash, "Forget computer", RowStyle::Danger).clicked() {
                self.forgetting = Some((row.id, row.label.clone()));
                ui.close();
            }
        });
    }

    fn forget_dialog(&mut self, ctx: &egui::Context) {
        let Some((id, name)) = &self.forgetting else { return };
        let closed = dialog(ctx, "forget-computer", 320., |ui| {
            self.brand.dialog_title(ui, "Forget computer?");
            ui.add(egui::Label::new(text(name, Weight::SemiBold, 15.)).truncate());
            ui.label("This ends the session and removes the saved connection. You’ll need to pair again to reconnect.");
            if dialog_actions(ui, "Forget", true) {
                lock(&self.devices).remove(*id);
                ui.close();
            }
        });
        if closed {
            self.forgetting = None;
        }
    }

    fn device(&mut self, ui: &mut egui::Ui, row: &Row) {
        let selected = self.selected == Some(row.id);
        let (color, words) = Self::state(row);
        let fill = if selected { SELECTED } else { egui::Color32::TRANSPARENT };
        egui::Frame::new().fill(fill).corner_radius(12).inner_margin(egui::Margin::symmetric(9, 7)).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 10.;
                if ui
                    .add(
                        self.brand
                            .glyph(Icon::Monitor, 20., if selected { TEXT } else { MUTED })
                            .sense(egui::Sense::click()),
                    )
                    .clicked()
                {
                    self.select(row.id);
                }
                let width = ui.available_width() - 44.;
                if let Some((id, name)) = self.renaming.as_mut().filter(|(id, _)| *id == row.id) {
                    let field =
                        ui.add(egui::TextEdit::singleline(name).desired_width(width - 12.).hint_text("Computer name"));
                    if field.lost_focus() {
                        if !ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                            lock(&self.devices).rename(*id, name);
                        }
                        self.renaming = None;
                    } else if !field.has_focus() {
                        field.request_focus();
                    }
                } else {
                    let (rect, response) = ui.allocate_exact_size(egui::vec2(width, 42.), egui::Sense::click());
                    response.widget_info(|| {
                        egui::WidgetInfo::labeled(egui::Role::Button, true, format!("{} · {words}", row.label))
                    });
                    let mut label = ui.new_child(
                        egui::UiBuilder::new().max_rect(rect).layout(egui::Layout::top_down(egui::Align::Min)),
                    );
                    label.spacing_mut().item_spacing.y = 3.;
                    label.spacing_mut().interact_size.y = 16.;
                    label.add(
                        egui::Label::new(text(&row.label, Weight::Bold, 15.).color(if response.hovered() {
                            ICE
                        } else {
                            TEXT
                        }))
                        .truncate()
                        .selectable(false),
                    );
                    label.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 6.;
                        heyhand_ui::dot(ui, color, 3.);
                        ui.add(
                            egui::Label::new(text(&words, Weight::Medium, 12.).color(MUTED))
                                .truncate()
                                .selectable(false),
                        );
                    });
                    if response.on_hover_text(&row.address).on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                        self.select(row.id);
                    }
                }
                self.device_menu(ui, row);
            });
        });
    }

    fn remote(&mut self, ui: &mut egui::Ui) {
        let rows = lock(&self.devices).rows();
        ui.horizontal(|ui| {
            caption(ui, "Computers");
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if !rows.is_empty() && self.brand.tool(ui, Icon::Plus, "Add a computer").clicked() {
                    self.adding = true;
                }
            });
        });
        if rows.is_empty() {
            if ui.add_sized([ui.available_width(), 40.], self.brand.action(Icon::Plus, "Add a computer")).clicked() {
                self.adding = true;
            }
        } else {
            egui::ScrollArea::vertical().id_salt("devices").max_height(DEVICES_HEIGHT).show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 5.;
                for row in &rows {
                    ui.push_id(row.id, |ui| self.device(ui, row));
                }
            });
        }
    }

    fn add_dialog(&mut self, ctx: &egui::Context) {
        if !self.adding {
            return;
        }
        let closed = dialog(ctx, "add-computer", 350., |ui| {
            self.brand.dialog_title(ui, "Add a computer");
            ui.label(egui::RichText::new("Enter the details from Heyhand Agent on your other computer.").color(MUTED));
            let busy = self.pairing.is_some();
            fn field<'a>(value: &'a mut String, hint: &str) -> egui::TextEdit<'a> {
                egui::TextEdit::singleline(value)
                    .hint_text(hint)
                    .margin(egui::Margin::symmetric(12, 10))
                    .desired_width(f32::INFINITY)
            }
            egui::CollapsingHeader::new("Connecting to a Windows PC?").show(ui,|ui|{
                ui.label("Open Heyhand Agent in the signed-in Windows desktop. Allow it on your trusted private network if prompted. Leave it running and use the current eight-digit code.");
                ui.label("If pairing times out, check Windows Firewall and TCP port 7890 on that PC. Unlock the desktop and answer any Windows prompts there.");
            });
            caption(ui, "Address");
            let secret = self.address.trim().starts_with("heyhand://");
            let address =
                ui.add_enabled(!busy, field(&mut self.address, "IP address or pairing link").password(secret));
            caption(ui, "Code or password");
            let covered = self.code.chars().any(|c| !c.is_ascii_digit() && !c.is_whitespace() && c != '-');
            let code =
                ui.add_enabled(!busy && !secret, field(&mut self.code, "One-time code or password").password(covered));
            let entered = (address.lost_focus() || code.lost_focus()) && ui.input(|i| i.key_pressed(egui::Key::Enter));
            if let Some(error) = &self.error {
                ui.colored_label(RED, error);
            }
            if busy {
                ui.horizontal(|ui| {
                    if ui
                        .button("Close")
                        .on_hover_text("Pairing goes on, and the computer is added when it is done.")
                        .clicked()
                    {
                        ui.close();
                    }
                    ui.spinner();
                    ui.label("Pairing…");
                });
            } else if dialog_actions(ui, "Connect", false) || entered {
                self.add(ui.ctx());
            }
        });
        if closed {
            self.adding = false;
            self.error = None;
            // A pairing under way goes on: the agent may already have taken the
            // code, which works only once. Its result is taken when it comes, and
            // what was typed is kept in case it has to be tried again.
            if self.pairing.is_none() {
                self.code.clear();
                self.address.clear();
            }
        }
    }

    fn activity(&self, ui: &mut egui::Ui, bottom: f32) {
        ui.horizontal(|ui| {
            caption(ui, "Agent activity");
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.add(self.brand.glyph(Icon::History, 17., FAINT));
            });
        });
        let rows = lock(&self.devices).rows();
        let mut lines = Vec::new();
        for row in &rows {
            let Some(view) = lock(&self.devices).view(row.id) else { continue };
            for line in &lock(&view).log {
                let words = if rows.len() > 1 { format!("{}: {}", row.label, line.text) } else { line.text.clone() };
                lines.push((line.at, words, line.failed));
            }
        }
        lines.sort_by_key(|(at, ..)| std::cmp::Reverse(*at));
        if lines.is_empty() {
            ui.label(egui::RichText::new("Agent actions will appear here.").size(13.).color(FAINT));
            return;
        }
        let height = heyhand_ui::log_height(ui, bottom);
        egui::ScrollArea::vertical().id_salt("log").max_height(height).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 14.;
            for (at, words, failed) in &lines {
                let seconds = at.saturating_duration_since(self.started).as_secs();
                let stamp = format!("{:02}:{:02}", seconds / 60, seconds % 60);
                heyhand_ui::log_line(ui, &self.brand, &stamp, words, *failed);
            }
        });
    }

    fn side(&mut self, ui: &mut egui::Ui) {
        egui::Panel::bottom("side-foot").frame(egui::Frame::new()).show_separator_line(false).show(ui, |ui| {
            let connect = egui::Button::new((
                self.brand.glyph(Icon::Cable, 20., CYAN),
                text("Connect your AI", Weight::SemiBold, 14.),
            ))
            .gap(10.)
            .right_text(self.brand.glyph(Icon::Next, 16., MUTED))
            .frame_when_inactive(false);
            if ui.add_sized([ui.available_width(), 42.], connect).clicked() {
                self.connect_ai.open();
            }
            ui.horizontal(|ui| {
                let settings = egui::Button::image_and_text(
                    self.brand.glyph(Icon::Settings, 16., MUTED),
                    text("Settings", Weight::Medium, 13.).color(MUTED),
                )
                .frame_when_inactive(false);
                let response = ui.add(settings);
                popup(&response, egui::RectAlign::TOP_START, 244., |ui| {
                    self.brand.popup_title(ui, "Settings");
                    if self.brand.menu_row(ui, Icon::Fit, "Fit to window", RowStyle::Toggle(self.fit)).clicked() {
                        self.fit = !self.fit;
                    }
                    self.brand.website(ui);
                });
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    heyhand_ui::version(ui, &self.brand, &self.updater, None)
                });
            });
        });
        egui::CentralPanel::default().frame(egui::Frame::new()).show(ui, |ui| {
            heyhand_ui::column(ui, |ui, bottom| {
                ui.horizontal(|ui| {
                    self.brand.logo(ui, None);
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if self.brand.tool(ui, Icon::Sidebar, "Hide sidebar").clicked() {
                            self.sidebar = false;
                        }
                    });
                });
                ui.add_space(if bottom - ui.max_rect().top() < 510. { 4. } else { 22. });
                self.remote(ui);
                ui.add_space(if bottom - ui.max_rect().top() < 510. { 4. } else { 22. });
                self.activity(ui, bottom);
            });
        });
    }

    fn toolbar(&mut self, ui: &mut egui::Ui, row: Option<&Row>) {
        ui.horizontal(|ui| {
            if !self.sidebar && self.brand.tool(ui, Icon::Sidebar, "Show sidebar").clicked() {
                self.sidebar = true;
            }
            let Some(row) = row else { return };
            let compact = ui.available_width() < 660.;
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                self.device_menu(ui, row);
                let full = ui.input(|i| i.viewport().fullscreen.unwrap_or(false));
                let (icon, hint) =
                    if full { (Icon::Minimize, "Exit full screen") } else { (Icon::Maximize, "Full screen") };
                if self.brand.tool(ui, icon, hint).clicked() {
                    ui.ctx().send_viewport_cmd(egui::ViewportCommand::Fullscreen(!full));
                }
                if row.on && row.status.blocked().is_some() {
                    ui.label(text(Self::state(row).1, Weight::SemiBold, 13.).color(AMBER));
                } else if row.on {
                    let (icon, label) =
                        if row.paused { (Icon::Play, "Resume agent") } else { (Icon::Pause, "Pause agent") };
                    if ui
                        .add_sized([148., 40.], self.brand.action(icon, label))
                        .on_hover_text(if row.paused {
                            "Allow new AI commands on this computer. Paused commands won’t replay."
                        } else {
                            "Block new AI commands on this computer. A running command can finish."
                        })
                        .clicked()
                    {
                        lock(&self.devices).set_paused(row.id, !row.paused);
                    }
                    let (icon, size) =
                        if self.fit { (Icon::Fit, "Fit to window") } else { (Icon::ActualSize, "Actual size") };
                    let response = if compact {
                        self.brand.tool(ui, icon, "Display size")
                    } else {
                        ui.add(
                            egui::Button::new((
                                self.brand.glyph(icon, 16., MUTED),
                                text(size, Weight::Medium, 13.).color(MUTED),
                                self.brand.glyph(Icon::Down, 14., MUTED),
                            ))
                            .frame_when_inactive(false),
                        )
                    };
                    popup(&response, egui::RectAlign::BOTTOM_END, 200., |ui| {
                        for (fit, icon, label) in
                            [(true, Icon::Fit, "Fit to window"), (false, Icon::ActualSize, "Actual size")]
                        {
                            if self.brand.menu_row(ui, icon, label, RowStyle::Checked(self.fit == fit)).clicked() {
                                self.fit = fit;
                                ui.close();
                            }
                        }
                    });
                } else if ui.add_sized([120., 40.], self.brand.action(Icon::Link, "Connect")).clicked() {
                    self.connect(row.id, ui.ctx());
                }
                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                    ui.add(egui::Label::new(text(&row.label, Weight::Bold, 20.)).truncate())
                        .on_hover_text(&row.address);
                    if !compact && ui.available_width() > 110. {
                        if let Status::Connected { width, height, .. } = row.status {
                            ui.label(text(format!("{width} × {height}"), Weight::Medium, 13.).color(FAINT));
                        }
                    }
                });
            });
        });
    }

    fn status(&self, ui: &mut egui::Ui, row: &Row) {
        let Some(view) = lock(&self.devices).view(row.id) else { return };
        let gesture = lock(&view).gesture;
        let (color, words) = Self::state(row);
        let connected = row.on && matches!(row.status, Status::Connected { .. });
        let message = match &row.status {
            state if row.on && state.blocked().is_some() => state.blocked().unwrap().to_owned(),
            Status::Retrying(error) if row.on => format!("{error} · Retrying…"),
            _ if row.paused => "Paused here · You can still watch the screen".into(),
            _ if connected && row.asking.is_some() => "An AI is waiting for your answer".into(),
            _ if connected => match &row.ai {
                Some(ai) if gesture.active() => format!("{ai} is controlling {}", row.label),
                Some(ai) => format!("{ai} · {} · {}", row.level.min(row.status.limit()).label(), row.label),
                None if row.open => format!("Ready · an AI can use {} without asking", row.label),
                None => format!("Ready · an AI has to ask before it uses {}", row.label),
            },
            _ => words.clone(),
        };
        ui.horizontal(|ui| {
            self.brand.indicator(ui, gesture, !connected || row.paused);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if connected {
                    heyhand_ui::dot(ui, color, 3.);
                    ui.add(egui::Label::new(text(&words, Weight::Medium, 12.).color(MUTED)).selectable(false));
                }
                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                    ui.add(
                        egui::Label::new(text(&message, Weight::Medium, 13.).color(if connected {
                            TEXT
                        } else {
                            color
                        }))
                        .truncate(),
                    )
                    .on_hover_text(&message);
                });
            });
        });
    }

    /// What the mirror's place shows before there is a screen to show.
    fn empty(&mut self, ui: &mut egui::Ui, row: Option<&Row>) {
        ui.vertical_centered(|ui| {
            ui.add_space((ui.available_height() - 230.0).max(0.0) / 2.0);
            self.brand.symbol(ui, 68., egui::Color32::WHITE);
            ui.add_space(14.0);
            if let Some(row) = row {
                if row.on && row.status.blocked().is_some() {
                    ui.label(text(Self::state(row).1, Weight::Bold, 20.));
                    ui.label(text(row.status.blocked().unwrap_or_default(), Weight::Medium, 14.).color(MUTED));
                } else if row.on {
                    ui.label(text("Waiting for the remote screen…", Weight::Bold, 20.0));
                    ui.spinner();
                } else {
                    ui.label(text("Computer disconnected", Weight::Bold, 20.));
                    ui.label(text(&row.address, Weight::Medium, 14.).color(MUTED));
                    if ui.add(self.brand.action(Icon::Link, "Connect")).clicked() {
                        self.connect(row.id, ui.ctx());
                    }
                }
            } else {
                ui.label(text("Connect a computer", Weight::Bold, 22.));
                ui.label(
                    text("Open Heyhand Agent on the computer you want your AI to use.", Weight::Medium, 14.)
                        .color(MUTED),
                );
                ui.add_space(12.);
                if ui.add_sized([184., 42.], self.brand.action(Icon::Plus, "Add a computer")).clicked() {
                    self.adding = true;
                }
            }
        });
    }

    fn mirror(&mut self, ui: &mut egui::Ui) {
        // The device chosen, if it is still there; else one that is connected.
        let rows = lock(&self.devices).rows();
        let row = match rows.iter().find(|row| Some(row.id) == self.selected) {
            Some(row) => Some(row),
            None => rows.iter().find(|row| row.on).or(rows.first()),
        };
        egui::Panel::top("mirror-top")
            .frame(egui::Frame::new().inner_margin(egui::Margin::symmetric(0, 8)))
            .show_separator_line(false)
            .show(ui, |ui| self.toolbar(ui, row));
        let Some(row) = row else {
            (self.selected, self.texture, self.shown, self.ring) = (None, None, None, None);
            self.empty(ui, None);
            return;
        };
        self.select(row.id);
        egui::Panel::bottom("mirror-status")
            .frame(egui::Frame::new().inner_margin(egui::Margin::symmetric(0, 7)))
            .show_separator_line(false)
            .show(ui, |ui| self.status(ui, row));
        egui::CentralPanel::default().frame(egui::Frame::new()).show(ui, |ui| {
            if self.fit {
                self.screen(ui, row);
            } else {
                egui::ScrollArea::both().id_salt(("screen", row.id)).auto_shrink(false).show(ui, |ui| {
                    if let Some(tex) = &self.texture {
                        let size = tex.resolution_vec2();
                        ui.set_min_size(size * actual_scale(row, size.x, ui.ctx().pixels_per_point()));
                    }
                    self.screen(ui, row);
                });
            }
        });
    }

    fn screen(&mut self, ui: &mut egui::Ui, row: &Row) {
        let Some(view) = lock(&self.devices).view(row.id) else { return };
        let (pointer, click) = {
            let view = lock(&view);
            match view.frame.as_ref() {
                Some(frame) if self.shown != Some((row.id, frame.seq)) => {
                    let image = egui::ColorImage::from_rgb([frame.width, frame.height], &frame.rgb);
                    match &mut self.texture {
                        Some(texture) => texture.set(image, egui::TextureOptions::LINEAR),
                        None => {
                            self.texture = Some(ui.ctx().load_texture("mirror", image, egui::TextureOptions::LINEAR))
                        }
                    }
                    self.shown = Some((row.id, frame.seq));
                }
                Some(_) => {}
                // Disconnected: nothing of its screen is left to show.
                None => (self.texture, self.shown, self.ring) = (None, None, None),
            }
            (view.frame.as_ref().and_then(|f| f.pointer), view.click)
        };
        let Some(texture) = &self.texture else {
            self.empty(ui, Some(row));
            return;
        };

        // Fit the remote screen into the space, keeping its shape.
        let space = ui.available_rect_before_wrap();
        let size = texture.resolution_vec2();
        let scale = if self.fit {
            (space.width() / size.x).min(space.height() / size.y)
        } else {
            actual_scale(row, size.x, ui.ctx().pixels_per_point())
        };
        let rect = egui::Rect::from_center_size(space.center(), size * scale);
        let painter = ui.painter_at(space);
        let uv = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0));
        let corners = egui::CornerRadius::same(14);
        painter
            .add(egui::epaint::RectShape::filled(rect, corners, egui::Color32::WHITE).with_texture(texture.id(), uv));

        let at = |(x, y): (f32, f32)| rect.min + egui::vec2(x * rect.width(), y * rect.height());
        // The remote pointer, drawn as the symbol so it is easy to find and follow.
        // It glides to each new position, so a jump across the screen can be followed.
        if let Some(target) = pointer {
            let from = self.ring.unwrap_or(target);
            let step = (ui.input(|i| i.stable_dt) * POINTER_GLIDE).min(1.0);
            let mut ring = (from.0 + (target.0 - from.0) * step, from.1 + (target.1 - from.1) * step);
            if (ring.0 - target.0).abs() + (ring.1 - target.1).abs() < 0.001 {
                ring = target;
            } else {
                ui.ctx().request_repaint();
            }
            self.ring = Some(ring);
        }
        // A ripple where the AI just clicked.
        if let Some((point, when)) = click {
            let age = when.elapsed().as_secs_f32() / CLICK_FADE.as_secs_f32();
            if age < 1.0 {
                let (radius, fade) = (10.0 + 34.0 * age, 1.0 - age);
                painter.circle_stroke(at(point), radius, egui::Stroke::new(7.0, OUTLINE.gamma_multiply(fade)));
                painter.circle_stroke(at(point), radius, egui::Stroke::new(4.0, ICE.gamma_multiply(fade)));
                ui.ctx().request_repaint();
            }
        }
        // Above the ripple, as a pointer is above what it presses.
        if let Some(ring) = self.ring.filter(|_| pointer.is_some()) {
            self.brand.pointer(&painter, at(ring), POINTER_SIDE);
        }
    }
}

impl eframe::App for App {
    fn raw_input_hook(&mut self, ctx: &egui::Context, input: &mut egui::RawInput) {
        self.login.handle_input(ctx, input);
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        for id in std::mem::take(&mut self.to_connect) {
            let ctx = ui.ctx().clone();
            lock(&self.devices).connect(id, move || ctx.request_repaint());
        }
        self.finish_pairing(ui.ctx());
        lock(&self.devices).learn_names();
        lock(&self.devices).expire();
        let top_padding = self.brand.background(ui, frame);
        self.layout(ui, top_padding);
    }
}

impl App {
    fn layout(&mut self, ui: &mut egui::Ui, top_padding: i8) {
        if self.sidebar {
            let side = egui::Frame::new().inner_margin(egui::Margin {
                left: 20,
                right: 14,
                top: 22 - top_padding,
                bottom: 18,
            });
            egui::Panel::left("side")
                .frame(side)
                .exact_size(SIDE_WIDTH)
                .resizable(false)
                .show_separator_line(false)
                .show(ui, |ui| self.side(ui));
        }
        egui::CentralPanel::default()
            .frame(egui::Frame::new().inner_margin(egui::Margin {
                left: 14,
                right: 24,
                top: 12 - top_padding,
                bottom: 10,
            }))
            .show(ui, |ui| self.mirror(ui));
        self.connect_ai.show(ui.ctx(), &self.brand, &self.mcp_url);
        self.add_dialog(ui.ctx());
        self.forget_dialog(ui.ctx());
        let pending = lock(&self.devices).pending_login();
        if pending.is_none() {
            self.request_dialog(ui.ctx());
        }
        self.login.show(ui.ctx(), &self.brand, pending);
    }
}

impl Drop for App {
    fn drop(&mut self) {
        lock(&self.devices).stop_all();
    }
}

/// How much to enlarge the mirror's picture so that one pixel of the remote
/// screen takes one pixel of this one. The picture may be smaller than the
/// remote screen, and this screen may count several pixels to a point.
fn actual_scale(row: &Row, picture_width: f32, pixels_per_point: f32) -> f32 {
    match row.status {
        Status::Connected { width, .. } if picture_width > 0.0 && pixels_per_point > 0.0 => {
            width as f32 / picture_width / pixels_per_point
        }
        _ => 1.0,
    }
}

fn default_config_dir() -> Result<PathBuf> {
    heyhand_core::config_dir("heyhand", &["farhand", "rcu-app"])
        .context("set --config-dir: none of XDG_CONFIG_HOME, APPDATA and HOME is set")
}

/// The secret part of the MCP URL, made on first run.
fn mcp_token(path: &Path) -> Result<String> {
    if let Ok(token) = std::fs::read_to_string(path) {
        let token = token.trim();
        if token.len() >= 32 && token.chars().all(|c| c.is_ascii_hexdigit()) {
            return Ok(token.to_owned());
        }
    }
    let mut secret = [0u8; 16];
    getrandom::getrandom(&mut secret).map_err(|e| anyhow::anyhow!("no random source: {e}"))?;
    let token = hex::encode(secret);
    write_private(path, token.as_bytes())?;
    Ok(token)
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
