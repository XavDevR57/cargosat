//! Menu pages: main menu, game loading (file browser), controller
//! configuration and options.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use cargosat_core::{BackupSize, Deinterlace, Region, MAX_PLAYERS};
use winit::keyboard::KeyCode;

use crate::config::{self, CartPref, EntryKind, RegionPref};
use crate::input::{self, Device, PadChoice, BUTTONS, NUM_BUTTONS};
use crate::ui::{self, Layout, ListState, Page, Row};
use crate::App;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Screen {
    Main,
    Load,
    Controller,
    Options,
}

#[derive(Clone, PartialEq, Debug)]
pub enum Action {
    Resume,
    GoMain,
    GoLoad,
    GoController,
    GoOptions,
    Reset,
    Quit,
    SystemDialog,
    BiosOnly,
    SystemSettings,
    Open(PathBuf),
    Enter(Option<PathBuf>),
    Players,
    Player,
    Gamepad,
    Device,
    Bind(usize),
    BindAll,
    ResetBindings,
    Region,
    Cart,
    BackupCart,
    Frameskip,
    ShowFps,
    Deinterlace,
    Volume,
    Fullscreen,
    Touch,
    PickBios,
}

impl Action {
    fn adjustable(&self) -> bool {
        matches!(
            self,
            Action::Players
                | Action::Player
                | Action::Gamepad
                | Action::Device
                | Action::Region
                | Action::Cart
                | Action::BackupCart
                | Action::Frameskip
                | Action::ShowFps
                | Action::Deinterlace
                | Action::Volume
                | Action::Fullscreen
                | Action::Touch
        )
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Trigger {
    Accept,
    Left,
    Right,
}

pub struct Capture {
    pub player: usize,
    pub device: Device,
    pub btn: usize,
    pub chain: bool,
    ignore: Vec<String>,
    started: Instant,
}

const CAPTURE_TIMEOUT: Duration = Duration::from_secs(15);

pub struct MenuState {
    pub screen: Screen,
    pub list: ListState,
    /// Browser directory; None lists the roots (drives).
    pub dir: Option<PathBuf>,
    pub entries: Vec<(PathBuf, EntryKind)>,
    /// Player shown in the controller page (0-based).
    pub player: usize,
    pub device: Device,
    /// Player and device `device` was last set to automatically; a manual
    /// choice stands until this changes.
    auto_device: Option<(usize, Device)>,
    pub capture: Option<Capture>,
}

impl MenuState {
    pub fn new(screen: Screen) -> MenuState {
        MenuState {
            screen,
            list: ListState::default(),
            dir: None,
            entries: Vec::new(),
            player: 0,
            device: Device::Keyboard,
            auto_device: None,
            capture: None,
        }
    }
}

fn yes_no(b: bool) -> &'static str {
    if b {
        "< Yes >"
    } else {
        "< No >"
    }
}

fn ui_size(bytes: usize) -> String {
    if bytes >= 0x100000 {
        format!("{} MB", bytes / 0x100000)
    } else {
        format!("{} KB", bytes / 0x400)
    }
}

fn file_label(p: &Path) -> String {
    p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| p.display().to_string())
}

fn stem(p: &Path) -> String {
    p.file_stem().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
}

/// Where the pad of `player` is plugged with `players` pads (mirrors `Smpc::set_players`).
fn connection(player: usize, players: usize) -> String {
    match players {
        0..=2 => format!("console port {}", player + 1),
        3..=7 if player == 0 => "console port 1".into(),
        3..=7 => format!("multitap on port 2, connector {}", player),
        _ if player < 6 => format!("multitap on port 1, connector {}", player + 1),
        _ => format!("multitap on port 2, connector {}", player - 5),
    }
}

impl App {
    // ------------------------------------------------------------------
    // Opening / closing
    // ------------------------------------------------------------------

    pub(crate) fn open_menu(&mut self, screen: Screen) {
        if self.menu.is_none() {
            self.menu = Some(MenuState::new(screen));
            self.fast_forward = false;
            self.touch.clear();
            self.hud.hide();
            if let Some(a) = &self.audio {
                a.clear();
            }
            self.save_backup();
        }
        self.goto(screen);
        self.update_title();
    }

    fn goto(&mut self, screen: Screen) {
        let from = self.menu.as_ref().map(|m| m.screen);
        if screen == Screen::Load {
            let dir = self.default_browse_dir();
            self.set_dir(dir);
        }
        if let Some(m) = self.menu.as_mut() {
            m.screen = screen;
            m.list = ListState::default();
            m.capture = None;
        }
        if screen == Screen::Main {
            let back_to = match from {
                Some(Screen::Load) => Some(Action::GoLoad),
                Some(Screen::Controller) => Some(Action::GoController),
                Some(Screen::Options) => Some(Action::GoOptions),
                _ => None,
            };
            if let Some(a) = back_to {
                self.focus_action(&a);
            }
        }
        self.fix_focus();
    }

    pub(crate) fn close_menu(&mut self) {
        if self.sys.is_none() {
            return;
        }
        self.menu = None;
        self.next_frame = Instant::now();
        self.kb.held.clear();
        if let Some(a) = &self.audio {
            a.clear();
        }
        self.update_title();
    }

    fn default_browse_dir(&self) -> Option<PathBuf> {
        if let Some(m) = &self.menu {
            if m.dir.is_some() {
                return m.dir.clone();
            }
        }
        if let Some(l) = &self.cfg.last_dir {
            if l.is_dir() {
                return Some(l.clone());
            }
        }
        self.plat.data_dirs.iter().find(|d| d.is_dir()).cloned()
    }

    fn set_dir(&mut self, dir: Option<PathBuf>) {
        let entries = match &dir {
            Some(d) => config::browse(d),
            None => config::roots().into_iter().map(|r| (r, EntryKind::Dir)).collect(),
        };
        if let Some(m) = self.menu.as_mut() {
            m.dir = dir;
            m.entries = entries;
            m.list = ListState::default();
        }
    }

    fn focus_action(&mut self, a: &Action) {
        let page = self.build_page();
        if let Some(i) = page.rows.iter().position(|r| r.action.as_ref() == Some(a)) {
            if let Some(m) = self.menu.as_mut() {
                m.list.focus = i;
            }
        }
    }

    pub(crate) fn fix_focus(&mut self) {
        let page = self.build_page();
        let l = self.menu_layout(&page);
        if let Some(m) = self.menu.as_mut() {
            m.list.fix(&page.rows, l.visible);
        }
    }

    pub(crate) fn menu_layout(&self, page: &Page<Action>) -> Layout {
        let (w, h) = self.window_size();
        ui::layout(page, w, h)
    }

    // ------------------------------------------------------------------
    // Pages
    // ------------------------------------------------------------------

    pub(crate) fn build_page(&self) -> Page<Action> {
        let Some(m) = &self.menu else {
            return Page { title: String::new(), lines: Vec::new(), rows: Vec::new(), hint: String::new(), banner: None };
        };
        match m.screen {
            Screen::Main => self.page_main(),
            Screen::Load => self.page_load(m),
            Screen::Controller => self.page_controller(m),
            Screen::Options => self.page_options(),
        }
    }

    fn bios_label(&self) -> String {
        match &self.cfg.bios {
            Some(b) => file_label(b),
            None => "not found".into(),
        }
    }

    fn page_main(&self) -> Page<Action> {
        let mut lines = Vec::new();
        if self.sys.is_some() {
            lines.push(format!("Now playing: {}", self.game_name));
        }
        if self.cfg.bios.is_some() {
            lines.push(format!("BIOS: {}", self.bios_label()));
        } else {
            lines.push("BIOS not found: pick it in \"Start a game\" or drop it here.".into());
        }
        let mut rows = Vec::new();
        if self.sys.is_some() {
            rows.push(Row::button("Resume game", Action::Resume));
            rows.push(Row::button("Reset the console", Action::Reset));
        }
        rows.push(Row::button("Start a game", Action::GoLoad));
        rows.push(Row::button("System settings (saves)", Action::SystemSettings));
        rows.push(Row::button("Configure the controllers", Action::GoController));
        rows.push(Row::button("Options", Action::GoOptions));
        if self.plat.file_dialogs {
            rows.push(Row::button("Quit", Action::Quit));
        }
        let hint = if self.sys.is_some() {
            "Arrows: navigate   Enter: select   Esc: back to game"
        } else {
            "Arrows: navigate   Enter: select"
        };
        Page { title: "CargoSat".into(), lines, rows, hint: hint.into(), banner: None }
    }

    fn page_load(&self, m: &MenuState) -> Page<Action> {
        let mut rows = Vec::new();
        rows.push(Row::section("Shortcuts"));
        if self.plat.file_dialogs {
            rows.push(Row::button("Open with the system file browser…", Action::SystemDialog));
        }
        rows.push(Row::button("Start without a disc (BIOS menu)", Action::BiosOnly));
        if !self.cfg.recent.is_empty() {
            rows.push(Row::section("Recent games"));
            for r in &self.cfg.recent {
                let folder = r.parent().map(file_label).unwrap_or_default();
                rows.push(Row::value(stem(r), folder, Action::Open(r.clone())).color(ui::DIM));
            }
        }
        rows.push(Row::section("Browse"));
        if let Some(d) = &m.dir {
            rows.push(Row::button(".. (parent folder)", Action::Enter(d.parent().map(Path::to_path_buf))));
        }
        for (p, kind) in &m.entries {
            match kind {
                EntryKind::Dir => {
                    let name = if m.dir.is_none() { p.display().to_string() } else { file_label(p) };
                    rows.push(Row::value(format!("[{name}]"), "folder", Action::Enter(Some(p.clone()))).color(ui::DIM));
                }
                EntryKind::Disc => {
                    let ext = p.extension().map(|e| e.to_string_lossy().to_uppercase()).unwrap_or_default();
                    rows.push(Row::value(stem(p), ext, Action::Open(p.clone())));
                }
                EntryKind::Bios => {
                    rows.push(Row::value(file_label(p), "BIOS", Action::Open(p.clone())).color(ui::WARN));
                }
            }
        }
        if m.entries.is_empty() {
            rows.push(Row::info("(no games or folders here)"));
        }
        let where_ = match &m.dir {
            Some(d) => d.display().to_string(),
            None => "Locations".into(),
        };
        Page {
            title: "Start a game".into(),
            lines: vec![format!("Folder: {where_}"), "Formats: CUE/BIN, ISO, BIN. A 512 KB file is treated as a BIOS.".into()],
            rows,
            hint: "Enter: open   Backspace: parent folder   Esc: menu".into(),
            banner: None,
        }
    }

    /// Gamepad assigned to `player`, if connected.
    fn player_pad(&self, player: usize) -> Option<&input::PadSnapshot> {
        self.pad_owner.get(player).copied().flatten().and_then(|i| self.pad_snaps.get(i))
    }

    pub(crate) fn player_pressed(&self, player: usize) -> u16 {
        let pad = self.player_pad(player).map(|s| &s.active[..]);
        self.cfg.bindings.player_state(player, &self.kb.held, pad)
    }

    fn gamepad_label(&self, player: usize) -> (String, u32) {
        let pad = self.player_pad(player);
        match (&self.cfg.pad_choice[player], pad) {
            (PadChoice::Auto, Some(s)) => (format!("< Automatic: {} >", s.id), ui::VALUE),
            (PadChoice::Auto, None) => ("< Automatic (none available) >".into(), ui::DIM),
            (PadChoice::None, _) => ("< None (keyboard only) >".into(), ui::VALUE),
            (PadChoice::Named(id), Some(_)) => (format!("< {id} >"), ui::VALUE),
            (PadChoice::Named(id), None) => (format!("< {id} (not connected) >"), ui::WARN),
        }
    }

    fn page_controller(&self, m: &MenuState) -> Page<Action> {
        let players = self.cfg.players;
        let mut rows = Vec::new();
        rows.push(Row::value("Number of players", format!("< {players} >"), Action::Players));
        if players > 2 {
            rows.push(Row::info("More than 2 players: the console gets 6Player multitaps (the game must support them)."));
        }
        rows.push(Row::section("Player settings"));
        rows.push(Row::value("Player", format!("< Player {} >", m.player + 1), Action::Player));
        rows.push(Row::info(format!("Plugged into the {}.", connection(m.player, players))));
        let (pad, pad_color) = self.gamepad_label(m.player);
        rows.push(Row::value("Gamepad", pad, Action::Gamepad).color(pad_color));
        if !self.plat.file_dialogs {
            rows.push(Row::info("Physical gamepads: not supported on this platform."));
        } else if self.pad_snaps.is_empty() {
            rows.push(Row::info("No gamepad connected."));
        }
        let dev = match m.device {
            Device::Keyboard => "< Keyboard >",
            Device::Gamepad => "< Gamepad >",
        };
        rows.push(Row::value("Bindings shown", dev, Action::Device));
        rows.push(Row::info("Test: pressed buttons are shown in green."));
        rows.push(Row::section("Saturn pad buttons"));
        let pressed = self.player_pressed(m.player);
        for (i, d) in BUTTONS.iter().enumerate() {
            let names = self.cfg.bindings.get(m.player, m.device, i);
            let capturing = m.capture.as_ref().map(|c| c.btn == i).unwrap_or(false);
            let (value, color) = if capturing {
                ("…".to_string(), ui::WARN)
            } else if names.is_empty() {
                ("(none)".to_string(), ui::DIM)
            } else {
                let v = names.iter().map(|n| input::pretty(m.device, n)).collect::<Vec<_>>().join(" / ");
                (v, if pressed & d.bit != 0 { ui::GOOD } else { ui::VALUE })
            };
            rows.push(Row::value(d.label, value, Action::Bind(i)).color(color));
        }
        rows.push(Row::section("Actions"));
        rows.push(Row::button("Configure all buttons in a row", Action::BindAll));
        rows.push(Row::button("Restore this player's default settings", Action::ResetBindings));
        if !self.pad_snaps.is_empty() {
            rows.push(Row::section("Connected gamepads"));
            for (i, s) in self.pad_snaps.iter().enumerate() {
                let owner = self.pad_owner.iter().position(|o| *o == Some(i));
                let who = owner.map_or("not used".to_string(), |p| format!("Player {}", p + 1));
                rows.push(Row::info(format!("{}: {who}", s.id)));
            }
        }
        rows.push(Row::button("Back", Action::GoMain));
        let banner = m.capture.as_ref().map(|c| {
            let what = match c.device {
                Device::Keyboard => "a key",
                Device::Gamepad => "a gamepad button",
            };
            let progress = if c.chain { format!("   ({}/{})", c.btn + 1, NUM_BUTTONS) } else { String::new() };
            (
                format!("Press {what} for \"{}\"", BUTTONS[c.btn].label),
                format!("Esc: cancel   Del: clear{progress}"),
            )
        });
        Page {
            title: "Controller setup".into(),
            lines: vec!["Choose a player and a button, then press the key or gamepad button you want.".into()],
            rows,
            hint: "Enter: change   Del: clear   Left/Right: change value   Esc: menu".into(),
            banner,
        }
    }

    fn page_options(&self) -> Page<Action> {
        let region = match self.cfg.region {
            RegionPref::Auto => "< Automatic >",
            RegionPref::Fixed(Region::Japan) => "< Japan >",
            RegionPref::Fixed(Region::NorthAmerica) => "< North America >",
            RegionPref::Fixed(Region::Europe) => "< Europe (PAL) >",
        };
        let cart = match self.cfg.cart {
            CartPref::Auto => "< Automatic >",
            CartPref::Ram4MB => "< 4 MB RAM >",
            CartPref::Ram1MB => "< 1 MB RAM >",
            CartPref::None => "< None >",
        };
        let deinterlace = match self.cfg.deinterlace {
            Deinterlace::Adaptive => "< Motion adaptive >",
            Deinterlace::Blend => "< Blend fields >",
            Deinterlace::Bob => "< Line doubling >",
            Deinterlace::Weave => "< Interleave (CRT) >",
        };
        let mut rows = vec![
            Row::value("Console region", region, Action::Region),
            Row::value("Expansion cartridge", cart, Action::Cart),
        ];
        rows.extend(self.cart_rows());
        rows.extend([
            Row::value("Skip frames when the machine is slow", yes_no(self.cfg.frameskip), Action::Frameskip),
            Row::value("Show frames per second", yes_no(self.cfg.show_fps), Action::ShowFps),
            Row::value("High-resolution interlaced modes", deinterlace, Action::Deinterlace),
            Row::value("Volume", format!("< {}% >", self.cfg.volume), Action::Volume),
        ]);
        if self.plat.file_dialogs {
            let fs = self.window.as_ref().map(|w| w.fullscreen().is_some()).unwrap_or(false);
            rows.push(Row::value("Fullscreen", yes_no(fs), Action::Fullscreen));
        }
        rows.push(Row::value("On-screen touch controls", yes_no(self.touch.enabled), Action::Touch));
        rows.push(Row::value("BIOS", self.bios_label(), Action::PickBios).color(if self.cfg.bios.is_some() { ui::VALUE } else { ui::WARN }));
        rows.push(Row::info("Region and cartridges take effect the next time a game is started."));
        rows.push(Row::button("Back", Action::GoMain));
        Page {
            title: "Options".into(),
            lines: Vec::new(),
            rows,
            hint: "Left/Right or Enter: change value   Esc: menu".into(),
            banner: None,
        }
    }

    /// Explanations under the expansion cartridge setting, then the backup
    /// cartridge setting (both share the single cartridge slot).
    fn cart_rows(&self) -> Vec<Row<Action>> {
        let backup = self.cfg.backup_cart;
        let saved = |s: BackupSize| self.cfg.backup_cart_path(s).exists();
        let any_saved = BackupSize::ALL.into_iter().any(saved);
        let mut rows = vec![Row::info(match (self.cfg.cart, backup) {
            (CartPref::Auto, Some(_)) => "Extended RAM when required, backup cartridge otherwise.",
            (CartPref::Auto, None) => "Expansion cart. only.",
            (CartPref::None, Some(_)) => "Backup cartridge.",
            (CartPref::None, None) => "No expansion cart.",
            _ => "The console has a single slot: no backup cartridge.",
        })];
        if self.cfg.cart.fixed_ram() {
            rows.push(Row::disabled("Backup cartridge", "Internal memory only"));
            if any_saved {
                rows.push(Row::info("The current saves are kept for when it is inserted again."));
            }
            return rows;
        }
        let value = match backup {
            Some(s) => format!("< {} Mbit ({}) >", s.mbit(), ui_size(s.bytes())),
            None => "< None >".into(),
        };
        rows.push(Row::value("Backup cartridge", value, Action::BackupCart));
        rows.push(Row::info(match backup {
            Some(s) if saved(s) => "Saves found.",
            Some(_) if any_saved => "New empty cartridge.",
            Some(_) => "New empty cartridge.",
            None if any_saved => "Internal memory only. The cartridge saves are kept for later.",
            None => "Internal memory only.",
			_ => "The console has a single slot: no expansion cartridge.",
        }));
        rows
    }

    // ------------------------------------------------------------------
    // Input
    // ------------------------------------------------------------------

    fn focused_action(&self) -> Option<Action> {
        let m = self.menu.as_ref()?;
        let page = self.build_page();
        page.rows.get(m.list.focus).and_then(|r| r.action.clone())
    }

    pub(crate) fn menu_step(&mut self, delta: i32) {
        let page = self.build_page();
        let l = self.menu_layout(&page);
        if let Some(m) = self.menu.as_mut() {
            m.list.step(&page.rows, delta, l.visible);
        }
    }

    pub(crate) fn menu_scroll(&mut self, delta: i32) {
        let page = self.build_page();
        let l = self.menu_layout(&page);
        if let Some(m) = self.menu.as_mut() {
            m.list.scroll_by(&page.rows, delta, l.visible);
        }
    }

    pub(crate) fn menu_trigger(&mut self, t: Trigger) {
        if let Some(a) = self.focused_action() {
            self.activate(a, t);
        }
    }

    pub(crate) fn menu_back(&mut self) {
        let Some(m) = self.menu.as_mut() else { return };
        if m.capture.is_some() {
            m.capture = None;
            return;
        }
        match m.screen {
            Screen::Main => self.close_menu(),
            Screen::Load => {
                if let Some(d) = m.dir.clone() {
                    self.set_dir(d.parent().map(Path::to_path_buf));
                    self.fix_focus();
                } else {
                    self.goto(Screen::Main);
                }
            }
            _ => self.goto(Screen::Main),
        }
    }

    /// Mouse/touch position; returns the selectable row under it.
    pub(crate) fn menu_row_at(&self, x: f32, y: f32) -> Option<usize> {
        let m = self.menu.as_ref()?;
        let page = self.build_page();
        let l = self.menu_layout(&page);
        ui::row_at(&page, &l, &m.list, x, y)
    }

    pub(crate) fn menu_hover(&mut self, x: f32, y: f32) {
        if self.menu.as_ref().map(|m| m.capture.is_some()).unwrap_or(true) {
            return;
        }
        if let Some(i) = self.menu_row_at(x, y) {
            if let Some(m) = self.menu.as_mut() {
                m.list.focus = i;
            }
        }
    }

    pub(crate) fn menu_click(&mut self, x: f32, y: f32) {
        if self.menu.as_ref().map(|m| m.capture.is_some()).unwrap_or(true) {
            return;
        }
        if let Some(i) = self.menu_row_at(x, y) {
            if let Some(m) = self.menu.as_mut() {
                m.list.focus = i;
            }
            self.menu_trigger(Trigger::Accept);
        }
    }

    /// Keyboard in menus. Returns true if the key was used.
    pub(crate) fn menu_key(&mut self, code: KeyCode) -> bool {
        if self.menu.as_ref().map(|m| m.capture.is_some()).unwrap_or(false) {
            self.capture_key(code);
            return true;
        }
        let page_rows = {
            let page = self.build_page();
            self.menu_layout(&page).visible as i32
        };
        match code {
            KeyCode::ArrowUp => self.menu_step(-1),
            KeyCode::ArrowDown => self.menu_step(1),
            KeyCode::PageUp => self.menu_scroll(-page_rows),
            KeyCode::PageDown => self.menu_scroll(page_rows),
            KeyCode::ArrowLeft => self.menu_trigger(Trigger::Left),
            KeyCode::ArrowRight => self.menu_trigger(Trigger::Right),
            KeyCode::Enter | KeyCode::NumpadEnter | KeyCode::Space => self.menu_trigger(Trigger::Accept),
            KeyCode::Escape => {
                let screen = self.menu.as_ref().map(|m| m.screen);
                if screen == Some(Screen::Load) {
                    self.goto(Screen::Main);
                } else {
                    self.menu_back();
                }
            }
            KeyCode::Backspace => self.menu_back(),
            KeyCode::Delete => {
                if let Some(Action::Bind(i)) = self.focused_action() {
                    let (player, dev) = self.menu.as_ref().map(|m| (m.player, m.device)).unwrap();
                    self.cfg.bindings.set(player, dev, i, Vec::new());
                    self.cfg.save();
                }
            }
            _ => return false,
        }
        true
    }

    // ------------------------------------------------------------------
    // Actions
    // ------------------------------------------------------------------

    pub(crate) fn activate(&mut self, a: Action, t: Trigger) {
        if !a.adjustable() && t != Trigger::Accept {
            return;
        }
        let d: i32 = if t == Trigger::Left { -1 } else { 1 };
        match a {
            Action::Resume => self.close_menu(),
            Action::GoMain => self.goto(Screen::Main),
            Action::GoLoad => self.goto(Screen::Load),
            Action::GoController => self.goto(Screen::Controller),
            Action::GoOptions => self.goto(Screen::Options),
            Action::Reset => {
                if let Some(sys) = self.sys.as_mut() {
                    sys.reset();
                }
                self.close_menu();
                self.say("Console restarted");
            }
            Action::Quit => self.quit = true,
            Action::SystemDialog => self.open_dialog(),
            Action::BiosOnly => self.boot(None),
            Action::SystemSettings => self.boot_system_settings(),
            Action::Open(p) => self.open_file(p),
            Action::Enter(dir) => {
                self.set_dir(dir);
                self.fix_focus();
            }
            Action::Players => {
                let n = self.cfg.players as i32 + d;
                self.cfg.players = if n > MAX_PLAYERS as i32 && t == Trigger::Accept { 1 } else { n.clamp(1, MAX_PLAYERS as i32) as usize };
                let players = self.cfg.players;
                if let Some(sys) = self.sys.as_mut() {
                    sys.set_players(players);
                }
                if let Some(m) = self.menu.as_mut() {
                    m.player = m.player.min(players - 1);
                }
                self.cfg.save();
            }
            Action::Player => {
                let players = self.cfg.players as i32;
                if let Some(m) = self.menu.as_mut() {
                    m.player = (m.player as i32 + d).rem_euclid(players) as usize;
                }
            }
            Action::Gamepad => {
                // Automatic, then every connected gamepad, then none.
                let player = self.menu.as_ref().map_or(0, |m| m.player);
                let mut order = vec![PadChoice::Auto];
                order.extend(self.pad_snaps.iter().map(|s| PadChoice::Named(s.id.clone())));
                order.push(PadChoice::None);
                let cur = &self.cfg.pad_choice[player];
                if !order.contains(cur) {
                    order.insert(order.len() - 1, cur.clone());
                }
                let i = order.iter().position(|c| c == cur).unwrap_or(0) as i32;
                let next = order[(i + d).rem_euclid(order.len() as i32) as usize].clone();
                // A gamepad drives a single player: whoever had it chosen goes back to automatic.
                if let PadChoice::Named(_) = next {
                    for c in self.cfg.pad_choice.iter_mut() {
                        if *c == next {
                            *c = PadChoice::Auto;
                        }
                    }
                }
                self.cfg.pad_choice[player] = next;
                self.pad_owner = input::assign_pads(&self.cfg.pad_choice, self.cfg.players, &self.pad_snaps);
                self.cfg.save();
            }
            Action::Device => {
                if let Some(m) = self.menu.as_mut() {
                    m.device = if m.device == Device::Keyboard { Device::Gamepad } else { Device::Keyboard };
                }
            }
            Action::Bind(i) => self.start_capture(i, false),
            Action::BindAll => self.start_capture(0, true),
            Action::ResetBindings => {
                if let Some(player) = self.menu.as_ref().map(|m| m.player) {
                    self.cfg.bindings.reset_player(player);
                    self.cfg.pad_choice[player] = PadChoice::Auto;
                    self.cfg.save();
                    self.say(format!("Default settings restored for player {}", player + 1));
                }
            }
            Action::Region => {
                const ORDER: [RegionPref; 4] = [
                    RegionPref::Auto,
                    RegionPref::Fixed(Region::Japan),
                    RegionPref::Fixed(Region::NorthAmerica),
                    RegionPref::Fixed(Region::Europe),
                ];
                let i = ORDER.iter().position(|r| *r == self.cfg.region).unwrap_or(0) as i32;
                self.cfg.region = ORDER[(i + d).rem_euclid(4) as usize];
                self.cfg.save();
            }
            Action::Cart => {
                let n = CartPref::ALL.len() as i32;
                let i = CartPref::ALL.iter().position(|c| *c == self.cfg.cart).unwrap_or(0) as i32;
                self.cfg.cart = CartPref::ALL[(i + d).rem_euclid(n) as usize];
                self.cfg.save();
            }
            Action::BackupCart => {
                let order: Vec<Option<BackupSize>> =
                    std::iter::once(None).chain(BackupSize::ALL.into_iter().map(Some)).collect();
                let i = order.iter().position(|s| *s == self.cfg.backup_cart).unwrap_or(0) as i32;
                self.cfg.backup_cart = order[(i + d).rem_euclid(order.len() as i32) as usize];
                self.cfg.save();
            }
            Action::Frameskip => {
                self.cfg.frameskip = !self.cfg.frameskip;
                self.cfg.save();
            }
            Action::ShowFps => {
                self.cfg.show_fps = !self.cfg.show_fps;
                self.cfg.save();
            }
            Action::Deinterlace => {
                const ORDER: [Deinterlace; 4] = [Deinterlace::Adaptive, Deinterlace::Blend, Deinterlace::Bob, Deinterlace::Weave];
                let i = ORDER.iter().position(|m| *m == self.cfg.deinterlace).unwrap_or(0) as i32;
                self.cfg.deinterlace = ORDER[(i + d).rem_euclid(4) as usize];
                if let Some(sys) = self.sys.as_mut() {
                    sys.bus.vdp2.deinterlace = self.cfg.deinterlace;
                }
                self.cfg.save();
            }
            Action::Volume => {
                let v = self.cfg.volume as i32 + d * 10;
                self.cfg.volume = if v > 100 && t == Trigger::Accept { 0 } else { v.clamp(0, 100) as u32 };
                if let Some(a) = &self.audio {
                    a.set_volume(self.cfg.volume);
                }
                self.cfg.save();
            }
            Action::Fullscreen => self.toggle_fullscreen(),
            Action::Touch => {
                self.touch.enabled = !self.touch.enabled;
                self.cfg.touch_overlay = Some(self.touch.enabled);
                self.cfg.save();
            }
            Action::PickBios => self.pick_bios(),
        }
        self.sync_bindings_shown();
    }

    /// Shows the gamepad bindings when the player being configured has a
    /// gamepad, the keyboard ones otherwise.
    pub(crate) fn sync_bindings_shown(&mut self) {
        let Some(player) = self.menu.as_ref().filter(|m| m.capture.is_none()).map(|m| m.player) else {
            return;
        };
        let auto = if self.player_pad(player).is_some() { Device::Gamepad } else { Device::Keyboard };
        if let Some(m) = self.menu.as_mut() {
            if m.auto_device != Some((player, auto)) {
                m.auto_device = Some((player, auto));
                m.device = auto;
            }
        }
    }

    fn start_capture(&mut self, btn: usize, chain: bool) {
        let ignore = self.active_pad_inputs();
        let row = {
            let page = self.build_page();
            page.rows.iter().position(|r| r.action == Some(Action::Bind(btn)))
        };
        if let Some(m) = self.menu.as_mut() {
            m.capture = Some(Capture { player: m.player, device: m.device, btn, chain, ignore, started: Instant::now() });
            if let Some(r) = row {
                m.list.focus = r;
            }
        }
        self.fix_focus();
    }

    /// Inputs held on the gamepad of the player being configured, or on any
    /// gamepad when that player has none.
    fn active_pad_inputs(&self) -> Vec<String> {
        let player = self.menu.as_ref().map_or(0, |m| m.player);
        match self.player_pad(player) {
            Some(s) => s.active.clone(),
            None => self.pad_snaps.iter().flat_map(|s| s.active.iter().cloned()).collect(),
        }
    }

    fn finish_capture(&mut self, names: Option<Vec<String>>) {
        let Some(c) = self.menu.as_mut().and_then(|m| m.capture.take()) else { return };
        if let Some(n) = names {
            self.cfg.bindings.set(c.player, c.device, c.btn, n);
            self.cfg.save();
            if c.chain && c.btn + 1 < NUM_BUTTONS {
                self.start_capture(c.btn + 1, true);
                return;
            }
            if c.chain {
                self.say("All buttons are configured");
            }
        }
    }

    fn capture_key(&mut self, code: KeyCode) {
        let dev = match self.menu.as_ref().and_then(|m| m.capture.as_ref()) {
            Some(c) => c.device,
            None => return,
        };
        match code {
            KeyCode::Escape => {
                if let Some(m) = self.menu.as_mut() {
                    m.capture = None;
                }
            }
            KeyCode::Delete => self.finish_capture(Some(Vec::new())),
            _ if dev == Device::Keyboard => self.finish_capture(Some(vec![input::key_name(code)])),
            _ => {}
        }
    }

    /// Called every frame while the menu is open: gamepad capture and timeout.
    pub(crate) fn capture_poll(&mut self) {
        let active = self.active_pad_inputs();
        let Some(c) = self.menu.as_mut().and_then(|m| m.capture.as_mut()) else { return };
        let timed_out = c.started.elapsed() > CAPTURE_TIMEOUT;
        c.ignore.retain(|n| active.contains(n));
        let found = if c.device == Device::Gamepad { active.iter().find(|n| !c.ignore.contains(n)).cloned() } else { None };
        if timed_out {
            if let Some(m) = self.menu.as_mut() {
                m.capture = None;
            }
            self.say("Timed out: no input received");
        } else if let Some(n) = found {
            self.finish_capture(Some(vec![n]));
        }
    }

    pub(crate) fn capturing(&self) -> bool {
        self.menu.as_ref().map(|m| m.capture.is_some()).unwrap_or(false)
    }
}
