//! Controller bindings (keyboard and gamepads, per port) and the touch-screen overlay.

use std::collections::HashMap;

use cargosat_core::{button, MAX_PLAYERS};
use winit::keyboard::KeyCode;

use crate::font;

pub struct ButtonDef {
    pub id: &'static str,
    pub label: &'static str,
    pub bit: u16,
}

pub const NUM_BUTTONS: usize = 13;

pub const BUTTONS: [ButtonDef; NUM_BUTTONS] = [
    ButtonDef { id: "up", label: "Up", bit: button::UP },
    ButtonDef { id: "down", label: "Down", bit: button::DOWN },
    ButtonDef { id: "left", label: "Left", bit: button::LEFT },
    ButtonDef { id: "right", label: "Right", bit: button::RIGHT },
    ButtonDef { id: "start", label: "Start", bit: button::START },
    ButtonDef { id: "a", label: "A", bit: button::A },
    ButtonDef { id: "b", label: "B", bit: button::B },
    ButtonDef { id: "c", label: "C", bit: button::C },
    ButtonDef { id: "x", label: "X", bit: button::X },
    ButtonDef { id: "y", label: "Y", bit: button::Y },
    ButtonDef { id: "z", label: "Z", bit: button::Z },
    ButtonDef { id: "l", label: "L (left trigger)", bit: button::L },
    ButtonDef { id: "r", label: "R (right trigger)", bit: button::R },
];

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Device {
    Keyboard,
    Gamepad,
}

const DEFAULT_KEYS_P1: [&str; NUM_BUTTONS] = [
    "ArrowUp", "ArrowDown", "ArrowLeft", "ArrowRight", "Enter,Space", "KeyZ", "KeyX", "KeyC", "KeyA", "KeyS", "KeyD", "KeyQ", "KeyE",
];

const DEFAULT_PAD: [&str; NUM_BUTTONS] = [
    "DPadUp,LeftStickY+",
    "DPadDown,LeftStickY-",
    "DPadLeft,LeftStickX-",
    "DPadRight,LeftStickX+",
    "Start",
    "South",
    "East",
    "RightTrigger",
    "West",
    "North",
    "LeftTrigger",
    "LeftTrigger2",
    "RightTrigger2",
];

fn split(s: &str) -> Vec<String> {
    s.split(',').map(str::trim).filter(|t| !t.is_empty()).map(String::from).collect()
}

fn contains(list: &[String], name: &str) -> bool {
    list.iter().any(|k| k.eq_ignore_ascii_case(name))
}

/// Split `p<N>_<rest>` into the 0-based player and `rest`.
pub fn player_key(k: &str) -> Option<(usize, &str)> {
    let digits = k.strip_prefix('p')?;
    let end = digits.find('_')?;
    let n: usize = digits[..end].parse().ok()?;
    (1..=MAX_PLAYERS).contains(&n).then(|| (n - 1, &digits[end + 1..]))
}

type ButtonTable = Vec<[Vec<String>; NUM_BUTTONS]>;

#[derive(Clone)]
pub struct Bindings {
    keys: ButtonTable,
    pads: ButtonTable,
}

impl Bindings {
    pub fn defaults() -> Bindings {
        let mut b = Bindings { keys: vec![Default::default(); MAX_PLAYERS], pads: vec![Default::default(); MAX_PLAYERS] };
        for p in 0..MAX_PLAYERS {
            b.reset_player(p);
        }
        b
    }

    /// Default bindings: the keyboard drives player 1, every player gets the
    /// standard gamepad layout.
    pub fn reset_player(&mut self, player: usize) {
        for i in 0..NUM_BUTTONS {
            self.keys[player][i] = if player == 0 { split(DEFAULT_KEYS_P1[i]) } else { Vec::new() };
            self.pads[player][i] = split(DEFAULT_PAD[i]);
        }
    }

    fn table(&self, dev: Device) -> &ButtonTable {
        match dev {
            Device::Keyboard => &self.keys,
            Device::Gamepad => &self.pads,
        }
    }

    pub fn get(&self, player: usize, dev: Device, btn: usize) -> &[String] {
        &self.table(dev)[player][btn]
    }

    /// Bind `names` to a button; the same inputs are removed from the other
    /// buttons of that player so one key never drives two buttons by accident.
    pub fn set(&mut self, player: usize, dev: Device, btn: usize, names: Vec<String>) {
        let t = match dev {
            Device::Keyboard => &mut self.keys,
            Device::Gamepad => &mut self.pads,
        };
        for (i, list) in t[player].iter_mut().enumerate() {
            if i != btn {
                list.retain(|k| !contains(&names, k));
            }
        }
        t[player][btn] = names;
    }

    /// Parse `p1_key_a = KeyZ`, `p3_pad_up = DPadUp,LeftStickY+` (and legacy `key_a`).
    pub fn from_entries(entries: &[(String, String)]) -> Bindings {
        let mut b = Bindings::defaults();
        for (k, v) in entries {
            let k = k.to_ascii_lowercase();
            let (player, dev, id) = if let Some(id) = k.strip_prefix("key_") {
                (0, Device::Keyboard, id)
            } else if let Some((player, rest)) = player_key(&k) {
                match (rest.strip_prefix("key_"), rest.strip_prefix("pad_")) {
                    (Some(id), _) => (player, Device::Keyboard, id),
                    (_, Some(id)) => (player, Device::Gamepad, id),
                    _ => continue,
                }
            } else {
                continue;
            };
            if let Some(i) = BUTTONS.iter().position(|d| d.id == id) {
                let t = match dev {
                    Device::Keyboard => &mut b.keys,
                    Device::Gamepad => &mut b.pads,
                };
                t[player][i] = split(v);
            }
        }
        b
    }

    pub fn same_player(&self, other: &Bindings, player: usize) -> bool {
        self.keys[player] == other.keys[player] && self.pads[player] == other.pads[player]
    }

    /// Entries for the first `players` players.
    pub fn entries(&self, players: usize) -> Vec<(String, String)> {
        let mut v = Vec::new();
        for player in 0..players.min(MAX_PLAYERS) {
            for (dev, tag) in [(Device::Keyboard, "key"), (Device::Gamepad, "pad")] {
                for (i, d) in BUTTONS.iter().enumerate() {
                    v.push((format!("p{}_{}_{}", player + 1, tag, d.id), self.get(player, dev, i).join(",")));
                }
            }
        }
        v
    }

    /// Saturn pad bits for `player` given held keys and the active inputs of
    /// the gamepad assigned to that player.
    pub fn player_state(&self, player: usize, held: &[String], pad: Option<&[String]>) -> u16 {
        let mut s = 0;
        for (i, d) in BUTTONS.iter().enumerate() {
            let k = self.keys[player][i].iter().any(|k| contains(held, k));
            let p = pad.map(|a| self.pads[player][i].iter().any(|n| contains(a, n))).unwrap_or(false);
            if k || p {
                s |= d.bit;
            }
        }
        s
    }
}

/// Which physical gamepad drives a player.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PadChoice {
    /// The next connected gamepad not claimed by another player.
    Auto,
    /// Keyboard only.
    None,
    /// A specific gamepad, by `PadSnapshot::id`.
    Named(String),
}

impl PadChoice {
    pub fn parse(v: &str) -> PadChoice {
        match v.trim() {
            "" | "auto" => PadChoice::Auto,
            "none" => PadChoice::None,
            s => PadChoice::Named(s.to_string()),
        }
    }

    pub fn to_config(&self) -> String {
        match self {
            PadChoice::Auto => "auto".into(),
            PadChoice::None => "none".into(),
            PadChoice::Named(s) => s.clone(),
        }
    }
}

/// Gamepad index (into `snaps`) driving each of the first `players` players.
/// Players with a named gamepad get it when connected; the others, in player
/// order, take the remaining gamepads in connection order.
pub fn assign_pads(choices: &[PadChoice], players: usize, snaps: &[PadSnapshot]) -> Vec<Option<usize>> {
    let mut taken = vec![false; snaps.len()];
    let mut out = vec![None; players];
    for (p, c) in choices.iter().enumerate().take(players) {
        if let PadChoice::Named(id) = c {
            if let Some(i) = snaps.iter().position(|s| &s.id == id) {
                if !taken[i] {
                    taken[i] = true;
                    out[p] = Some(i);
                }
            }
        }
    }
    for (p, c) in choices.iter().enumerate().take(players) {
        if *c == PadChoice::Auto {
            if let Some(i) = taken.iter().position(|t| !t) {
                taken[i] = true;
                out[p] = Some(i);
            }
        }
    }
    out
}

pub fn key_name(code: KeyCode) -> String {
    format!("{code:?}")
}

/// Human-readable name of a binding.
pub fn pretty(dev: Device, name: &str) -> String {
    match dev {
        Device::Keyboard => {
            let fixed = match name {
                "ArrowUp" => "Up arrow",
                "ArrowDown" => "Down arrow",
                "ArrowLeft" => "Left arrow",
                "ArrowRight" => "Right arrow",
                "Enter" => "Enter",
                "NumpadEnter" => "Numpad Enter",
                "Space" => "Space",
                "ShiftLeft" => "Left Shift",
                "ShiftRight" => "Right Shift",
                "ControlLeft" => "Left Ctrl",
                "ControlRight" => "Right Ctrl",
                "AltLeft" => "Alt",
                "AltRight" => "Alt Gr",
                "Backspace" => "Backspace",
                "Tab" => "Tab",
                _ => "",
            };
            if !fixed.is_empty() {
                return fixed.to_string();
            }
            if let Some(r) = name.strip_prefix("Key") {
                return r.to_string();
            }
            if let Some(r) = name.strip_prefix("Digit") {
                return r.to_string();
            }
            if let Some(r) = name.strip_prefix("Numpad") {
                return format!("Numpad {r}");
            }
            name.to_string()
        }
        Device::Gamepad => match name {
            "South" => "A / Cross".into(),
            "East" => "B / Circle".into(),
            "West" => "X / Square".into(),
            "North" => "Y / Triangle".into(),
            "LeftTrigger" => "LB / L1".into(),
            "RightTrigger" => "RB / R1".into(),
            "LeftTrigger2" => "LT / L2".into(),
            "RightTrigger2" => "RT / R2".into(),
            "Start" => "Start".into(),
            "Select" => "Select / Back".into(),
            "Mode" => "Guide".into(),
            "LeftThumb" => "L stick click".into(),
            "RightThumb" => "R stick click".into(),
            "DPadUp" => "D-pad up".into(),
            "DPadDown" => "D-pad down".into(),
            "DPadLeft" => "D-pad left".into(),
            "DPadRight" => "D-pad right".into(),
            "LeftStickY+" => "L stick up".into(),
            "LeftStickY-" => "L stick down".into(),
            "LeftStickX-" => "L stick left".into(),
            "LeftStickX+" => "L stick right".into(),
            "RightStickY+" => "R stick up".into(),
            "RightStickY-" => "R stick down".into(),
            "RightStickX-" => "R stick left".into(),
            "RightStickX+" => "R stick right".into(),
            _ => name.to_string(),
        },
    }
}

/// Names of the keyboard keys currently held.
#[derive(Default)]
pub struct Keyboard {
    pub held: Vec<String>,
}

impl Keyboard {
    pub fn key(&mut self, code: KeyCode, pressed: bool) {
        let n = key_name(code);
        let present = self.held.iter().position(|k| *k == n);
        match (pressed, present) {
            (true, None) => self.held.push(n),
            (false, Some(i)) => {
                self.held.swap_remove(i);
            }
            _ => {}
        }
    }
}

/// State of one connected gamepad: its name and the inputs currently active.
#[derive(Clone, Default)]
pub struct PadSnapshot {
    pub name: String,
    /// Name made unique among connected gamepads ("Name #2" for a second
    /// identical model), used to remember player assignments.
    pub id: String,
    pub active: Vec<String>,
}

/// Fill `PadSnapshot::id` from the names, in connection order.
fn number_duplicates(snaps: &mut [PadSnapshot]) {
    for i in 0..snaps.len() {
        let n = snaps[..i].iter().filter(|s| s.name == snaps[i].name).count();
        snaps[i].id = if n == 0 { snaps[i].name.clone() } else { format!("{} #{}", snaps[i].name, n + 1) };
    }
}

/// Menu navigation bits derived from any gamepad, independent of bindings.
pub mod nav {
    pub const UP: u8 = 1;
    pub const DOWN: u8 = 2;
    pub const LEFT: u8 = 4;
    pub const RIGHT: u8 = 8;
    pub const ACCEPT: u8 = 16;
    pub const BACK: u8 = 32;
    pub const MENU: u8 = 64;
}

pub fn pad_nav(snaps: &[PadSnapshot]) -> u8 {
    let mut n = 0;
    for s in snaps {
        let has = |x: &str| s.active.iter().any(|a| a == x);
        if has("DPadUp") || has("LeftStickY+") {
            n |= nav::UP;
        }
        if has("DPadDown") || has("LeftStickY-") {
            n |= nav::DOWN;
        }
        if has("DPadLeft") || has("LeftStickX-") {
            n |= nav::LEFT;
        }
        if has("DPadRight") || has("LeftStickX+") {
            n |= nav::RIGHT;
        }
        if has("South") || has("Start") {
            n |= nav::ACCEPT;
        }
        if has("East") {
            n |= nav::BACK;
        }
        if has("Select") || has("Mode") {
            n |= nav::MENU;
        }
    }
    n
}

pub struct Gamepads {
    #[cfg(not(target_os = "android"))]
    gilrs: Option<gilrs::Gilrs>,
}

impl Gamepads {
    pub fn new() -> Gamepads {
        Gamepads {
            #[cfg(not(target_os = "android"))]
            gilrs: gilrs::Gilrs::new().ok(),
        }
    }

    /// Snapshots of connected gamepads, in connection order.
    #[cfg(not(target_os = "android"))]
    pub fn poll(&mut self) -> Vec<PadSnapshot> {
        use gilrs::{Axis, Button};
        const PAD_BUTTONS: [(Button, &str); 19] = [
            (Button::South, "South"),
            (Button::East, "East"),
            (Button::North, "North"),
            (Button::West, "West"),
            (Button::C, "C"),
            (Button::Z, "Z"),
            (Button::LeftTrigger, "LeftTrigger"),
            (Button::LeftTrigger2, "LeftTrigger2"),
            (Button::RightTrigger, "RightTrigger"),
            (Button::RightTrigger2, "RightTrigger2"),
            (Button::Select, "Select"),
            (Button::Start, "Start"),
            (Button::Mode, "Mode"),
            (Button::LeftThumb, "LeftThumb"),
            (Button::RightThumb, "RightThumb"),
            (Button::DPadUp, "DPadUp"),
            (Button::DPadDown, "DPadDown"),
            (Button::DPadLeft, "DPadLeft"),
            (Button::DPadRight, "DPadRight"),
        ];
        const PAD_AXES: [(Axis, &str); 6] = [
            (Axis::LeftStickX, "LeftStickX"),
            (Axis::LeftStickY, "LeftStickY"),
            (Axis::RightStickX, "RightStickX"),
            (Axis::RightStickY, "RightStickY"),
            (Axis::LeftZ, "LeftZ"),
            (Axis::RightZ, "RightZ"),
        ];
        let Some(g) = self.gilrs.as_mut() else { return Vec::new() };
        while g.next_event().is_some() {}
        let mut out = Vec::new();
        for (_, pad) in g.gamepads() {
            let mut s = PadSnapshot { name: pad.name().to_string(), id: String::new(), active: Vec::new() };
            for (b, n) in PAD_BUTTONS {
                if pad.is_pressed(b) {
                    s.active.push(n.to_string());
                }
            }
            for (a, n) in PAD_AXES {
                let v = pad.value(a);
                if v > 0.5 {
                    s.active.push(format!("{n}+"));
                } else if v < -0.5 {
                    s.active.push(format!("{n}-"));
                }
            }
            out.push(s);
        }
        number_duplicates(&mut out);
        out
    }

    #[cfg(target_os = "android")]
    pub fn poll(&mut self) -> Vec<PadSnapshot> {
        Vec::new()
    }
}

// ----------------------------------------------------------------------
// Touch overlay
// ----------------------------------------------------------------------

#[derive(Clone, Copy)]
struct Circle {
    x: f32,
    y: f32,
    r: f32,
    bit: u16,
    label: &'static str,
}

/// Special value for the overlay "menu" button.
pub const TOUCH_MENU: u16 = 0x8000;

pub struct TouchPad {
    touches: HashMap<u64, (f32, f32)>,
    pub enabled: bool,
}

impl TouchPad {
    pub fn new(enabled: bool) -> TouchPad {
        TouchPad { touches: HashMap::new(), enabled }
    }

    pub fn update(&mut self, id: u64, pos: Option<(f32, f32)>) {
        match pos {
            Some(p) => {
                self.touches.insert(id, p);
            }
            None => {
                self.touches.remove(&id);
            }
        }
    }

    pub fn clear(&mut self) {
        self.touches.clear();
    }

    fn layout(w: f32, h: f32) -> (f32, (f32, f32, f32), Vec<Circle>) {
        let u = w.min(h) / 8.0;
        let dpad = (1.8 * u, h - 1.9 * u, 1.5 * u);
        let r = 0.6 * u;
        let c = |x: f32, y: f32, r: f32, bit: u16, label: &'static str| Circle { x, y, r, bit, label };
        let v = vec![
            c(w - 3.9 * u, h - 0.9 * u, r, button::A, "A"),
            c(w - 2.5 * u, h - 1.3 * u, r, button::B, "B"),
            c(w - 1.1 * u, h - 1.7 * u, r, button::C, "C"),
            c(w - 3.9 * u, h - 2.4 * u, r, button::X, "X"),
            c(w - 2.5 * u, h - 2.8 * u, r, button::Y, "Y"),
            c(w - 1.1 * u, h - 3.2 * u, r, button::Z, "Z"),
            c(w / 2.0, h - 0.7 * u, 0.5 * u, button::START, "START"),
            c(0.9 * u, 0.8 * u, r, button::L, "L"),
            c(w - 0.9 * u, 0.8 * u, r, button::R, "R"),
            c(w / 2.0, 0.6 * u, 0.45 * u, TOUCH_MENU, "MENU"),
        ];
        (u, dpad, v)
    }

    /// Height at the top of the screen covered by the overlay's L/R buttons.
    pub fn top_reserved(&self, w: usize, h: usize) -> f32 {
        if !self.enabled {
            return 0.0;
        }
        let (u, _, _) = Self::layout(w as f32, h as f32);
        1.45 * u
    }

    /// Current pad bits (may include `TOUCH_MENU`).
    pub fn state(&self, w: usize, h: usize) -> u16 {
        if !self.enabled {
            return 0;
        }
        let (u, (dx, dy, dr), circles) = Self::layout(w as f32, h as f32);
        let mut s = 0;
        for &(x, y) in self.touches.values() {
            let (ox, oy) = (x - dx, y - dy);
            let d = (ox * ox + oy * oy).sqrt();
            if d < dr * 1.2 && d > 0.25 * u {
                let ang = oy.atan2(ox).to_degrees();
                // 8-way: each direction covers a 135-degree sector so diagonals press two.
                if (-157.5..=-22.5).contains(&ang) {
                    s |= button::UP;
                }
                if (22.5..=157.5).contains(&ang) {
                    s |= button::DOWN;
                }
                if !(-112.5..=112.5).contains(&ang) {
                    s |= button::LEFT;
                }
                if (-67.5..=67.5).contains(&ang) {
                    s |= button::RIGHT;
                }
                continue;
            }
            for c in &circles {
                let (ex, ey) = (x - c.x, y - c.y);
                if ex * ex + ey * ey < (c.r * 1.25) * (c.r * 1.25) {
                    s |= c.bit;
                }
            }
        }
        s
    }

    pub fn draw(&self, buf: &mut [u32], w: usize, h: usize, pressed: u16) {
        if !self.enabled {
            return;
        }
        let (u, (dx, dy, dr), circles) = Self::layout(w as f32, h as f32);
        ring(buf, w, h, dx, dy, dr, (0.06 * u).max(2.0), false);
        for (bit, ax, ay) in [(button::UP, 0.0, -1.0), (button::DOWN, 0.0, 1.0), (button::LEFT, -1.0, 0.0), (button::RIGHT, 1.0, 0.0)] {
            ring(buf, w, h, dx + ax * dr * 0.6, dy + ay * dr * 0.6, dr * 0.28, dr * 0.28, pressed & bit != 0);
        }
        let scale = ((u / 28.0) as usize).max(1);
        for c in &circles {
            ring(buf, w, h, c.x, c.y, c.r, (0.06 * u).max(2.0), pressed & c.bit != 0);
            let tw = font::text_width(c.label, scale) as f32;
            let tx = (c.x - tw / 2.0).max(0.0) as usize;
            let ty = (c.y - 3.5 * scale as f32).max(0.0) as usize;
            font::draw_text(buf, w, h, tx, ty, scale, 0xE0E0E0, c.label);
        }
    }
}

/// Draw a translucent ring (or filled disc when `filled`).
#[allow(clippy::too_many_arguments)]
fn ring(buf: &mut [u32], w: usize, h: usize, cx: f32, cy: f32, r: f32, thick: f32, filled: bool) {
    let x0 = (cx - r).max(0.0) as usize;
    let x1 = ((cx + r) as usize + 1).min(w);
    let y0 = (cy - r).max(0.0) as usize;
    let y1 = ((cy + r) as usize + 1).min(h);
    let inner = if filled { 0.0 } else { (r - thick).max(0.0) };
    for y in y0..y1 {
        for x in x0..x1 {
            let (ex, ey) = (x as f32 - cx, y as f32 - cy);
            let d2 = ex * ex + ey * ey;
            if d2 <= r * r && d2 >= inner * inner {
                let p = &mut buf[y * w + x];
                *p = ((*p >> 1) & 0x7F7F7F) + 0x505050;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pads(names: &[&str]) -> Vec<PadSnapshot> {
        let mut v: Vec<PadSnapshot> = names.iter().map(|n| PadSnapshot { name: n.to_string(), ..Default::default() }).collect();
        number_duplicates(&mut v);
        v
    }

    #[test]
    fn duplicate_models_get_numbered() {
        let v = pads(&["Xbox", "DualSense", "Xbox"]);
        let ids: Vec<&str> = v.iter().map(|s| s.id.as_str()).collect();
        assert_eq!(ids, ["Xbox", "DualSense", "Xbox #2"]);
    }

    #[test]
    fn named_pads_first_then_automatic_in_order() {
        let snaps = pads(&["Xbox", "DualSense", "Xbox"]);
        let choices = [PadChoice::Auto, PadChoice::Named("Xbox".into()), PadChoice::None, PadChoice::Auto];
        assert_eq!(assign_pads(&choices, 4, &snaps), [Some(1), Some(0), None, Some(2)]);
        // Only the first 2 players are active.
        assert_eq!(assign_pads(&choices, 2, &snaps), [Some(1), Some(0)]);
    }

    #[test]
    fn player_keys() {
        assert_eq!(player_key("p1_key_a"), Some((0, "key_a")));
        assert_eq!(player_key("p12_gamepad"), Some((11, "gamepad")));
        assert_eq!(player_key("p13_gamepad"), None);
        assert_eq!(player_key("players"), None);
    }
}
