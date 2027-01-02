//! Only coarse platform details. Never include account names, paths or window titles.
use super::Desktop;
use serde_json::{json, Value};

pub(super) fn details(_desktop: &Desktop, (width, height): (u32, u32), backend: &str) -> Value {
    #[cfg(target_os = "macos")]
    let (os, scale, layout, language) = {
        use core_graphics::display::CGDisplay;
        fn read(args: &[&str]) -> Option<String> {
            let output = std::process::Command::new("/usr/bin/defaults").args(args).output().ok()?;
            output.status.success().then(|| String::from_utf8_lossy(&output.stdout).trim().to_owned())
        }
        let layout = read(&["read", "com.apple.HIToolbox", "AppleCurrentKeyboardLayoutInputSourceID"]);
        let locale = read(&["read", "-g", "AppleLocale"]);
        let display = CGDisplay::main();
        let points = display.bounds().size.width;
        let pixels = display.display_mode().map_or_else(|| display.pixels_wide(), |mode| mode.pixel_width());
        ("macOS", (points > 0.).then(|| (100. * pixels as f64 / points).round() as u32), layout, locale)
    };
    #[cfg(windows)]
    let (os, scale, layout, language) = {
        use windows_sys::Win32::UI::HiDpi::GetDpiForSystem;
        let dpi = unsafe { GetDpiForSystem() };
        let layout = super::windows::foreground_layout() as usize;
        let mut locale = [0u16; 85];
        #[link(name = "kernel32")]
        extern "system" {
            fn GetUserDefaultLocaleName(buf: *mut u16, len: i32) -> i32;
        }
        let len = unsafe { GetUserDefaultLocaleName(locale.as_mut_ptr(), 85) };
        (
            "Windows",
            (dpi > 0).then_some((dpi * 100 + 48) / 96),
            (layout != 0).then(|| format!("HKL {:08X}", layout as u32)),
            (len > 1).then(|| String::from_utf16_lossy(&locale[..len as usize - 1])),
        )
    };
    #[cfg(all(unix, not(target_os = "macos")))]
    let (os, scale, layout, language) = {
        let logical = match _desktop {
            Desktop::Wayland(w) => w.logical_width(),
            Desktop::X11(_) => None,
        };
        let layout = super::layout::Layouts::read().and_then(|l| l.active_name().map(str::to_owned));
        ("Linux", logical.map(|w| (width * 100 + w / 2) / w), layout, std::env::var("LANG").ok())
    };
    json!({
        "os": os,
        "backend": backend,
        "resolution": format!("{width}x{height}"),
        "scaling_percent": scale,
        "keyboard_layout": layout,
        "language": language
    })
}
