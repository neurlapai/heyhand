//! The computer tools, as the model calls them, on top of a host connection.
//!
//! The model works in screenshot pixels. Screenshots are scaled down to the
//! requested size, and every point is converted between
//! that size and the remote display here.

use anyhow::{anyhow, bail, Context, Result};
use heyhand_core::client::Connection;
use heyhand_core::pairing::Pairing;
use heyhand_core::{fit, Button, ImageFormat, Request};
use serde_json::Value;
use std::time::Duration;

/// The longest pause or key hold one call may ask for.
const MAX_SECONDS: f64 = 60.0;

/// Every tool, in the order they are listed to a client.
pub const MEMBERS: [&str; 18] = [
    "get_system_info",
    "screenshot",
    "zoom",
    "left_click",
    "right_click",
    "middle_click",
    "double_click",
    "triple_click",
    "left_click_drag",
    "mouse_move",
    "left_mouse_down",
    "left_mouse_up",
    "cursor_position",
    "scroll",
    "type",
    "key",
    "hold_key",
    "wait",
];

pub enum Output {
    Text(String),
    Png(Vec<u8>),
}

pub struct Computer {
    conn: Connection,
    display: (u32, u32),
    /// Coordinates use the size of the most recent full screenshot.
    shot: (u32, u32),
    max_edge: u32,
}

impl Computer {
    /// Connects to the host. Screenshots are at most `max_edge` pixels on their long side.
    pub fn connect(pairing: &Pairing, max_edge: u32) -> Result<Self> {
        Self::connect_as(pairing, max_edge, None)
    }

    /// Connects on behalf of `controller`, which the agent shows at the remote computer.
    pub fn connect_as(pairing: &Pairing, max_edge: u32, controller: Option<&str>) -> Result<Self> {
        Self::connect_with(pairing, max_edge, controller, heyhand_core::Level::Full)
    }

    pub fn connect_with(
        pairing: &Pairing,
        max_edge: u32,
        controller: Option<&str>,
        level: heyhand_core::Level,
    ) -> Result<Self> {
        let conn = Connection::connect_with(pairing, controller, level)?;
        let display = (conn.info().width, conn.info().height);
        let shot = fit(display.0, display.1, max_edge, max_edge);
        Ok(Self { conn, display, shot, max_edge })
    }

    pub fn display_size(&self) -> (u32, u32) {
        self.display
    }

    pub fn screenshot_size(&self) -> (u32, u32) {
        self.shot
    }

    pub fn backend(&self) -> &str {
        &self.conn.info().backend
    }

    /// Runs one tool call. An error is the model's to read and correct.
    pub fn execute(&mut self, member: &str, input: &Value) -> Result<Output> {
        let done = |text: &str| Ok(Output::Text(text.to_owned()));
        match member {
            "get_system_info" => Ok(Output::Text(self.conn.system_info()?.to_string())),
            "screenshot" => {
                let edge = screenshot_edge(input, self.max_edge)?;
                let shot = self.conn.screenshot(None, Some((edge, edge)), true, ImageFormat::Png, true)?;
                self.shot = (shot.width, shot.height);
                Ok(Output::Png(shot.data))
            }
            "zoom" => {
                let r = ints::<4>(input, "region")?.ok_or_else(|| anyhow!("zoom needs a region"))?;
                if r[0] >= r[2] || r[1] >= r[3] {
                    bail!("region is [x0, y0, x1, y1] with x0 < x1 and y0 < y1");
                }
                let [x0, y0] = self.to_display([r[0], r[1]])?;
                // The bottom-right corner is exclusive, so it may sit on the edge.
                let [x1, y1] = self.to_display([r[2] - 1, r[3] - 1])?;
                let region = [x0, y0, (x1 + 1).max(x0 + 1), (y1 + 1).max(y0 + 1)];
                let shot = self.conn.screenshot(Some(region), Some(self.shot), true, ImageFormat::Png, true)?;
                Ok(Output::Png(shot.data))
            }
            "left_click" | "right_click" | "middle_click" | "double_click" | "triple_click" => {
                let (button, count) = match member {
                    "right_click" => (Button::Right, 1),
                    "middle_click" => (Button::Middle, 1),
                    "double_click" => (Button::Left, 2),
                    "triple_click" => (Button::Left, 3),
                    _ => (Button::Left, 1),
                };
                let at = self.optional_point(input, "coordinate")?;
                self.conn.act(&Request::Click { at, button, count, modifiers: text(input, "text") })?;
                done("Clicked.")
            }
            "left_click_drag" => {
                let from = self.point(input, "start_coordinate")?;
                let to = self.point(input, "coordinate")?;
                let modifiers = text(input, "text");
                self.conn.act(&Request::Drag { from, to, button: Button::Left, modifiers })?;
                done("Dragged.")
            }
            "mouse_move" => {
                let [x, y] = self.point(input, "coordinate")?;
                self.conn.act(&Request::MouseMove { x, y })?;
                done("Moved.")
            }
            "left_mouse_down" => {
                self.conn.act(&Request::MouseDown { button: Button::Left })?;
                done("Button down.")
            }
            "left_mouse_up" => {
                self.conn.act(&Request::MouseUp { button: Button::Left })?;
                done("Button up.")
            }
            "cursor_position" => {
                let (x, y) = self.conn.cursor_position()?;
                let (x, y) = self.to_screenshot(x, y);
                Ok(Output::Text(format!("X={x},Y={y}")))
            }
            "scroll" => {
                let amount = input.get("scroll_amount").and_then(Value::as_i64).unwrap_or(3);
                let amount = i32::try_from(amount).context("bad scroll_amount")?;
                if amount < 1 {
                    bail!("scroll_amount is at least 1");
                }
                let (dx, dy) = match input.get("scroll_direction").and_then(Value::as_str) {
                    Some("up") => (0, -amount),
                    Some("down") => (0, amount),
                    Some("left") => (-amount, 0),
                    Some("right") => (amount, 0),
                    other => bail!("scroll_direction is up, down, left or right, not {other:?}"),
                };
                let at = self.optional_point(input, "coordinate")?;
                self.conn.act(&Request::Scroll { at, dx, dy, modifiers: text(input, "text") })?;
                done("Scrolled.")
            }
            "type" => {
                let text = text(input, "text").ok_or_else(|| anyhow!("type needs text"))?;
                self.conn.act(&Request::Type { text })?;
                done("Typed.")
            }
            "key" => {
                let combo = text(input, "text").ok_or_else(|| anyhow!("key needs text"))?;
                let repeat = input.get("repeat").and_then(Value::as_u64).unwrap_or(1);
                let repeat = u32::try_from(repeat).context("bad repeat")?;
                self.conn.act(&Request::Key { combo, repeat })?;
                done("Pressed.")
            }
            "hold_key" => {
                let combo = text(input, "text").ok_or_else(|| anyhow!("hold_key needs text"))?;
                let duration_ms = seconds(input)?.as_millis() as u64;
                self.conn.act(&Request::HoldKey { combo, duration_ms })?;
                done("Held.")
            }
            "wait" => {
                std::thread::sleep(seconds(input)?);
                done("Waited.")
            }
            other => bail!("unknown tool {other:?}"),
        }
    }

    /// A point the model chose, in display pixels. A point outside the
    /// screenshot is refused: moving it into range would act somewhere the
    /// model did not choose.
    fn to_display(&self, [x, y]: [i32; 2]) -> Result<[i32; 2]> {
        let (sw, sh) = (self.shot.0 as i32, self.shot.1 as i32);
        if x < 0 || y < 0 || x >= sw || y >= sh {
            bail!("[{x}, {y}] is outside the {sw}x{sh} screenshot");
        }
        let scale = |v: i32, shot: i32, display: u32| {
            // The centre of the screenshot pixel, so a click lands inside what the model saw.
            ((i64::from(v) * 2 + 1) * i64::from(display) / (i64::from(shot) * 2)) as i32
        };
        Ok([scale(x, sw, self.display.0), scale(y, sh, self.display.1)])
    }

    fn to_screenshot(&self, x: i32, y: i32) -> (i32, i32) {
        let scale =
            |v: i32, shot: u32, display: u32| (i64::from(v) * i64::from(shot) / i64::from(display.max(1))) as i32;
        (scale(x, self.shot.0, self.display.0), scale(y, self.shot.1, self.display.1))
    }

    fn point(&self, input: &Value, field: &str) -> Result<[i32; 2]> {
        self.optional_point(input, field)?.ok_or_else(|| anyhow!("{field} is required"))
    }

    fn optional_point(&self, input: &Value, field: &str) -> Result<Option<[i32; 2]>> {
        ints::<2>(input, field)?.map(|p| self.to_display(p)).transpose()
    }
}

fn text(input: &Value, field: &str) -> Option<String> {
    input.get(field).and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_owned)
}

/// An array field of exactly `N` integers; `None` when the field is absent or null.
fn ints<const N: usize>(input: &Value, field: &str) -> Result<Option<[i32; N]>> {
    let Some(value) = input.get(field).filter(|v| !v.is_null()) else {
        return Ok(None);
    };
    let bad = || anyhow!("{field} must be an array of {N} integers");
    let items = value.as_array().filter(|a| a.len() == N).ok_or_else(bad)?;
    let mut out = [0i32; N];
    for (slot, item) in out.iter_mut().zip(items) {
        // Models sometimes send whole numbers as floats.
        let n = item.as_f64().filter(|n| n.is_finite()).ok_or_else(bad)?;
        *slot = n.round() as i32;
    }
    Ok(Some(out))
}

fn screenshot_edge(input: &Value, default: u32) -> Result<u32> {
    match input.get("max_edge") {
        None => Ok(default),
        Some(value) => match value.as_u64() {
            Some(size @ 640..=2048) => Ok(size as u32),
            _ => bail!("max_edge must be an integer between 640 and 2048"),
        },
    }
}

fn seconds(input: &Value) -> Result<Duration> {
    let secs =
        input.get("duration").and_then(Value::as_f64).ok_or_else(|| anyhow!("duration, in seconds, is required"))?;
    if !(0.0..=MAX_SECONDS).contains(&secs) {
        bail!("duration is 0 to {MAX_SECONDS} seconds");
    }
    Ok(Duration::from_secs_f64(secs))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn bounds_screenshot_size() {
        assert_eq!(screenshot_edge(&serde_json::json!({}), 1366).unwrap(), 1366);
        for size in [640, 960, 1920, 2048] {
            assert_eq!(screenshot_edge(&serde_json::json!({"max_edge":size}), 1366).unwrap(), size);
        }
        for size in [-1, 639, 2049] {
            assert!(screenshot_edge(&serde_json::json!({"max_edge":size}), 1366).is_err());
        }
    }

    #[test]
    fn reads_integer_arrays() {
        assert_eq!(ints::<2>(&json!({"c": [3, 4.0]}), "c").unwrap(), Some([3, 4]));
        assert_eq!(ints::<2>(&json!({}), "c").unwrap(), None);
        assert_eq!(ints::<2>(&json!({"c": null}), "c").unwrap(), None);
        assert!(ints::<2>(&json!({"c": [1]}), "c").is_err());
        assert!(ints::<2>(&json!({"c": ["1", 2]}), "c").is_err());
    }

    #[test]
    fn bounds_durations() {
        assert_eq!(seconds(&json!({"duration": 1.5})).unwrap(), Duration::from_millis(1500));
        assert!(seconds(&json!({"duration": 600})).is_err());
        assert!(seconds(&json!({"duration": -1})).is_err());
        assert!(seconds(&json!({})).is_err());
    }
}
