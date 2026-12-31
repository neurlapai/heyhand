//! Key names and combinations, as X11 keysyms.
//!
//! A combination is `+`-joined, such as `ctrl+shift+t`. Names follow the X11
//! keysym names (`Return`, `Page_Down`), match without regard to case, and
//! have the usual short forms (`enter`, `esc`, `cmd`). A single character
//! stands for itself.

use anyhow::{anyhow, bail, Result};

#[cfg_attr(any(windows, target_os = "macos"), allow(dead_code))]
pub const SHIFT_L: u32 = 0xffe1;

/// The keysym that produces `c`.
pub fn keysym_for_char(c: char) -> u32 {
    match c {
        '\n' | '\r' => 0xff0d,
        '\t' => 0xff09,
        '\u{8}' => 0xff08,
        '\u{1b}' => 0xff1b,
        // Latin-1 keysyms equal their code points; the rest of Unicode is offset.
        c if matches!(c as u32, 0x20..=0x7e | 0xa0..=0xff) => c as u32,
        c => 0x0100_0000 + c as u32,
    }
}

/// The character a keysym produces, if it is a character and not a named key.
#[cfg_attr(not(any(windows, target_os = "macos")), allow(dead_code))]
pub fn char_for_keysym(keysym: u32) -> Option<char> {
    match keysym {
        0x20..=0x7e | 0xa0..=0xff => char::from_u32(keysym),
        0x0100_0000..=0x0110_ffff => char::from_u32(keysym - 0x0100_0000),
        _ => None,
    }
}

pub fn keysym_for_name(name: &str) -> Option<u32> {
    let mut chars = name.chars();
    if let (Some(c), None) = (chars.next(), chars.next()) {
        return Some(keysym_for_char(c));
    }
    let lower = name.to_ascii_lowercase();
    if let Some(n) = lower.strip_prefix('f').and_then(|n| n.parse::<u32>().ok()) {
        return (1..=24).contains(&n).then(|| 0xffbe + n - 1);
    }
    if let Some(n) = lower.strip_prefix("kp_").and_then(|n| n.parse::<u32>().ok()) {
        return (n <= 9).then(|| 0xffb0 + n);
    }
    Some(match lower.as_str() {
        "return" | "enter" => 0xff0d,
        "kp_enter" => 0xff8d,
        "escape" | "esc" => 0xff1b,
        "tab" => 0xff09,
        "backspace" => 0xff08,
        "delete" | "del" => 0xffff,
        "insert" | "ins" => 0xff63,
        "space" => 0x20,
        "home" => 0xff50,
        "left" => 0xff51,
        "up" => 0xff52,
        "right" => 0xff53,
        "down" => 0xff54,
        "page_up" | "pageup" | "prior" | "pgup" => 0xff55,
        "page_down" | "pagedown" | "next" | "pgdn" => 0xff56,
        "end" => 0xff57,
        "shift" | "shift_l" => SHIFT_L,
        "shift_r" => 0xffe2,
        "ctrl" | "control" | "control_l" => 0xffe3,
        "control_r" => 0xffe4,
        "caps_lock" | "capslock" => 0xffe5,
        "meta" | "meta_l" => 0xffe7,
        "meta_r" => 0xffe8,
        "alt" | "alt_l" | "option" => 0xffe9,
        "alt_r" => 0xffea,
        "altgr" | "iso_level3_shift" => 0xfe03,
        "super" | "super_l" | "win" | "windows" | "cmd" | "command" => 0xffeb,
        "super_r" => 0xffec,
        "menu" => 0xff67,
        "print" | "printscreen" | "print_screen" => 0xff61,
        "pause" => 0xff13,
        "scroll_lock" => 0xff14,
        "num_lock" => 0xff7f,
        "kp_add" => 0xffab,
        "kp_subtract" => 0xffad,
        "kp_multiply" => 0xffaa,
        "kp_divide" => 0xffaf,
        "kp_decimal" => 0xffae,
        "plus" => 0x2b,
        "minus" => 0x2d,
        "equal" => 0x3d,
        "comma" => 0x2c,
        "period" => 0x2e,
        "slash" => 0x2f,
        "backslash" => 0x5c,
        "semicolon" => 0x3b,
        "apostrophe" => 0x27,
        "grave" => 0x60,
        "bracketleft" => 0x5b,
        "bracketright" => 0x5d,
        "xf86audiomute" => 0x1008_ff12,
        "xf86audiolowervolume" => 0x1008_ff11,
        "xf86audioraisevolume" => 0x1008_ff13,
        _ => return None,
    })
}

/// The keysyms of a combination, in the order to press them.
pub fn parse_combo(combo: &str) -> Result<Vec<u32>> {
    if combo.is_empty() {
        bail!("no key given");
    }
    // A `+` that is itself the key: alone, or after the last separator.
    let (head, last) = if combo == "+" {
        ("", Some("+"))
    } else if let Some(head) = combo.strip_suffix("++") {
        (head, Some("+"))
    } else {
        (combo, None)
    };
    head.split('+')
        .filter(|part| !(part.is_empty() && last.is_some()))
        .chain(last)
        .map(|part| {
            let part = part.trim();
            keysym_for_name(part).ok_or_else(|| anyhow!("unknown key {part:?}"))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn combos() {
        assert_eq!(parse_combo("ctrl+s").unwrap(), [0xffe3, 0x73]);
        assert_eq!(parse_combo("Ctrl+Shift+T").unwrap(), [0xffe3, 0xffe1, 0x54]);
        assert_eq!(parse_combo("Return").unwrap(), [0xff0d]);
        assert_eq!(parse_combo("alt+Tab").unwrap(), [0xffe9, 0xff09]);
        assert_eq!(parse_combo("F5").unwrap(), [0xffc2]);
        assert_eq!(parse_combo("Page_Down").unwrap(), [0xff56]);
    }

    #[test]
    fn plus_as_a_key() {
        assert_eq!(parse_combo("+").unwrap(), [0x2b]);
        assert_eq!(parse_combo("ctrl++").unwrap(), [0xffe3, 0x2b]);
        assert_eq!(parse_combo("ctrl+plus").unwrap(), [0xffe3, 0x2b]);
    }

    #[test]
    fn unknown_names_fail() {
        assert!(parse_combo("ctrl+nosuchkey").is_err());
        assert!(parse_combo("").is_err());
        assert!(parse_combo("f99").is_err());
    }

    #[test]
    fn keysyms_back_to_characters() {
        for c in ['a', 'é', '€', '🙂'] {
            assert_eq!(char_for_keysym(keysym_for_char(c)), Some(c));
        }
        assert_eq!(char_for_keysym(0xff0d), None, "Return is a key, not a character");
    }

    #[test]
    fn characters() {
        assert_eq!(keysym_for_char('a'), 0x61);
        assert_eq!(keysym_for_char('é'), 0xe9);
        assert_eq!(keysym_for_char('€'), 0x0100_20ac);
        assert_eq!(keysym_for_char('\n'), 0xff0d);
    }
}
