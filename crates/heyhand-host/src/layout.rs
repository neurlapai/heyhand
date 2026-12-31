//! The keyboard layouts of a Wayland session, as far as another program can learn them.
//!
//! The desktop presses a key for a character only if the layout that is
//! active at that moment has it, and drops any other without a word. Which
//! keys there are is read from the X server the desktop runs for older
//! programs, which is given the same keyboard. Which layout is active is known
//! on GNOME alone, from its settings; the X server learns it only while one of
//! its own windows has the keyboard.

use std::collections::HashMap;
use std::process::Command;
use x11rb::protocol::xkb::{self, ConnectionExt as _};
use xkeysym::Keysym;

/// The X server numbers keys eight higher than the kernel does.
const X_KEYCODE_OFFSET: u8 = 8;

/// One place a keysym sits on the keyboard.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Place {
    keycode: u8,
    /// Which of the key's layouts it belongs to.
    layout: usize,
    /// How many layouts the key has. A key with fewer than the keyboard, as
    /// the space bar has, serves the others by starting over from its first.
    of: usize,
    /// Its level on the key: 0 plain, 1 with Shift, higher ones with further modifiers.
    level: usize,
    /// The keysym as the keyboard names it, which is what the desktop looks for.
    keysym: u32,
}

/// How to press a key that was found.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Key {
    /// The keysym as the keyboard names it.
    pub keysym: u32,
    /// The key as the kernel numbers it and whether Shift goes with it, if
    /// the key alone or with Shift gives the character in its own layout.
    pub position: Option<(i32, bool)>,
}

#[derive(Debug, PartialEq)]
pub enum Found {
    /// The active layout has it, or which layout is active is not known.
    Here(Key),
    /// Only a layout that is not the active one has it.
    Elsewhere(Key),
    Nowhere,
}

pub struct Layouts {
    places: HashMap<u32, Vec<Place>>,
    /// Which layout is active, if that is known.
    active: Option<usize>,
    /// The name of the active layout, for messages.
    name: Option<String>,
}

impl Layouts {
    /// Reads the keyboard, or gives `None` where no X server answers.
    pub fn read() -> Option<Self> {
        let (conn, _) = x11rb::connect(None).ok()?;
        conn.xkb_use_extension(1, 0).ok()?.reply().ok().filter(|reply| reply.supported)?;
        let core_keyboard = u16::from(xkb::ID::USE_CORE_KBD);
        let reply = conn
            .xkb_get_map(
                core_keyboard,
                xkb::MapPart::KEY_SYMS,
                xkb::MapPart::from(0u16),
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                xkb::VMod::from(0u16),
                0,
                0,
                0,
                0,
                0,
                0,
            )
            .ok()?
            .reply()
            .ok()?;
        let keys: Vec<(u8, usize, Vec<u32>)> = reply
            .map
            .syms_rtrn?
            .into_iter()
            .enumerate()
            .map(|(i, key)| (reply.first_key_sym.wrapping_add(i as u8), usize::from(key.width), key.syms))
            .collect();
        let (active, name) = match gnome_layouts() {
            Some((names, Some(active))) => (Some(active), names.into_iter().nth(active)),
            _ => (None, None),
        };
        Some(Self::from_keys(&keys, active, name))
    }

    /// `keys` gives for each key its number, how many levels each of its
    /// layouts has, and its keysyms: every level of the first layout, then of
    /// the second, and so on.
    fn from_keys(keys: &[(u8, usize, Vec<u32>)], active: Option<usize>, name: Option<String>) -> Self {
        let mut places: HashMap<u32, Vec<Place>> = HashMap::new();
        for (keycode, width, keysyms) in keys {
            for (i, keysym) in keysyms.iter().copied().enumerate().filter(|(_, keysym)| *keysym != 0) {
                let width = (*width).max(1);
                let of = keysyms.len().div_ceil(width).max(1);
                let place = Place { keycode: *keycode, layout: i / width, of, level: i % width, keysym };
                places.entry(canonical(keysym)).or_default().push(place);
            }
        }
        Self { places, active, name }
    }

    pub fn active_name(&self) -> Option<&str> {
        self.name.as_deref().filter(|_| self.active.is_some())
    }

    pub fn find(&self, keysym: u32) -> Found {
        let places = match self.places.get(&canonical(keysym)) {
            Some(places) => places.as_slice(),
            // A key that lists only a lowercase letter also gives its capital.
            None => match char::from_u32(keysym).filter(char::is_ascii_uppercase) {
                Some(capital) if self.places.contains_key(&(capital.to_ascii_lowercase() as u32)) => {
                    return Found::Here(Key { keysym, position: None })
                }
                _ => return Found::Nowhere,
            },
        };
        let key = |place: &Place| Key {
            keysym: place.keysym,
            position: (place.level < 2)
                .then(|| (i32::from(place.keycode.saturating_sub(X_KEYCODE_OFFSET)), place.level == 1)),
        };
        let Some(active) = self.active else { return Found::Here(key(&places[0])) };
        match places.iter().find(|place| place.layout == active % place.of) {
            Some(place) => Found::Here(key(place)),
            None => Found::Elsewhere(key(&places[0])),
        }
    }
}

/// One form for the two ways a keysym can name a character: by an old
/// name of its own (Arabic, Cyrillic, Greek and others have them) or by its
/// Unicode number.
pub fn canonical(keysym: u32) -> u32 {
    match keysym {
        0x0100_0000..=0x0110_ffff => match char::from_u32(keysym - 0x0100_0000).map(Keysym::from_char) {
            Some(named) if named != Keysym::NoSymbol => named.raw(),
            _ => keysym,
        },
        _ => keysym,
    }
}

/// The keyboard layouts GNOME is set to, in the order of the keyboard's
/// table, and which of them is active. GNOME records the layouts by how
/// recently each was used, when its input service runs.
fn gnome_layouts() -> Option<(Vec<String>, Option<usize>)> {
    let setting = |key: &str| {
        let output = Command::new("gsettings").args(["get", "org.gnome.desktop.input-sources", key]).output().ok()?;
        output.status.success().then(|| String::from_utf8_lossy(&output.stdout).into_owned())
    };
    let sources = sources_in(&setting("sources")?);
    // With a layout per window, the active one depends on the window in front.
    if sources.is_empty() || setting("per-window")?.trim() != "false" {
        return None;
    }
    let recent = sources_in(&setting("mru-sources")?);
    Some(active_of(sources, &recent))
}

fn active_of(sources: Vec<String>, recent: &[String]) -> (Vec<String>, Option<usize>) {
    let active = match recent.first() {
        Some(latest) => sources.iter().position(|source| source == latest),
        None if sources.len() == 1 => Some(0),
        None => None,
    };
    (sources, active)
}

/// The names in a setting such as `[('xkb', 'us'), ('xkb', 'ara+mac')]`.
fn sources_in(setting: &str) -> Vec<String> {
    setting.split('(').skip(1).filter_map(|pair| pair.split('\'').nth(3)).map(str::to_owned).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const SEEN: u32 = 0x5d3;

    /// Keys of a keyboard with a US and an Arabic layout, as GNOME sets it
    /// up: a third layout repeats the US one.
    fn two_layouts(active: Option<usize>) -> Layouts {
        let (a, s, one) = (u32::from(b'a'), u32::from(b's'), u32::from(b'1'));
        let keys = [
            (38, 2, vec![a, u32::from(b'A'), 0x5d4, 0x5d4, a, u32::from(b'A')]),
            (39, 2, vec![s, u32::from(b'S'), SEEN, SEEN, s, u32::from(b'S')]),
            (10, 3, vec![one, u32::from(b'!'), 0, one, u32::from(b'!'), 0xb9, one, u32::from(b'!'), 0]),
            (65, 1, vec![0x20]),
        ];
        Layouts::from_keys(&keys, active, Some("ara".into()))
    }

    #[test]
    fn a_character_is_found_under_either_name() {
        assert_eq!(canonical(0x0100_0633), SEEN, "Unicode seen is the old Arabic_seen");
        assert_eq!(canonical(SEEN), SEEN);
        assert_eq!(canonical(u32::from(b'a')), u32::from(b'a'));
        let found = two_layouts(Some(1)).find(0x0100_0633);
        assert_eq!(
            found,
            Found::Here(Key { keysym: SEEN, position: Some((31, false)) }),
            "sent under the keyboard's name"
        );
    }

    #[test]
    fn only_the_active_layout_counts() {
        let arabic = two_layouts(Some(1));
        let (s, capital) = (u32::from(b's'), u32::from(b'S'));
        assert_eq!(arabic.find(s), Found::Elsewhere(Key { keysym: s, position: Some((31, false)) }));
        assert_eq!(arabic.find(capital), Found::Elsewhere(Key { keysym: capital, position: Some((31, true)) }));
        assert!(matches!(arabic.find(u32::from(b'1')), Found::Here(_)), "both layouts have the digit");
        assert_eq!(
            arabic.find(0xb9),
            Found::Here(Key { keysym: 0xb9, position: None }),
            "a third level has no plain position"
        );
        assert_eq!(arabic.find(0x0100_0416), Found::Nowhere, "no Cyrillic on this keyboard");
        assert!(matches!(arabic.find(0x20), Found::Here(_)), "the space bar has one layout, which serves all");
        let english = two_layouts(Some(0));
        assert!(matches!(english.find(s), Found::Here(_)));
        assert!(matches!(english.find(SEEN), Found::Elsewhere(_)));
        assert!(matches!(english.find(0xb9), Found::Elsewhere(_)));
    }

    #[test]
    fn an_unknown_active_layout_lets_everything_on_the_keyboard_through() {
        let unknown = two_layouts(None);
        assert!(matches!(unknown.find(u32::from(b's')), Found::Here(_)));
        assert!(matches!(unknown.find(SEEN), Found::Here(_)));
        assert_eq!(unknown.find(0x0100_0416), Found::Nowhere);
        assert_eq!(unknown.active_name(), None);
    }

    #[test]
    fn a_capital_is_found_on_a_key_that_lists_only_the_small_letter() {
        let layouts = Layouts::from_keys(&[(24, 1, vec![u32::from(b'q')])], Some(0), None);
        assert!(matches!(layouts.find(u32::from(b'Q')), Found::Here(_)));
        assert_eq!(layouts.find(u32::from(b'Z')), Found::Nowhere);
    }

    #[test]
    fn gnome_settings_are_read() {
        let sources = sources_in("[('xkb', 'us'), ('xkb', 'ara+mac')]\n");
        assert_eq!(sources, ["us", "ara+mac"]);
        assert_eq!(sources_in("@a(ss) []\n"), Vec::<String>::new());
        assert_eq!(active_of(sources.clone(), &["ara+mac".into(), "us".into()]).1, Some(1));
        assert_eq!(active_of(sources.clone(), &[]).1, None, "two layouts and no record of use");
        assert_eq!(active_of(vec!["fr".into()], &[]).1, Some(0));
        assert_eq!(active_of(sources, &["de".into()]).1, None);
    }
}
