//! `heyhand` runs on the computer that has the AI. It connects to the agent on
//! a remote computer, gives the AI an MCP URL for controlling it, and mirrors
//! the remote screen so a person can watch what the AI does.

// No console window on Windows: everything is said in the app's own window.
#![cfg_attr(windows, windows_subsystem = "windows")]

mod http;
mod session;

use anyhow::{Context, Result};
use clap::Parser;
use eframe::egui;
use heyhand_core::pairing::{parse_address, Pairing};
use heyhand_ui::{
    caption, card, chip, primary, text, Brand, Product, Weight, AMBER, FAINT, GREEN, ICE, INK, LINE, MUTED, RED, WELL,
};
use session::{lock, Session, SharedView, Status, View};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Drawn under the ripple, so it shows on a screen of any colour.
const OUTLINE: egui::Color32 = egui::Color32::from_rgba_premultiplied(3, 12, 17, 200);
const COPIED_NOTE: Duration = Duration::from_secs(2);
const SIDE_WIDTH: f32 = 340.0;
const CLICK_FADE: Duration = Duration::from_millis(700);
/// How large the remote pointer is drawn, in points.
const POINTER_SIDE: f32 = 34.0;
/// How fast the drawn pointer closes on the real one: the share of the gap covered per second.
const POINTER_GLIDE: f32 = 12.0;

#[derive(Parser)]
#[command(version, about = "Connect an AI to a remote computer and watch what it does")]
struct Args {
    /// Pairing link of the remote agent, to connect at startup without a code.
    #[arg(long, env = "HEYHAND_REMOTE", hide_env_values = true)]
    connect: Option<String>,

    /// Port on this machine where the AI reaches the MCP server.
    #[arg(long, default_value_t = 7891)]
    mcp_port: u16,

    /// Where the MCP secret and the last remote are kept.
    #[arg(long, env = "HEYHAND_APP_CONFIG")]
    config_dir: Option<PathBuf>,
}

fn main() {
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
    let config_dir = match args.config_dir {
        Some(dir) => dir,
        None => default_config_dir()?,
    };
    std::fs::create_dir_all(&config_dir).with_context(|| format!("cannot create {}", config_dir.display()))?;

    // The MCP URL stays the same across restarts, so the AI is set up once.
    let token = mcp_token(&config_dir.join("mcp-token"))?;
    let target: http::Target = Arc::new(Mutex::new(None));
    let mcp_url = http::start(args.mcp_port, &token, target.clone())?;

    let remote_file = config_dir.join("remote");
    let remembered = std::fs::read_to_string(&remote_file).ok().and_then(|url| Pairing::parse(&url).ok());
    let given = args.connect.as_deref().map(Pairing::parse).transpose()?;
    let saved = given.clone().or(remembered);
    let address = saved.as_ref().map(Pairing::address).unwrap_or_default();
    let connect_at_start = given.is_some();
    let mut viewport = egui::ViewportBuilder::default()
        .with_title("Heyhand")
        .with_app_id("heyhand")
        .with_inner_size([1320.0, 820.0])
        .with_min_inner_size([820.0, 520.0]);
    if let Some(icon) = heyhand_ui::icon(Product::App) {
        viewport = viewport.with_icon(icon);
    }
    let options = eframe::NativeOptions { viewport, ..Default::default() };
    eframe::run_native(
        "heyhand",
        options,
        Box::new(move |cc| {
            Ok(Box::new(App {
                brand: Brand::install(&cc.egui_ctx),
                address,
                code: String::new(),
                saved,
                pairing: None,
                connect_at_start,
                remote_file,
                mcp_url,
                target,
                session: None,
                view: Arc::new(Mutex::new(View::new())),
                error: None,
                copied: None,
                texture: None,
                shown_seq: 0,
                ring: None,
            }))
        }),
    )
    .map_err(|e| anyhow::anyhow!("cannot open the window: {e}"))
}

struct App {
    brand: Brand,
    /// The remote computer's address, in its text field.
    address: String,
    /// The code the agent shows, in its text field. Needed the first time only.
    code: String,
    /// The last remote computer paired with, which needs no code again.
    saved: Option<Pairing>,
    /// A pairing with a code that is under way.
    pairing: Option<Receiver<Result<Pairing, String>>>,
    connect_at_start: bool,
    remote_file: PathBuf,
    mcp_url: String,
    target: http::Target,
    session: Option<Arc<Session>>,
    view: SharedView,
    /// Why the last Connect did not start.
    error: Option<String>,
    /// Which of the copy buttons was last pressed, and when.
    copied: Option<(&'static str, Instant)>,
    texture: Option<egui::TextureHandle>,
    shown_seq: u64,
    /// Where the pointer is drawn, as a fraction of the display.
    ring: Option<(f32, f32)>,
}

impl App {
    fn connect(&mut self, ctx: &egui::Context) {
        self.disconnect();
        self.error = None;
        let typed = self.address.trim().to_owned();
        // A whole pairing link works in place of an address and a code.
        if typed.starts_with("heyhand://") {
            match Pairing::parse(&typed) {
                Ok(pairing) => {
                    self.address = pairing.address();
                    self.start(pairing, ctx);
                }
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
            match self.saved.clone().filter(|saved| saved.host == host && saved.port == port) {
                Some(pairing) => self.start(pairing, ctx),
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

    /// Connects with a pairing, and remembers it for next time.
    fn start(&mut self, pairing: Pairing, ctx: &egui::Context) {
        // The link holds the token, so the file is for this user only.
        let _ = write_private(&self.remote_file, pairing.to_url().as_bytes());
        self.saved = Some(pairing.clone());
        let ctx = ctx.clone();
        let session = Session::start(pairing, self.view.clone(), move || ctx.request_repaint());
        *lock(&self.target) = Some(session.clone());
        self.session = Some(session);
    }

    /// Takes the result of a pairing that has finished.
    fn finish_pairing(&mut self, ctx: &egui::Context) {
        let Some(result) = self.pairing.as_ref().and_then(|receiver| receiver.try_recv().ok()) else { return };
        self.pairing = None;
        match result {
            Ok(pairing) => {
                self.code.clear();
                self.start(pairing, ctx);
            }
            Err(error) => self.error = Some(error),
        }
    }

    fn disconnect(&mut self) {
        self.pairing = None;
        *lock(&self.target) = None;
        if let Some(session) = self.session.take() {
            session.stop();
        }
        self.texture = None;
        self.shown_seq = 0;
        self.ring = None;
    }

    /// The state of the connection, in a colour and a few words.
    fn state(&self) -> (egui::Color32, String) {
        let status = lock(&self.view).status.clone();
        match (&self.error, status) {
            (Some(error), _) => (RED, error.clone()),
            _ if self.pairing.is_some() => (AMBER, "Pairing…".to_owned()),
            (_, Status::Disconnected) => (FAINT, "Not connected".to_owned()),
            (_, Status::Connecting) => (AMBER, "Connecting…".to_owned()),
            (_, Status::Connected { host, width, height }) => {
                (GREEN, format!("Connected to {host} · {width} × {height}"))
            }
            (_, Status::Retrying(error)) => (RED, format!("{error} · retrying…")),
        }
    }

    fn remote(&mut self, ui: &mut egui::Ui) {
        card(ui, |ui| {
            ui.label(text("Remote computer", Weight::Bold, 16.0));
            let busy = self.session.is_some() || self.pairing.is_some();
            fn field<'a>(value: &'a mut String, hint: &str) -> egui::TextEdit<'a> {
                egui::TextEdit::singleline(value)
                    .hint_text(egui::RichText::new(hint).color(FAINT))
                    .margin(egui::Margin::symmetric(10, 8))
                    .desired_width(f32::INFINITY)
            }
            caption(ui, "ADDRESS");
            let address = ui.add_enabled(!busy, field(&mut self.address, "Shown in the agent's window"));
            caption(ui, "CODE OR PASSWORD");
            let paired = self.saved.as_ref().is_some_and(|saved| saved.address() == self.address.trim());
            let hint = if paired { "Not needed again" } else { "The agent's 8-digit code, or its password" };
            // A code is used up at once and may be read; a password is covered.
            let covered = self.code.chars().any(|c| !c.is_ascii_digit() && !c.is_whitespace() && c != '-');
            let code = ui.add_enabled(!busy, field(&mut self.code, hint).password(covered));
            let entered = (address.lost_focus() || code.lost_focus()) && ui.input(|i| i.key_pressed(egui::Key::Enter));
            ui.add_space(4.0);
            let wide = [ui.available_width(), 38.0];
            if busy {
                let label = if self.session.is_some() { "Disconnect" } else { "Cancel" };
                if ui.add_sized(wide, egui::Button::new(label)).clicked() {
                    self.disconnect();
                }
            } else if ui.add_sized(wide, primary("Connect")).clicked() || entered {
                self.connect(ui.ctx());
            }
            ui.add_space(2.0);
            let (color, words) = self.state();
            chip(ui, color, &words);
        });
    }

    fn mcp(&mut self, ui: &mut egui::Ui) {
        card(ui, |ui| {
            ui.label(text("Connect your AI", Weight::Bold, 16.0));
            ui.add(
                egui::Label::new(
                    egui::RichText::new("Give your AI this MCP address. It stays the same every time.")
                        .size(13.0)
                        .color(MUTED),
                )
                .wrap(),
            );
            egui::Frame::new()
                .fill(WELL)
                .stroke(egui::Stroke::new(1.0, LINE))
                .corner_radius(egui::CornerRadius::same(8))
                .inner_margin(egui::Margin::symmetric(10, 8))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.add(
                        egui::Label::new(egui::RichText::new(&self.mcp_url).monospace().size(12.0).color(ICE))
                            .truncate(),
                    )
                    .on_hover_text(&self.mcp_url);
                });
            let command = format!("claude mcp add --transport http heyhand {}", self.mcp_url);
            let fresh = self.copied.filter(|(_, at)| at.elapsed() < COPIED_NOTE);
            for (name, value) in [("Copy address", &self.mcp_url), ("Copy command for Claude Code", &command)] {
                let done = fresh.is_some_and(|(copied, _)| copied == name);
                let button = egui::Button::new(if done { "Copied" } else { name });
                if ui.add_sized([ui.available_width(), 36.0], button).clicked() {
                    ui.ctx().copy_text(value.clone());
                    self.copied = Some((name, Instant::now()));
                }
            }
            if let Some((_, at)) = fresh {
                ui.ctx().request_repaint_after(COPIED_NOTE.saturating_sub(at.elapsed()));
            }
        });
    }

    fn activity(&self, ui: &mut egui::Ui, bottom: f32) {
        card(ui, |ui| {
            caption(ui, "WHAT THE AI IS DOING");
            let view = lock(&self.view);
            if view.log.is_empty() {
                ui.add(
                    egui::Label::new(
                        egui::RichText::new("Nothing yet. Ask your AI to use the remote computer.")
                            .size(13.0)
                            .color(FAINT),
                    )
                    .wrap(),
                );
            }
            let height = heyhand_ui::log_height(ui, bottom);
            egui::ScrollArea::vertical().stick_to_bottom(true).auto_shrink(false).max_height(height).show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 6.0;
                for line in &view.log {
                    let seconds = line.at.duration_since(view.started).as_secs();
                    let stamp = format!("{:02}:{:02}", seconds / 60, seconds % 60);
                    heyhand_ui::log_line(ui, &stamp, &line.text, line.failed);
                }
            });
        });
    }

    fn side(&mut self, ui: &mut egui::Ui) {
        egui::Panel::bottom("side-foot")
            .frame(egui::Frame::new().inner_margin(egui::Margin { left: 2, right: 2, top: 6, bottom: 0 }))
            .show_separator_line(false)
            .show(ui, heyhand_ui::site);
        egui::CentralPanel::default().frame(egui::Frame::new()).show(ui, |ui| {
            heyhand_ui::column(ui, |ui, bottom| {
                ui.spacing_mut().item_spacing.y = 12.0;
                ui.horizontal(|ui| {
                    self.brand.logo(ui, None);
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), heyhand_ui::by_neurlap);
                });
                ui.add_space(2.0);
                self.remote(ui);
                self.mcp(ui);
                self.activity(ui, bottom);
            });
        });
    }

    /// What the mirror's place shows before there is a screen to show.
    fn empty(&self, ui: &mut egui::Ui) {
        let waiting = self.session.is_some();
        ui.vertical_centered(|ui| {
            ui.add_space((ui.available_height() - 230.0).max(0.0) / 2.0);
            self.brand.symbol(ui, 84.0, egui::Color32::from_white_alpha(if waiting { 255 } else { 110 }));
            ui.add_space(14.0);
            if waiting {
                ui.label(text("Waiting for the remote screen…", Weight::Bold, 20.0));
            } else {
                ui.label(text("No computer connected", Weight::Bold, 20.0));
                ui.add_space(2.0);
                let steps = "Open Heyhand Agent on the computer you want your AI to use,\nthen enter the address and code it shows.";
                ui.label(egui::RichText::new(steps).size(14.0).color(MUTED));
            }
        });
    }

    fn mirror(&mut self, ui: &mut egui::Ui) {
        let (pointer, click) = {
            let view = lock(&self.view);
            if let Some(frame) = view.frame.as_ref().filter(|f| f.seq != self.shown_seq) {
                let image = egui::ColorImage::from_rgb([frame.width, frame.height], &frame.rgb);
                match &mut self.texture {
                    Some(texture) => texture.set(image, egui::TextureOptions::LINEAR),
                    None => self.texture = Some(ui.ctx().load_texture("mirror", image, egui::TextureOptions::LINEAR)),
                }
                self.shown_seq = frame.seq;
            }
            (view.frame.as_ref().and_then(|f| f.pointer), view.click)
        };
        let Some(texture) = &self.texture else {
            self.empty(ui);
            return;
        };

        // Fit the remote screen into the space, keeping its shape.
        let space = ui.available_rect_before_wrap();
        let size = texture.resolution_vec2();
        let scale = (space.width() / size.x).min(space.height() / size.y);
        let rect = egui::Rect::from_center_size(space.center(), size * scale);
        let painter = ui.painter_at(space);
        let uv = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0));
        let corners = egui::CornerRadius::same(8);
        painter
            .add(egui::epaint::RectShape::filled(rect, corners, egui::Color32::WHITE).with_texture(texture.id(), uv));
        painter.rect_stroke(rect, corners, egui::Stroke::new(1.0, LINE), egui::StrokeKind::Outside);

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
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        if std::mem::take(&mut self.connect_at_start) {
            self.connect(ui.ctx());
        }
        self.finish_pairing(ui.ctx());
        let side = egui::Frame::new().fill(INK).inner_margin(egui::Margin { left: 18, right: 14, top: 18, bottom: 14 });
        egui::Panel::left("side")
            .frame(side)
            .exact_size(SIDE_WIDTH)
            .resizable(false)
            .show_separator_line(false)
            .show(ui, |ui| self.side(ui));
        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(WELL).inner_margin(egui::Margin::same(14)))
            .show(ui, |ui| self.mirror(ui));
    }
}

impl Drop for App {
    fn drop(&mut self) {
        self.disconnect();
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
