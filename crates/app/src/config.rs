//! Persistent settings stored as a plain `key = value` text file.

use std::fs;
use std::path::{Path, PathBuf};

use cargosat_core::{ram_cart_for_product, BackupSize, CartKind, Deinterlace, Region, MAX_PLAYERS};

use crate::input::{self, Bindings, PadChoice};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RegionPref {
    Auto,
    Fixed(Region),
}

/// Extended RAM cartridge inserted when a game starts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CartPref {
    /// The extended RAM a game needs, if any.
    Auto,
    Ram4MB,
    Ram1MB,
    None,
}

impl CartPref {
    pub const ALL: [CartPref; 4] = [CartPref::Auto, CartPref::Ram4MB, CartPref::Ram1MB, CartPref::None];

    /// The slot always holds extended RAM: no backup cartridge.
    pub fn fixed_ram(self) -> bool {
        matches!(self, CartPref::Ram4MB | CartPref::Ram1MB)
    }

    fn to_config(self) -> &'static str {
        match self {
            CartPref::Auto => "auto",
            CartPref::Ram4MB => "ram4",
            CartPref::Ram1MB => "ram1",
            CartPref::None => "none",
        }
    }

    fn parse(v: &str) -> CartPref {
        match v.to_ascii_lowercase().as_str() {
            "ram4" | "4mb" => CartPref::Ram4MB,
            "ram1" | "1mb" => CartPref::Ram1MB,
            "none" | "backup" => CartPref::None,
            _ => CartPref::Auto,
        }
    }
}

pub const MAX_RECENT: usize = 8;

#[derive(Clone)]
pub struct Config {
    pub dir: PathBuf,
    pub bios: Option<PathBuf>,
    pub region: RegionPref,
    pub cart: CartPref,
    /// Backup memory cartridge, unless the slot holds extended RAM.
    pub backup_cart: Option<BackupSize>,
    pub last_dir: Option<PathBuf>,
    pub frameskip: bool,
    pub show_fps: bool,
    pub deinterlace: Deinterlace,
    pub volume: u32,
    /// None: follow the platform default (on for Android).
    pub touch_overlay: Option<bool>,
    pub recent: Vec<PathBuf>,
    /// Connected Saturn pads (1..=MAX_PLAYERS); more than 2 uses multitaps.
    pub players: usize,
    /// Gamepad assignment of each player (MAX_PLAYERS entries).
    pub pad_choice: Vec<PadChoice>,
    pub bindings: Bindings,
}

impl Config {
    #[cfg(not(target_os = "android"))]
    pub fn default_dir() -> PathBuf {
        #[cfg(windows)]
        {
            if let Some(a) = std::env::var_os("APPDATA") {
                return PathBuf::from(a).join("cargosat");
            }
        }
        if let Some(x) = std::env::var_os("XDG_CONFIG_HOME") {
            return PathBuf::from(x).join("cargosat");
        }
        if let Some(h) = std::env::var_os("HOME") {
            return PathBuf::from(h).join(".config").join("cargosat");
        }
        PathBuf::from(".")
    }

    pub fn path(&self) -> PathBuf {
        self.dir.join("config.txt")
    }

    pub fn backup_path(&self) -> PathBuf {
        self.dir.join("backup_ram.bin")
    }

    /// One file per capacity, so changing it never loses saves.
    pub fn backup_cart_path(&self, size: BackupSize) -> PathBuf {
        self.dir.join(format!("backup_cart_{}mbit.bin", size.mbit()))
    }

    /// Cartridge to insert for a game (`product` from the disc header, None
    /// when booting without a disc).
    pub fn cart_for(&self, product: Option<&str>) -> CartKind {
        let backup = self.backup_cart.map_or(CartKind::None, CartKind::Backup);
        match self.cart {
            CartPref::Auto => product.and_then(ram_cart_for_product).unwrap_or(backup),
            CartPref::Ram4MB => CartKind::Ram4MB,
            CartPref::Ram1MB => CartKind::Ram1MB,
            CartPref::None => backup,
        }
    }

    pub fn load(dir: PathBuf) -> Config {
        let mut c = Config {
            dir,
            bios: None,
            region: RegionPref::Auto,
            cart: CartPref::Auto,
            backup_cart: Some(BackupSize::Mbit32),
            last_dir: None,
            frameskip: true,
            show_fps: false,
            deinterlace: Deinterlace::default(),
            volume: 100,
            touch_overlay: None,
            recent: Vec::new(),
            players: 2,
            pad_choice: vec![PadChoice::Auto; MAX_PLAYERS],
            bindings: Bindings::defaults(),
        };
        let mut binding_entries = Vec::new();
        let (mut cart, mut legacy_cart) = (None, None);
        let text = fs::read_to_string(c.path()).unwrap_or_default();
        for line in text.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let Some((k, v)) = line.split_once('=') else { continue };
            let (k, v) = (k.trim().to_ascii_lowercase(), v.trim());
            match k.as_str() {
                "bios" if !v.is_empty() => c.bios = Some(PathBuf::from(v)),
                "region" => {
                    c.region = match v.to_ascii_lowercase().as_str() {
                        "jp" | "japan" => RegionPref::Fixed(Region::Japan),
                        "us" | "na" | "usa" => RegionPref::Fixed(Region::NorthAmerica),
                        "eu" | "pal" | "europe" => RegionPref::Fixed(Region::Europe),
                        _ => RegionPref::Auto,
                    }
                }
                "cartridge" => cart = Some(CartPref::parse(v)),
                "cart" => legacy_cart = Some(CartPref::parse(v)),
                "backup_cart_mbit" => {
                    c.backup_cart = match v.to_ascii_lowercase().as_str() {
                        "0" | "none" => None,
                        _ => Some(v.parse().ok().and_then(BackupSize::from_mbit).unwrap_or(BackupSize::Mbit32)),
                    }
                }
                "last_dir" if !v.is_empty() => c.last_dir = Some(PathBuf::from(v)),
                "frameskip" => c.frameskip = parse_bool(v, true),
                "show_fps" => c.show_fps = parse_bool(v, false),
                "deinterlace" => {
                    c.deinterlace = match v.to_ascii_lowercase().as_str() {
                        "weave" => Deinterlace::Weave,
                        "bob" => Deinterlace::Bob,
                        "blend" => Deinterlace::Blend,
                        _ => Deinterlace::Adaptive,
                    }
                }
                "volume" => c.volume = v.parse().unwrap_or(100).min(100),
                "touch_overlay" => c.touch_overlay = Some(parse_bool(v, true)),
                "recent" if !v.is_empty() && c.recent.len() < MAX_RECENT => c.recent.push(PathBuf::from(v)),
                "players" => c.players = v.parse().unwrap_or(2).clamp(1, MAX_PLAYERS),
                _ if k.starts_with("key_") => binding_entries.push((k.clone(), v.to_string())),
                _ => match input::player_key(&k) {
                    Some((p, "gamepad")) => c.pad_choice[p] = PadChoice::parse(v),
                    Some(_) => binding_entries.push((k.clone(), v.to_string())),
                    None => {}
                },
            }
        }
        c.bindings = Bindings::from_entries(&binding_entries);
        // Older versions always wrote "cart = ram4", their default.
        c.cart = cart.or(legacy_cart.filter(|p| *p != CartPref::Ram4MB)).unwrap_or(CartPref::Auto);
        c
    }

    pub fn add_recent(&mut self, p: &Path) {
        self.recent.retain(|r| r != p);
        self.recent.insert(0, p.to_path_buf());
        self.recent.truncate(MAX_RECENT);
    }

    pub fn save(&self) {
        let region = match self.region {
            RegionPref::Auto => "auto",
            RegionPref::Fixed(Region::Japan) => "jp",
            RegionPref::Fixed(Region::NorthAmerica) => "us",
            RegionPref::Fixed(Region::Europe) => "eu",
        };
        let p = |o: &Option<PathBuf>| o.as_ref().map(|p| p.display().to_string()).unwrap_or_default();
        let mut s = String::new();
        s += "# CargoSat settings\n";
        s += &format!("bios = {}\n", p(&self.bios));
        s += "# region: auto, jp, us, eu\n";
        s += &format!("region = {region}\n");
        s += "# extended RAM cartridge: auto (when the game needs it), ram4, ram1, none\n";
        s += &format!("cartridge = {}\n", self.cart.to_config());
        s += "# backup memory cartridge capacity in Mbit, used when the slot holds no RAM: none, 4, 8, 16, 32\n";
        s += &format!("backup_cart_mbit = {}\n", self.backup_cart.map_or("none".to_string(), |b| b.mbit().to_string()));
        s += &format!("frameskip = {}\n", self.frameskip);
        s += &format!("show_fps = {}\n", self.show_fps);
        s += "# deinterlace (448/480/512-line modes): adaptive, blend, bob, weave\n";
        let deinterlace = match self.deinterlace {
            Deinterlace::Adaptive => "adaptive",
            Deinterlace::Weave => "weave",
            Deinterlace::Bob => "bob",
            Deinterlace::Blend => "blend",
        };
        s += &format!("deinterlace = {deinterlace}\n");
        s += &format!("volume = {}\n", self.volume);
        s += &format!("last_dir = {}\n", p(&self.last_dir));
        if let Some(t) = self.touch_overlay {
            s += &format!("touch_overlay = {t}\n");
        }
        for r in &self.recent {
            s += &format!("recent = {}\n", r.display());
        }
        s += "# players: 1 to 12 (3 to 7 use a 6Player multitap on port 2, 8 to 12 one on each port)\n";
        s += &format!("players = {}\n", self.players);
        s += "# Gamepad of each player: p<player>_gamepad = auto, none or the gamepad name\n";
        let defaults = Bindings::defaults();
        let customized = (0..MAX_PLAYERS)
            .rev()
            .find(|&p| self.pad_choice[p] != PadChoice::Auto || !self.bindings.same_player(&defaults, p))
            .map_or(0, |p| p + 1);
        let saved = self.players.max(2).max(customized);
        for (p, c) in self.pad_choice.iter().enumerate().take(saved) {
            s += &format!("p{}_gamepad = {}\n", p + 1, c.to_config());
        }
        s += "# Controller bindings: p<player>_<key|pad>_<button> = name[,name...]\n";
        s += "# buttons: up down left right start a b c x y z l r\n";
        for (k, v) in self.bindings.entries(saved) {
            s += &format!("{k} = {v}\n");
        }
        let _ = fs::create_dir_all(&self.dir);
        let _ = fs::write(self.path(), s);
    }
}

fn parse_bool(v: &str, default: bool) -> bool {
    match v.to_ascii_lowercase().as_str() {
        "1" | "true" | "yes" | "on" | "oui" => true,
        "0" | "false" | "no" | "off" | "non" => false,
        _ => default,
    }
}

/// File names commonly used for Saturn BIOS dumps.
const BIOS_NAMES: &[&str] = &[
    "sega_101.bin",
    "sega_100.bin",
    "mpr-17933.bin",
    "sega1003.bin",
    "saturn_bios.bin",
    "bios.bin",
];

pub fn is_bios_image(path: &Path) -> bool {
    fs::metadata(path).map(|m| m.len() == 0x80000).unwrap_or(false)
}

/// Look for a 512 KB BIOS image in the usual places.
pub fn find_bios(dirs: &[PathBuf]) -> Option<PathBuf> {
    for d in dirs {
        for n in BIOS_NAMES {
            let p = d.join(n);
            if is_bios_image(&p) {
                return Some(p);
            }
        }
    }
    for d in dirs {
        let Ok(rd) = fs::read_dir(d) else { continue };
        for e in rd.flatten() {
            let p = e.path();
            let ext = p.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
            let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("").to_ascii_lowercase();
            let named = name.contains("bios") || name.contains("sega_10") || name.contains("mpr-17933");
            if (ext == "bin" || ext == "rom") && named && is_bios_image(&p) {
                return Some(p);
            }
        }
    }
    None
}

pub fn is_disc_image(path: &Path) -> bool {
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    matches!(ext.as_str(), "cue" | "iso" | "bin" | "img")
}

/// Disc images in `dir`, skipping .bin tracks referenced by a .cue.
pub fn list_games(dir: &Path) -> Vec<PathBuf> {
    let Ok(rd) = fs::read_dir(dir) else { return Vec::new() };
    let mut files: Vec<PathBuf> = rd.flatten().map(|e| e.path()).filter(|p| p.is_file() && is_disc_image(p)).collect();
    let mut referenced = Vec::new();
    for f in &files {
        if f.extension().and_then(|e| e.to_str()).map(|e| e.eq_ignore_ascii_case("cue")).unwrap_or(false) {
            if let Ok(t) = fs::read_to_string(f) {
                for l in t.lines() {
                    let l = l.trim();
                    if l.len() > 4 && l[..4].eq_ignore_ascii_case("FILE") {
                        if let (Some(a), Some(b)) = (l.find('"'), l.rfind('"')) {
                            if b > a {
                                referenced.push(l[a + 1..b].to_ascii_lowercase());
                            }
                        }
                    }
                }
            }
        }
    }
    files.retain(|f| {
        let n = f.file_name().and_then(|n| n.to_str()).unwrap_or("").to_ascii_lowercase();
        !referenced.contains(&n) && !is_bios_image(f)
    });
    files.sort();
    files
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum EntryKind {
    Dir,
    Disc,
    Bios,
}

/// Contents of `dir` for the file browser: folders first, then disc images
/// and BIOS-sized files.
pub fn browse(dir: &Path) -> Vec<(PathBuf, EntryKind)> {
    let mut dirs: Vec<PathBuf> = match fs::read_dir(dir) {
        Ok(rd) => rd
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.is_dir() && !p.file_name().and_then(|n| n.to_str()).unwrap_or(".").starts_with('.'))
            .collect(),
        Err(_) => Vec::new(),
    };
    dirs.sort_by_key(|p| p.file_name().map(|n| n.to_string_lossy().to_lowercase()));
    let mut out: Vec<(PathBuf, EntryKind)> = dirs.into_iter().map(|d| (d, EntryKind::Dir)).collect();
    if let Ok(rd) = fs::read_dir(dir) {
        let mut bios: Vec<PathBuf> = rd
            .flatten()
            .map(|e| e.path())
            .filter(|p| {
                let ext = p.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
                (ext == "bin" || ext == "rom") && is_bios_image(p)
            })
            .collect();
        bios.sort();
        out.extend(list_games(dir).into_iter().map(|g| (g, EntryKind::Disc)));
        out.extend(bios.into_iter().map(|b| (b, EntryKind::Bios)));
    }
    out
}

/// Root locations for the browser (drive letters on Windows).
pub fn roots() -> Vec<PathBuf> {
    #[cfg(windows)]
    {
        (b'A'..=b'Z').map(|c| PathBuf::from(format!("{}:\\", c as char))).filter(|p| p.exists()).collect()
    }
    #[cfg(not(windows))]
    {
        let mut v = vec![PathBuf::from("/")];
        if let Some(h) = std::env::var_os("HOME") {
            v.insert(0, PathBuf::from(h));
        }
        for p in ["/storage/emulated/0", "/sdcard", "/media", "/mnt"] {
            let p = PathBuf::from(p);
            if p.is_dir() {
                v.push(p);
            }
        }
        v
    }
}
