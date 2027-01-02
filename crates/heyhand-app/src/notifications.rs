//! Keep desktop alerts off the UI and MCP threads. Neither device labels nor
//! model-provided text belong in a notification that might reach a lock screen.
use eframe::egui;
use std::sync::{mpsc, Arc};

pub type Waker = Arc<dyn Fn(Notice) + Send + Sync>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Notice {
    Access,
    Login,
    Assistance,
    Disconnected,
}

impl Notice {
    fn body(self) -> &'static str {
        match self {
            Self::Access => "Review a request for computer access.",
            Self::Login => "Open Heyhand to sign in privately.",
            Self::Assistance => "Your AI needs help with a step. Open Heyhand to take over.",
            Self::Disconnected => "Lost connection to a computer. Heyhand is reconnecting.",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Issue {
    Disabled,
    Unavailable,
}

enum Event {
    Check,
    Alert(Notice),
}

pub struct Desktop {
    events: mpsc::SyncSender<Event>,
    updates: mpsc::Receiver<Option<Issue>>,
    focused: bool,
    issue: Option<Issue>,
    dismissed: bool,
    settings_failed: bool,
}

pub fn desktop(ctx: egui::Context) -> (Desktop, impl Fn(Notice) + Send + Sync) {
    let (send, receive) = mpsc::sync_channel(16);
    let (updates, results) = mpsc::channel();
    let desktop = Desktop {
        events: send.clone(),
        updates: results,
        focused: true,
        issue: None,
        dismissed: false,
        settings_failed: false,
    };
    let _ = send.try_send(Event::Check);
    std::thread::spawn(move || {
        while let Ok(event) = receive.recv() {
            let issue = match event {
                Event::Check => {
                    let Some(enabled) = permission() else { continue };
                    (!enabled).then_some(Issue::Disabled)
                }
                Event::Alert(notice) => {
                    ctx.request_repaint();
                    if !ctx.input(|i| background(i.focused, i.viewport().minimized)) {
                        continue;
                    }
                    ctx.send_viewport_cmd(egui::ViewportCommand::RequestUserAttention(
                        egui::UserAttentionType::Informational,
                    ));
                    send_alert(notice)
                }
            };
            if updates.send(issue).is_err() {
                break;
            }
            ctx.request_repaint();
        }
    });
    (desktop, move |notice| {
        let _ = send.try_send(Event::Alert(notice));
    })
}

// Querying settings must never prompt. Only a real background request can ask.
#[cfg(target_os = "macos")]
fn permission() -> Option<bool> {
    use mac_usernotifications::{blocking, AuthorizationStatus, NotificationSettingStatus};
    let settings = blocking::get_notification_settings().ok()?;
    match settings.authorization_status {
        AuthorizationStatus::Denied => Some(false),
        AuthorizationStatus::Authorized => Some(settings.alert_enabled != NotificationSettingStatus::Disabled),
        _ => None,
    }
}

#[cfg(windows)]
fn permission() -> Option<bool> {
    use windows::UI::Notifications::{NotificationSetting, ToastNotificationManager};
    // Match the sender used by notify-rust for portable Windows binaries.
    let id = tauri_winrt_notification::Toast::POWERSHELL_APP_ID;
    let notifier = ToastNotificationManager::CreateToastNotifierWithId(&id.into()).ok()?;
    Some(notifier.Setting().ok()? == NotificationSetting::Enabled)
}

#[cfg(not(any(windows, target_os = "macos")))]
fn permission() -> Option<bool> {
    // The Linux notification service has no standard per-app authorization query.
    None
}

#[cfg(target_os = "macos")]
fn send_alert(notice: Notice) -> Option<Issue> {
    use mac_usernotifications::{blocking, check_bundle, Notification};
    // Unbundled development binaries only have the Dock cue.
    check_bundle().ok()?;
    match permission() {
        Some(false) => return Some(Issue::Disabled),
        None => match blocking::request_auth() {
            Ok(false) => return Some(Issue::Disabled),
            Err(_) => return Some(Issue::Unavailable),
            Ok(true) => {}
        },
        Some(true) => {}
    }
    // Fire-and-forget delivery works from this worker even during an egui
    // repaint, when the response-waiting API can report a stopped main loop.
    let banner = Notification::new().title("Heyhand").message(notice.body());
    blocking::send(banner).err().map(|_| Issue::Unavailable)
}

#[cfg(not(target_os = "macos"))]
fn send_alert(notice: Notice) -> Option<Issue> {
    if permission() == Some(false) {
        return Some(Issue::Disabled);
    }
    notify_rust::Notification::new()
        .appname("Heyhand")
        .summary("Heyhand")
        .body(notice.body())
        .show()
        .err()
        .map(|_| Issue::Unavailable)
}

fn open_settings() -> bool {
    #[cfg(target_os = "macos")]
    let (program, arg) = ("/usr/bin/open", "x-apple.systempreferences:com.apple.Notifications-Settings.extension");
    #[cfg(windows)]
    let (program, arg) = ("explorer.exe", "ms-settings:notifications");
    #[cfg(not(any(windows, target_os = "macos")))]
    let (program, arg) = if std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default().contains("KDE") {
        ("systemsettings", "kcm_notifications")
    } else {
        ("gnome-control-center", "notifications")
    };
    match std::process::Command::new(program).arg(arg).spawn() {
        Ok(mut child) => {
            std::thread::spawn(move || {
                let _ = child.wait();
            });
            true
        }
        Err(_) => false,
    }
}

impl Desktop {
    pub fn show(&mut self, ui: &mut egui::Ui, brand: &heyhand_ui::Brand) {
        let focused = ui.input(|i| !background(i.focused, i.viewport().minimized));
        if focused && !self.focused {
            let _ = self.events.try_send(Event::Check);
        }
        self.focused = focused;
        while let Ok(issue) = self.updates.try_recv() {
            if self.issue != issue {
                self.dismissed = false;
                self.settings_failed = false;
                self.issue = issue;
            }
        }
        let Some(issue) = self.issue.filter(|_| !self.dismissed) else { return };
        egui::Panel::top("notification-permission")
            .frame(egui::Frame::new().inner_margin(egui::Margin::symmetric(0, 5)))
            .show_separator_line(false)
            .show(ui, |ui| {
                use heyhand_ui::{text, Icon, Weight, AMBER, MUTED, SURFACE};
                egui::Frame::new().fill(SURFACE).corner_radius(14).inner_margin(10).show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 8.;
                        ui.add(brand.glyph(Icon::Warning, 19., AMBER));
                        let action_width = 144.;
                        let width = ui.available_width() - action_width - 34. - 2. * ui.spacing().item_spacing.x;
                        ui.allocate_ui_with_layout(
                            egui::vec2(width, 36.),
                            egui::Layout::top_down(egui::Align::Min),
                            |ui| {
                                ui.spacing_mut().item_spacing.y = 2.;
                                let (title, hint) = match issue {
                                    Issue::Disabled => {
                                        ("Notifications are off", "Allow alerts so you know when your AI needs you.")
                                    }
                                    Issue::Unavailable => (
                                        "Couldn’t send a notification",
                                        "Check your notification settings. Requests still appear here.",
                                    ),
                                };
                                ui.label(text(title, Weight::SemiBold, 14.));
                                let hint = if self.settings_failed {
                                    "Open notification settings on this computer to allow alerts."
                                } else {
                                    hint
                                };
                                ui.label(text(hint, Weight::Medium, 13.).color(MUTED));
                            },
                        );
                        if ui.add_sized([action_width, 36.], brand.action(Icon::External, "Open Settings")).clicked() {
                            self.settings_failed = !open_settings();
                        }
                        if brand.tool(ui, Icon::Close, "Dismiss for this session").clicked() {
                            self.dismissed = true;
                        }
                    });
                });
            });
    }
}

fn background(focused: bool, minimized: Option<bool>) -> bool {
    !focused || minimized == Some(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disabled_banner_fits_the_smallest_window_and_clears_on_return() {
        let (events, requests) = mpsc::sync_channel(8);
        let (send, updates) = mpsc::channel();
        let mut desktop =
            Desktop { events, updates, focused: true, issue: None, dismissed: false, settings_failed: false };
        let ctx = egui::Context::default();
        let brand = heyhand_ui::Brand::install(&ctx, heyhand_ui::Product::App);
        // The minimum 820-point window, less the sidebar and mirror margins.
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(486., 380.));
        let frame = |desktop: &mut Desktop, focused| {
            let raw = egui::RawInput { screen_rect: Some(screen), focused, ..Default::default() };
            let mut out = ctx.run_ui(raw, |ui| desktop.show(ui, &brand));
            out.textures_delta.clear();
            out.shapes
                .into_iter()
                .filter_map(|shape| match shape.shape {
                    egui::Shape::Text(t) => {
                        assert!(screen.contains_rect(t.visual_bounding_rect()), "{}", t.galley.text());
                        Some(t.galley.text().to_owned())
                    }
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        assert!(frame(&mut desktop, true).is_empty());
        send.send(Some(Issue::Disabled)).unwrap();
        let labels = frame(&mut desktop, true);
        assert!(labels.iter().any(|l| l == "Notifications are off"));
        assert!(labels.iter().any(|l| l == "Open Settings"));
        desktop.dismissed = true;
        send.send(Some(Issue::Disabled)).unwrap();
        assert!(frame(&mut desktop, false).is_empty());
        frame(&mut desktop, true);
        assert!(matches!(requests.try_recv(), Ok(Event::Check)));
        send.send(None).unwrap();
        assert!(frame(&mut desktop, true).is_empty());
        assert!(!desktop.dismissed);
        send.send(Some(Issue::Disabled)).unwrap();
        assert!(!frame(&mut desktop, true).is_empty());
        send.send(None).unwrap();
        assert!(frame(&mut desktop, true).is_empty());
        send.send(Some(Issue::Unavailable)).unwrap();
        assert!(frame(&mut desktop, true).iter().any(|l| l == "Couldn’t send a notification"));
    }

    #[test]
    fn only_alert_when_out_of_focus_or_minimized() {
        assert!(!background(true, None));
        assert!(!background(true, Some(false)));
        assert!(background(false, None));
        assert!(background(true, Some(true)));
        assert!(background(false, Some(false)));
    }
}
