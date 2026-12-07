//! CargoSat frontend: window, input, audio and the built-in menus.

mod audio;
mod config;
mod font;
mod hud;
mod input;
mod menus;
mod ui;
mod video;

use std::num::NonZeroU32;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use cargosat_core::{button, region_for_areas, CartKind, Region, Saturn, MAX_PLAYERS};
use winit::application::ApplicationHandler;
use winit::event::{ElementState, KeyEvent, MouseButton, MouseScrollDelta, TouchPhase, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::keyboard::{Key, KeyCode, NamedKey, PhysicalKey};
use winit::window::{Fullscreen, Window, WindowId};

use crate::audio::Audio;
use crate::config::{Config, RegionPref};
use crate::hud::{Hud, HudButton, HudState};
use crate::input::{nav, Gamepads, Keyboard, PadSnapshot, TouchPad, TOUCH_MENU};
use crate::menus::{MenuState, Screen, Trigger};
use crate::video::Scaler;

/// Platform-specific locations and capabilities.
pub struct Platform {
    pub config_dir: PathBuf,
    /// Directories searched for the BIOS and offered by the game browser.
    pub data_dirs: Vec<PathBuf>,
    pub touch: bool,
    pub file_dialogs: bool,
    pub initial_game: Option<PathBuf>,
    pub initial_bios: Option<PathBuf>,
}

struct MenuTouch {
    id: u64,
    start: (f32, f32),
    last_y: f32,
    moved: bool,
}

struct App {
    cfg: Config,
    plat: Platform,
    window: Option<Arc<Window>>,
    context: Option<softbuffer::Context<Arc<Window>>>,
    surface: Option<softbuffer::Surface<Arc<Window>, Arc<Window>>>,
    surface_size: (u32, u32),
    sys: Option<Saturn>,
    game_name: String,
    audio: Option<Audio>,
    audio_buf: Vec<i16>,
    kb: Keyboard,
    pads: Gamepads,
    pad_snaps: Vec<PadSnapshot>,
    /// Gamepad (index into `pad_snaps`) driving each active player.
    pad_owner: Vec<Option<usize>>,
    pad_state: [u16; MAX_PLAYERS],
    nav_prev: u8,
    nav_time: Instant,
    nav_repeating: bool,
    touch: TouchPad,
    touch_menu_prev: bool,
    menu_touch: Option<MenuTouch>,
    /// Floating volume/fullscreen buttons shown during play.
    hud: Hud,
    /// Touch that started on a floating button: kept away from the touch pad.
    hud_touch: Option<u64>,
    /// The last presented frame shows the floating buttons.
    hud_drawn: bool,
    /// Volume restored by the mute button.
    unmute_volume: u32,
    mouse_pos: (f32, f32),
    alt: bool,
    scaler: Scaler,
    paused: bool,
    fast_forward: bool,
    next_frame: Instant,
    skipped: u32,
    message: Option<(String, Instant)>,
    /// Open menu; the game is paused while it is shown.
    menu: Option<MenuState>,
    fps_frames: u32,
    fps_time: Instant,
    fps: f32,
    last_backup_check: Instant,
    /// Save file of the inserted backup memory cartridge.
    cart_backup_path: Option<PathBuf>,
    /// Frames during which L stays held on pad 1 (memory manager boot).
    hold_l: u32,
    quit: bool,
}

const MESSAGE_TIME: Duration = Duration::from_secs(4);
/// The BIOS checks L/R while it starts, then shows the system settings.
const MEMORY_MANAGER_HOLD: u32 = 240;
const MENU_TICK: Duration = Duration::from_millis(16);

impl App {
    fn new(plat: Platform) -> App {
        let mut cfg = Config::load(plat.config_dir.clone());
        if let Some(b) = &plat.initial_bios {
            cfg.bios = Some(b.clone());
        }
        let touch = TouchPad::new(cfg.touch_overlay.unwrap_or(plat.touch));
        let hud = Hud::new(plat.file_dialogs);
        let unmute_volume = if cfg.volume > 0 { cfg.volume } else { 100 };
        let now = Instant::now();
        let mut app = App {
            cfg,
            plat,
            window: None,
            context: None,
            surface: None,
            surface_size: (0, 0),
            sys: None,
            game_name: String::new(),
            audio: None,
            audio_buf: Vec::with_capacity(4096),
            kb: Keyboard::default(),
            pads: Gamepads::new(),
            pad_snaps: Vec::new(),
            pad_owner: Vec::new(),
            pad_state: [0; MAX_PLAYERS],
            nav_prev: 0,
            nav_time: now,
            nav_repeating: false,
            touch,
            touch_menu_prev: false,
            menu_touch: None,
            hud,
            hud_touch: None,
            hud_drawn: false,
            unmute_volume,
            mouse_pos: (0.0, 0.0),
            alt: false,
            scaler: Scaler::new(),
            paused: false,
            fast_forward: false,
            next_frame: now,
            skipped: 0,
            message: None,
            menu: Some(MenuState::new(Screen::Main)),
            fps_frames: 0,
            fps_time: now,
            fps: 0.0,
            last_backup_check: now,
            cart_backup_path: None,
            hold_l: 0,
            quit: false,
        };
        app.locate_bios();
        app
    }

    fn search_dirs(&self) -> Vec<PathBuf> {
        let mut d = vec![self.cfg.dir.clone()];
        d.extend(self.plat.data_dirs.iter().cloned());
        if let Some(l) = &self.cfg.last_dir {
            d.push(l.clone());
        }
        d
    }

    fn locate_bios(&mut self) {
        let ok = self.cfg.bios.as_deref().map(config::is_bios_image).unwrap_or(false);
        if !ok {
            self.cfg.bios = config::find_bios(&self.search_dirs());
            if self.cfg.bios.is_some() {
                self.cfg.save();
            }
        }
    }

    fn bios_data(&mut self) -> Option<Vec<u8>> {
        self.locate_bios();
        let p = self.cfg.bios.clone()?;
        std::fs::read(p).ok()
    }

    fn say(&mut self, msg: impl Into<String>) {
        let m = msg.into();
        eprintln!("{m}");
        self.message = Some((m, Instant::now()));
    }

    // ------------------------------------------------------------------
    // Booting and files
    // ------------------------------------------------------------------

    fn boot(&mut self, disc: Option<PathBuf>) {
        let Some(bios) = self.bios_data() else {
            self.say("BIOS not found: select the BIOS file (512 KB) first");
            return;
        };
        self.save_backup();
        let default_region = match self.cfg.region {
            RegionPref::Fixed(r) => r,
            RegionPref::Auto => Region::NorthAmerica,
        };
        let mut sys = Saturn::new(bios, default_region);
        sys.set_players(self.cfg.players);
        sys.bus.vdp2.deinterlace = self.cfg.deinterlace;
        if let Ok(data) = std::fs::read(self.cfg.backup_path()) {
            sys.load_backup_ram(&data);
        }
        let mut name = "BIOS".to_string();
        let mut product = None;
        if let Some(p) = &disc {
            match sys.load_disc(p) {
                Ok(info) => {
                    product = Some(info.product.clone());
                    if self.cfg.region == RegionPref::Auto {
                        sys.set_region(region_for_areas(&info.areas, default_region));
                    }
                    sys.reset();
                    name = if info.title.is_empty() {
                        p.file_stem().and_then(|s| s.to_str()).unwrap_or("").to_string()
                    } else {
                        info.title.clone()
                    };
                    if let Some(parent) = p.parent() {
                        self.cfg.last_dir = Some(parent.to_path_buf());
                    }
                    self.cfg.add_recent(p);
                    self.cfg.save();
                    if info.title.is_empty() {
                        self.say("Warning: this disc does not look like a Saturn game");
                    }
                }
                Err(e) => {
                    self.say(format!("Cannot open the disc: {e}"));
                    return;
                }
            }
        }
        let cart = self.cfg.cart_for(product.as_deref());
        sys.set_cart(cart);
        self.cart_backup_path = match cart {
            CartKind::Backup(size) => {
                let path = self.cfg.backup_cart_path(size);
                if let Ok(data) = std::fs::read(&path) {
                    sys.load_cart_backup(&data);
                }
                Some(path)
            }
            _ => None,
        };
        self.hold_l = 0;
        self.sys = Some(sys);
        self.game_name = name;
        self.paused = false;
        if self.audio.is_none() {
            self.audio = Some(Audio::new(self.cfg.volume));
        }
        self.menu = Some(MenuState::new(Screen::Main));
        self.close_menu();
        self.hud.wake();
    }

    fn update_title(&self) {
        if let Some(w) = &self.window {
            let mut t = String::from("CargoSat - SEGA Saturn emulator");
            if self.sys.is_some() && !self.game_name.is_empty() {
                t += " - ";
                t += &self.game_name;
            }
            if self.menu.is_some() && self.sys.is_some() {
                t += " (menu)";
            } else if self.paused {
                t += " (pause)";
            }
            w.set_title(&t);
        }
    }

    /// Boots the BIOS with L held, which opens its system settings (memory
    /// manager, language, clock).
    fn boot_system_settings(&mut self) {
        self.boot(None);
        if self.sys.is_some() {
            self.hold_l = MEMORY_MANAGER_HOLD;
        }
    }

    fn save_backup(&mut self) {
        if let Some(sys) = self.sys.as_mut() {
            if sys.take_backup_dirty() {
                let _ = std::fs::create_dir_all(&self.cfg.dir);
                let _ = std::fs::write(self.cfg.backup_path(), sys.backup_ram());
            }
            if let Some(path) = &self.cart_backup_path {
                if sys.take_cart_backup_dirty() {
                    let _ = std::fs::create_dir_all(&self.cfg.dir);
                    let _ = std::fs::write(path, sys.cart_backup());
                }
            }
        }
    }

    /// A file chosen in the browser or dropped on the window.
    fn open_file(&mut self, path: PathBuf) {
        // A 512 KB file can't be a disc image.
        if config::is_bios_image(&path) {
            let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            self.cfg.bios = Some(path);
            self.cfg.save();
            self.say(format!("BIOS saved: {name}"));
        } else {
            self.boot(Some(path));
        }
    }

    #[cfg(not(target_os = "android"))]
    fn open_dialog(&mut self) {
        if self.bios_data().is_none() {
            self.pick_bios();
            if self.cfg.bios.is_none() {
                return;
            }
        }
        let mut d = rfd::FileDialog::new()
            .set_title("Choose a Saturn game")
            .add_filter("Disc images", &["cue", "iso", "bin", "img"]);
        if let Some(l) = &self.cfg.last_dir {
            d = d.set_directory(l);
        }
        if let Some(p) = d.pick_file() {
            self.boot(Some(p));
        }
        self.next_frame = Instant::now();
    }

    #[cfg(target_os = "android")]
    fn open_dialog(&mut self) {}

    #[cfg(not(target_os = "android"))]
    fn pick_bios(&mut self) {
        let b = rfd::FileDialog::new().set_title("Choose the Saturn BIOS (512 KB)").add_filter("BIOS", &["bin", "rom"]).pick_file();
        match b {
            Some(b) if config::is_bios_image(&b) => self.open_file(b),
            Some(_) => self.say("This file is not a Saturn BIOS (expected size: 512 KB)"),
            None => {}
        }
        self.next_frame = Instant::now();
    }

    #[cfg(target_os = "android")]
    fn pick_bios(&mut self) {
        self.open_menu(Screen::Load);
        self.say("Select the BIOS file (512 KB) in the list");
    }

    // ------------------------------------------------------------------
    // Per-frame work
    // ------------------------------------------------------------------

    fn window_size(&self) -> (usize, usize) {
        self.window
            .as_ref()
            .map(|w| {
                let s = w.inner_size();
                (s.width as usize, s.height as usize)
            })
            .unwrap_or((1, 1))
    }

    /// Gamepad navigation edges, with auto-repeat on held directions.
    fn poll_nav(&mut self, now: Instant) -> u8 {
        let navb = input::pad_nav(&self.pad_snaps);
        let mut fired = navb & !self.nav_prev;
        const DIRS: u8 = nav::UP | nav::DOWN | nav::LEFT | nav::RIGHT;
        if navb & DIRS != 0 && navb == self.nav_prev {
            let delay = if self.nav_repeating { 90 } else { 400 };
            if now.duration_since(self.nav_time) >= Duration::from_millis(delay) {
                fired |= navb & DIRS;
                self.nav_time = now;
                self.nav_repeating = true;
            }
        } else if fired != 0 || navb != self.nav_prev {
            self.nav_time = now;
            self.nav_repeating = false;
        }
        self.nav_prev = navb;
        fired
    }

    fn menu_frame(&mut self, fired: u8) {
        if self.capturing() {
            self.capture_poll();
            return;
        }
        self.sync_bindings_shown();
        if fired & nav::UP != 0 {
            self.menu_step(-1);
        }
        if fired & nav::DOWN != 0 {
            self.menu_step(1);
        }
        if fired & nav::LEFT != 0 {
            self.menu_trigger(Trigger::Left);
        }
        if fired & nav::RIGHT != 0 {
            self.menu_trigger(Trigger::Right);
        }
        if fired & nav::ACCEPT != 0 {
            self.menu_trigger(Trigger::Accept);
        }
        if fired & nav::BACK != 0 {
            self.menu_back();
        }
        if fired & nav::MENU != 0 {
            self.close_menu();
        }
    }

    /// Advance emulation; returns when to wake up next.
    fn step(&mut self) -> Instant {
        let now = Instant::now();
        self.pad_snaps = self.pads.poll();
        self.pad_owner = input::assign_pads(&self.cfg.pad_choice, self.cfg.players, &self.pad_snaps);
        let fired = self.poll_nav(now);

        if self.menu.is_some() || self.sys.is_none() {
            if self.menu.is_none() {
                self.open_menu(Screen::Main);
            }
            self.menu_frame(fired);
            if let Some(w) = &self.window {
                w.request_redraw();
            }
            return now + MENU_TICK;
        }
        if fired & nav::MENU != 0 {
            self.open_menu(Screen::Main);
            return now + MENU_TICK;
        }

        let (w, h) = self.window_size();
        let t = self.touch.state(w, h);
        let menu_hit = t & TOUCH_MENU != 0;
        let menu_edge = menu_hit && !self.touch_menu_prev;
        self.touch_menu_prev = menu_hit;
        if menu_edge {
            self.open_menu(Screen::Main);
            return now + MENU_TICK;
        }
        for p in 0..self.cfg.players {
            self.pad_state[p] = self.player_pressed(p);
        }
        self.pad_state[0] |= t & !TOUCH_MENU;

        let Some(sys) = self.sys.as_mut() else { return now + MENU_TICK };
        if self.paused {
            // No frames are produced while paused: keep the floating buttons fading.
            if self.hud.visible() || self.hud_drawn {
                if let Some(w) = &self.window {
                    w.request_redraw();
                }
            }
            return now + MENU_TICK;
        }
        let frame_dur = Duration::from_secs_f64(1.0 / sys.frame_rate());
        if !self.fast_forward && now < self.next_frame {
            return self.next_frame;
        }
        let behind = now.saturating_duration_since(self.next_frame);
        if behind > Duration::from_millis(250) {
            self.next_frame = now;
        }
        if self.hold_l > 0 {
            self.hold_l -= 1;
            self.pad_state[0] |= button::L;
        }
        for p in 0..self.cfg.players {
            sys.set_pad(p, self.pad_state[p]);
        }

        let n = if self.fast_forward { 4 } else { 1 };
        let skip = self.cfg.frameskip && !self.fast_forward && behind > frame_dur && self.skipped < 4;
        for i in 0..n {
            sys.skip_render = skip || i + 1 < n;
            sys.run_frame();
            sys.drain_audio(&mut self.audio_buf);
            if let Some(a) = &self.audio {
                if !self.fast_forward {
                    a.push(&self.audio_buf);
                }
            }
            self.audio_buf.clear();
        }
        self.fps_frames += n;
        if skip {
            self.skipped += 1;
        } else {
            self.skipped = 0;
            if let Some(w) = &self.window {
                w.request_redraw();
            }
        }
        if self.fast_forward {
            self.next_frame = now;
        } else {
            self.next_frame += frame_dur;
        }
        let el = self.fps_time.elapsed();
        if el >= Duration::from_secs(1) {
            self.fps = self.fps_frames as f32 / el.as_secs_f32();
            self.fps_frames = 0;
            self.fps_time = Instant::now();
        }
        if self.last_backup_check.elapsed() > Duration::from_secs(3) {
            self.last_backup_check = Instant::now();
            self.save_backup();
        }
        self.next_frame
    }

    fn redraw(&mut self) {
        let (w, h) = self.window_size();
        if w == 0 || h == 0 {
            return;
        }
        let page = self.menu.as_ref().map(|_| self.build_page());
        let layout = page.as_ref().map(|p| self.menu_layout(p));
        if let (Some(p), Some(l), Some(m)) = (&page, &layout, self.menu.as_mut()) {
            m.list.fix(&p.rows, l.visible);
        }

        let Some(surface) = self.surface.as_mut() else { return };
        if self.surface_size != (w as u32, h as u32) {
            if surface.resize(NonZeroU32::new(w as u32).unwrap(), NonZeroU32::new(h as u32).unwrap()).is_err() {
                return;
            }
            self.surface_size = (w as u32, h as u32);
        }
        let Ok(mut buf) = surface.buffer_mut() else { return };
        match &self.sys {
            Some(sys) => {
                let (src, sw, sh, stride) = sys.framebuffer();
                self.scaler.blit(src, sw, sh, stride, &mut buf, w, h);
            }
            None => draw_background(&mut buf, w, h),
        }
        let scale = (h / 270).clamp(1, 4);
        if let (Some(p), Some(l), Some(m)) = (&page, &layout, &self.menu) {
            ui::draw(&mut buf, w, h, p, &m.list, l);
        } else {
            self.touch.draw(&mut buf, w, h, self.pad_state[0]);
            let fullscreen = self.window.as_ref().is_some_and(|w| w.fullscreen().is_some());
            let top = self.touch.top_reserved(w, h);
            self.hud.draw(&mut buf, w, h, top, HudState { volume: self.cfg.volume, fullscreen });
            self.hud_drawn = self.hud.visible();
            if self.cfg.show_fps || self.fast_forward {
                let t = if self.fast_forward { format!("{:.0} FPS >>", self.fps) } else { format!("{:.0} FPS", self.fps) };
                font::draw_text(&mut buf, w, h, 6 * scale, 6 * scale, scale, 0x40FF40, &t);
            }
            if self.paused {
                let t = "PAUSE";
                let tw = font::text_width(t, scale * 2);
                font::draw_text(&mut buf, w, h, w.saturating_sub(tw) / 2, h / 2, scale * 2, 0xFFFFFF, t);
            }
        }
        if let Some((m, t)) = &self.message {
            if t.elapsed() < MESSAGE_TIME {
                let y = h.saturating_sub(24 * scale);
                ui::fill(&mut buf, w, h, 0, y.saturating_sub(3 * scale), w, 13 * scale, 0x202810);
                font::draw_text(&mut buf, w, h, 6 * scale, y, scale, ui::WARN, m);
            }
        }
        let _ = buf.present();
    }

    fn handle_key(&mut self, ev: &KeyEvent) {
        let pressed = ev.state == ElementState::Pressed;
        if matches!(ev.logical_key, Key::Named(NamedKey::GoBack) | Key::Named(NamedKey::BrowserBack)) {
            if pressed {
                if self.menu.is_some() {
                    self.menu_back();
                } else {
                    self.open_menu(Screen::Main);
                }
            }
            return;
        }
        let PhysicalKey::Code(code) = ev.physical_key else { return };
        self.kb.key(code, pressed);
        if !pressed {
            if code == KeyCode::Tab && self.fast_forward {
                self.fast_forward = false;
                self.next_frame = Instant::now();
                if let Some(a) = &self.audio {
                    a.clear();
                }
            }
            return;
        }
        if self.capturing() {
            if !ev.repeat {
                self.menu_key(code);
            }
            return;
        }
        if !ev.repeat {
            match code {
                KeyCode::F1 => {
                    self.open_menu(Screen::Load);
                    return;
                }
                KeyCode::F2 => {
                    if let Some(sys) = self.sys.as_mut() {
                        sys.reset();
                        self.say("Console restarted");
                    }
                    return;
                }
                KeyCode::F3 | KeyCode::Pause => {
                    if self.sys.is_some() && self.menu.is_none() {
                        self.paused = !self.paused;
                        self.next_frame = Instant::now();
                        self.update_title();
                    }
                    return;
                }
                KeyCode::F10 => {
                    self.cfg.show_fps = !self.cfg.show_fps;
                    self.cfg.save();
                    return;
                }
                KeyCode::F11 => {
                    self.toggle_fullscreen();
                    return;
                }
                KeyCode::Enter | KeyCode::NumpadEnter if self.alt => {
                    self.toggle_fullscreen();
                    return;
                }
                _ => {}
            }
        }
        if self.menu.is_some() {
            self.menu_key(code);
            return;
        }
        match code {
            KeyCode::Tab => self.fast_forward = true,
            KeyCode::Escape if !ev.repeat => self.open_menu(Screen::Main),
            _ => {}
        }
    }

    fn hud_top(&self) -> f32 {
        let (w, h) = self.window_size();
        self.touch.top_reserved(w, h)
    }

    fn hud_hit(&self, x: f32, y: f32) -> Option<HudButton> {
        let (w, h) = self.window_size();
        self.hud.hit(w, h, self.hud_top(), x, y)
    }

    fn set_volume(&mut self, v: u32) {
        self.cfg.volume = v.min(100);
        if let Some(a) = &self.audio {
            a.set_volume(self.cfg.volume);
        }
        self.cfg.save();
    }

    fn hud_action(&mut self, b: HudButton) {
        let v = self.cfg.volume;
        match b {
            HudButton::VolumeDown => self.set_volume(v.saturating_sub(10)),
            HudButton::VolumeUp => self.set_volume(v + 10),
            HudButton::Mute if v > 0 => {
                self.unmute_volume = v;
                self.set_volume(0);
            }
            HudButton::Mute => self.set_volume(self.unmute_volume.max(10)),
            HudButton::Fullscreen => self.toggle_fullscreen(),
        }
        self.hud.wake();
        if let Some(w) = &self.window {
            w.request_redraw();
        }
    }

    fn toggle_fullscreen(&self) {
        if let Some(w) = &self.window {
            if w.fullscreen().is_some() {
                w.set_fullscreen(None);
            } else {
                w.set_fullscreen(Some(Fullscreen::Borderless(None)));
            }
        }
    }

    fn handle_touch(&mut self, id: u64, phase: TouchPhase, pos: (f32, f32)) {
        if self.menu.is_none() {
            if phase == TouchPhase::Started {
                // A tap on a visible floating button triggers it; a touch near them reveals them.
                let hit = self.hud_hit(pos.0, pos.1).filter(|_| self.hud.visible());
                let (w, h) = self.window_size();
                if pos.0 > w as f32 * 0.55 && pos.1 < self.hud_top() + h as f32 * 0.2 {
                    self.hud.wake();
                }
                if let Some(b) = hit {
                    self.hud_touch = Some(id);
                    self.hud_action(b);
                    return;
                }
            }
            if self.hud_touch == Some(id) {
                if matches!(phase, TouchPhase::Ended | TouchPhase::Cancelled) {
                    self.hud_touch = None;
                }
                return;
            }
            match phase {
                TouchPhase::Started | TouchPhase::Moved => self.touch.update(id, Some(pos)),
                TouchPhase::Ended | TouchPhase::Cancelled => self.touch.update(id, None),
            }
            return;
        }
        let row_h = {
            let page = self.build_page();
            self.menu_layout(&page).row_h as f32
        };
        match phase {
            TouchPhase::Started => {
                self.menu_touch = Some(MenuTouch { id, start: pos, last_y: pos.1, moved: false });
            }
            TouchPhase::Moved => {
                let mut scroll = 0;
                if let Some(t) = self.menu_touch.as_mut().filter(|t| t.id == id) {
                    if (pos.1 - t.start.1).abs() > row_h / 2.0 {
                        t.moved = true;
                    }
                    let rows = ((pos.1 - t.last_y) / row_h) as i32;
                    if t.moved && rows != 0 {
                        scroll = -rows;
                        t.last_y += rows as f32 * row_h;
                    }
                }
                if scroll != 0 {
                    self.menu_scroll(scroll);
                }
            }
            TouchPhase::Ended => {
                if let Some(t) = self.menu_touch.take().filter(|t| t.id == id) {
                    if !t.moved {
                        self.menu_click(pos.0, pos.1);
                    }
                }
            }
            TouchPhase::Cancelled => self.menu_touch = None,
        }
    }
}

fn draw_background(buf: &mut [u32], w: usize, h: usize) {
    for y in 0..h {
        let t = (y * 40 / h.max(1)) as u32;
        let c = ((8 + t / 2) << 16) | ((10 + t / 2) << 8) | (30 + t);
        buf[y * w..(y + 1) * w].fill(c);
    }
}

impl ApplicationHandler for App {
    fn resumed(&mut self, el: &ActiveEventLoop) {
        if self.window.is_none() {
            let attrs = Window::default_attributes()
                .with_title("CargoSat - SEGA Saturn emulator")
                .with_inner_size(winit::dpi::LogicalSize::new(960.0, 720.0))
                .with_min_inner_size(winit::dpi::LogicalSize::new(320.0, 240.0));
            match el.create_window(attrs) {
                Ok(w) => self.window = Some(Arc::new(w)),
                Err(e) => {
                    eprintln!("window: {e}");
                    el.exit();
                    return;
                }
            }
        }
        let w = self.window.clone().unwrap();
        match softbuffer::Context::new(w.clone()).and_then(|c| softbuffer::Surface::new(&c, w.clone()).map(|s| (c, s))) {
            Ok((c, s)) => {
                self.context = Some(c);
                self.surface = Some(s);
                self.surface_size = (0, 0);
            }
            Err(e) => {
                eprintln!("graphics: {e}");
                el.exit();
                return;
            }
        }
        if let Some(g) = self.plat.initial_game.take() {
            self.boot(Some(g));
        } else if self.cfg.bios.is_none() {
            self.say("BIOS not found: pick it in \"Start a game\" or drop it onto the window");
        }
        self.next_frame = Instant::now();
        self.update_title();
        w.request_redraw();
    }

    fn suspended(&mut self, _el: &ActiveEventLoop) {
        self.save_backup();
        self.surface = None;
        self.context = None;
        if self.sys.is_some() && self.menu.is_none() {
            self.open_menu(Screen::Main);
        }
    }

    fn window_event(&mut self, el: &ActiveEventLoop, _id: WindowId, event: WindowEvent) {
        match event {
            WindowEvent::CloseRequested => {
                self.save_backup();
                el.exit();
            }
            WindowEvent::RedrawRequested => self.redraw(),
            WindowEvent::Resized(_) => {
                if let Some(w) = &self.window {
                    w.request_redraw();
                }
            }
            WindowEvent::ModifiersChanged(m) => self.alt = m.state().alt_key(),
            WindowEvent::KeyboardInput { event, .. } => self.handle_key(&event),
            WindowEvent::DroppedFile(p) => self.open_file(p),
            WindowEvent::Focused(false) => {
                self.kb.held.clear();
                self.fast_forward = false;
            }
            WindowEvent::CursorMoved { position, .. } => {
                let p = (position.x as f32, position.y as f32);
                let moved = (p.0 - self.mouse_pos.0).abs() + (p.1 - self.mouse_pos.1).abs() > 1.0;
                self.mouse_pos = p;
                if moved && self.menu.is_some() {
                    self.menu_hover(p.0, p.1);
                } else if moved && self.sys.is_some() {
                    self.hud.wake();
                    self.hud.hover = self.hud_hit(p.0, p.1);
                }
            }
            WindowEvent::CursorLeft { .. } => self.hud.hover = None,
            WindowEvent::MouseInput { state: ElementState::Pressed, button, .. } => {
                if self.menu.is_none() {
                    if button == MouseButton::Left {
                        if let Some(b) = self.hud_hit(self.mouse_pos.0, self.mouse_pos.1) {
                            self.hud_action(b);
                        }
                    }
                    return;
                }
                match button {
                    MouseButton::Left => self.menu_click(self.mouse_pos.0, self.mouse_pos.1),
                    MouseButton::Right | MouseButton::Back => self.menu_back(),
                    _ => {}
                }
            }
            WindowEvent::MouseWheel { delta, .. } => {
                if self.menu.is_none() && self.hud.hover.is_some() {
                    let up = match delta {
                        MouseScrollDelta::LineDelta(_, y) => y,
                        MouseScrollDelta::PixelDelta(p) => p.y as f32,
                    };
                    if up != 0.0 {
                        self.hud_action(if up > 0.0 { HudButton::VolumeUp } else { HudButton::VolumeDown });
                    }
                } else if self.menu.is_some() && !self.capturing() {
                    let rows = match delta {
                        MouseScrollDelta::LineDelta(_, y) => (-y * 3.0) as i32,
                        MouseScrollDelta::PixelDelta(p) => (-p.y / 20.0) as i32,
                    };
                    if rows != 0 {
                        self.menu_scroll(rows);
                    }
                }
            }
            WindowEvent::Touch(t) => self.handle_touch(t.id, t.phase, (t.location.x as f32, t.location.y as f32)),
            _ => {}
        }
    }

    fn about_to_wait(&mut self, el: &ActiveEventLoop) {
        if self.quit {
            self.save_backup();
            el.exit();
            return;
        }
        if self.surface.is_none() {
            el.set_control_flow(ControlFlow::Wait);
            return;
        }
        let wake = self.step();
        el.set_control_flow(ControlFlow::WaitUntil(wake));
    }

    fn exiting(&mut self, _el: &ActiveEventLoop) {
        self.save_backup();
        self.cfg.save();
    }
}

fn run(event_loop: EventLoop<()>, plat: Platform) {
    let mut app = App::new(plat);
    if let Err(e) = event_loop.run_app(&mut app) {
        eprintln!("event loop: {e}");
    }
}

/// Desktop entry point: `cargosat [game.cue] [--bios bios.bin]`.
#[cfg(not(target_os = "android"))]
pub fn run_desktop() {
    let mut game = None;
    let mut bios = None;
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--bios" => bios = args.next().map(PathBuf::from),
            "--list-gamepads" => {
                let mut pads = Gamepads::new();
                for _ in 0..20 {
                    for (i, s) in pads.poll().iter().enumerate() {
                        println!("gamepad {}: {} -> {:?}", i + 1, s.id, s.active);
                    }
                    std::thread::sleep(Duration::from_millis(100));
                }
                return;
            }
            "-h" | "--help" => {
                println!("Usage: cargosat [game.cue|game.iso] [--bios bios.bin] [--list-gamepads]");
                return;
            }
            _ => game = Some(PathBuf::from(a)),
        }
    }
    let mut data_dirs = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        if let Some(d) = exe.parent() {
            data_dirs.push(d.to_path_buf());
        }
    }
    if let Ok(cwd) = std::env::current_dir() {
        if !data_dirs.contains(&cwd) {
            data_dirs.push(cwd);
        }
    }
    let plat = Platform {
        config_dir: Config::default_dir(),
        data_dirs,
        touch: false,
        file_dialogs: true,
        initial_game: game,
        initial_bios: bios,
    };
    let event_loop = match EventLoop::new() {
        Ok(e) => e,
        Err(e) => {
            eprintln!("event loop: {e}");
            return;
        }
    };
    run(event_loop, plat);
}

#[cfg(target_os = "android")]
#[no_mangle]
fn android_main(app: winit::platform::android::activity::AndroidApp) {
    use winit::platform::android::EventLoopBuilderExtAndroid;
    let mut data_dirs: Vec<PathBuf> = Vec::new();
    if let Some(p) = app.external_data_path() {
        data_dirs.push(p);
    }
    for p in ["/storage/emulated/0/Saturn", "/sdcard/Saturn"] {
        let p = PathBuf::from(p);
        if !data_dirs.contains(&p) {
            data_dirs.push(p);
        }
    }
    let config_dir = app
        .internal_data_path()
        .or_else(|| app.external_data_path())
        .unwrap_or_else(|| PathBuf::from("/data/local/tmp/cargosat"));
    let plat = Platform { config_dir, data_dirs, touch: true, file_dialogs: false, initial_game: None, initial_bios: None };
    let event_loop = match EventLoop::builder().with_android_app(app).build() {
        Ok(e) => e,
        Err(_) => return,
    };
    run(event_loop, plat);
}
