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

pub fn desktop(ctx: egui::Context) -> impl Fn(Notice) + Send + Sync {
    let (send, receive) = mpsc::sync_channel::<Notice>(16);
    std::thread::spawn(move || {
        while let Ok(notice) = receive.recv() {
            ctx.request_repaint();
            if !ctx.input(|i| background(i.focused, i.viewport().minimized)) {
                continue;
            }
            // Keep a dock/taskbar cue even if the OS suppresses banners.
            ctx.send_viewport_cmd(egui::ViewportCommand::RequestUserAttention(egui::UserAttentionType::Informational));
            // macOS requires a bundled app. Ask on the first background event,
            // with the main thread free to service the system permission sheet.
            #[cfg(target_os = "macos")]
            if !notify_rust::request_auth_blocking().unwrap_or(false) {
                continue;
            }
            let _ = notify_rust::Notification::new().appname("Heyhand").summary("Heyhand").body(notice.body()).show();
        }
    });
    move |notice| {
        let _ = send.try_send(notice);
    }
}

fn background(focused: bool, minimized: Option<bool>) -> bool {
    !focused || minimized == Some(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_alert_when_out_of_focus_or_minimized() {
        assert!(!background(true, None));
        assert!(!background(true, Some(false)));
        assert!(background(false, None));
        assert!(background(true, Some(true)));
        assert!(background(false, Some(false)));
    }
}
