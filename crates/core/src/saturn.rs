//! Whole-system emulation: scheduler and public API.

use std::path::Path;

use crate::bus::{backup_is_formatted, formatted_backup, Bus, BACKUP_SIZE};
use crate::cart::{Cart, CartKind};
use crate::disc::{Disc, DiscError, RAW_SECTOR};
use crate::scu;
use crate::sh2::Sh2;
use crate::smpc::{Region, SmpcAction};

/// CPU slice length in SH-2 cycles: bounds the latency between both SH-2s
/// and the other devices.
const SLICE: i64 = 64;
const CD_CLOCK_HZ: i64 = crate::cdblock::CD_CLOCK_HZ as i64;
const AUDIO_HZ: i64 = crate::scsp::SAMPLE_RATE as i64;

pub struct Saturn {
    pub msh2: Sh2,
    pub ssh2: Sh2,
    pub bus: Bus,
    slave_running: bool,
    region: Region,
    /// Global SH-2 cycle counter.
    now: i64,
    cd_acc: i64,
    audio_acc: i64,
    frame: u64,
    /// When set, `run_frame` emulates without drawing (frame skipping).
    pub skip_render: bool,
    /// Print SMPC actions and SH-2 exceptions to stderr (debugging).
    pub trace: bool,
    scratch_line: Vec<u16>,
}

/// Information read from the disc header (first data sector).
#[derive(Clone, Debug, Default)]
pub struct DiscInfo {
    pub product: String,
    pub title: String,
    pub areas: String,
}

impl Saturn {
    /// Create a system with the given BIOS image (512 KB).
    pub fn new(bios: Vec<u8>, region: Region) -> Self {
        let bus = Bus::new(bios, region);
        let mut s = Saturn {
            msh2: Sh2::new(true),
            ssh2: Sh2::new(false),
            bus,
            slave_running: false,
            region,
            now: 0,
            cd_acc: 0,
            audio_acc: 0,
            frame: 0,
            skip_render: false,
            trace: false,
            scratch_line: vec![0; 512],
        };
        s.reset();
        s
    }

    pub fn region(&self) -> Region {
        self.region
    }

    pub fn set_region(&mut self, region: Region) {
        self.region = region;
        self.bus.smpc.region = region;
        self.bus.vdp2.set_pal(region.is_pal());
    }

    pub fn set_cart(&mut self, kind: CartKind) {
        self.bus.cart = Cart::new(kind);
    }

    /// Hard reset (power cycle), keeping the disc, cartridge and backup RAM.
    pub fn reset(&mut self) {
        let b = &mut self.bus;
        b.wram_low.fill(0);
        b.wram_high.fill(0);
        b.scu.reset();
        b.smpc.reset();
        b.vdp1.reset();
        b.vdp2.reset(self.region.is_pal());
        b.scsp.reset();
        b.cdb.reset();
        b.slave_irl = 0;
        b.minit = false;
        b.sinit = false;
        self.msh2 = Sh2::new(true);
        self.ssh2 = Sh2::new(false);
        self.msh2.reset(&mut self.bus);
        self.slave_running = false;
        self.now = 0;
    }

    fn system_reset(&mut self) {
        let b = &mut self.bus;
        b.scu.reset();
        b.vdp1.reset();
        b.vdp2.reset(self.region.is_pal());
        b.scsp.reset();
        self.slave_running = false;
    }

    /// Insert a disc image (.cue/.iso/.bin). Returns header info.
    pub fn load_disc(&mut self, path: &Path) -> Result<DiscInfo, DiscError> {
        let mut disc = Disc::open(path)?;
        let info = read_disc_info(&mut disc);
        self.bus.cdb.set_disc(Some(disc));
        Ok(info)
    }

    pub fn eject_disc(&mut self) {
        self.bus.cdb.set_disc(None);
    }

    pub fn has_disc(&self) -> bool {
        self.bus.cdb.has_disc()
    }

    /// Number of connected pads (1..=12); beyond 2, 6Player multitaps are
    /// plugged in (see `Smpc::set_players`).
    pub fn set_players(&mut self, n: usize) {
        self.bus.smpc.set_players(n);
    }

    /// Set the button state of the pad of `player` (0-based), see `smpc::button`.
    pub fn set_pad(&mut self, player: usize, buttons: u16) {
        self.bus.smpc.set_pad(player, buttons);
    }

    pub fn backup_ram(&self) -> &[u8] {
        &self.bus.backup
    }

    /// Load a saved backup RAM image; an unformatted image is replaced by an empty formatted one.
    pub fn load_backup_ram(&mut self, data: &[u8]) {
        if backup_is_formatted(data) {
            let n = data.len().min(BACKUP_SIZE);
            self.bus.backup[..n].copy_from_slice(&data[..n]);
        } else {
            self.bus.backup = formatted_backup();
        }
        self.bus.backup_dirty = false;
    }

    /// True (once) when backup RAM changed since the last call.
    pub fn take_backup_dirty(&mut self) -> bool {
        std::mem::take(&mut self.bus.backup_dirty)
    }

    /// Memory of the backup cartridge (empty when another cartridge is inserted).
    pub fn cart_backup(&self) -> &[u8] {
        self.bus.cart.backup()
    }

    /// Load a saved backup cartridge image; an image of another capacity or
    /// unformatted is replaced by an empty formatted one.
    pub fn load_cart_backup(&mut self, data: &[u8]) {
        self.bus.cart.load_backup(data);
    }

    /// True (once) when the backup cartridge changed since the last call.
    pub fn take_cart_backup_dirty(&mut self) -> bool {
        self.bus.cart.take_dirty()
    }

    /// Displayed image: (pixels 0x00RRGGBB, width, height, row stride).
    pub fn framebuffer(&self) -> (&[u32], usize, usize, usize) {
        let v = &self.bus.vdp2;
        (&v.framebuffer, v.fb_width.max(1), v.fb_height.max(1), crate::vdp2::MAX_W)
    }

    /// Move generated audio (interleaved stereo i16, 44100 Hz) into `out`.
    pub fn drain_audio(&mut self, out: &mut Vec<i16>) {
        out.append(&mut self.bus.scsp.out);
    }

    pub fn sh2_clock_hz(&self) -> i64 {
        let hires = self.bus.vdp2.clock_352();
        match (self.region.is_pal(), hires) {
            (false, false) => 26_846_587,
            (false, true) => 28_636_360,
            (true, false) => 26_687_500,
            (true, true) => 28_437_500,
        }
    }

    pub fn frame_rate(&self) -> f64 {
        let lines = self.bus.vdp2.total_lines() as f64;
        self.sh2_clock_hz() as f64 / (self.line_cycles() as f64 * lines)
    }

    fn line_cycles(&self) -> i64 {
        if self.bus.vdp2.clock_352() {
            1820
        } else {
            1708
        }
    }

    pub fn frame_count(&self) -> u64 {
        self.frame
    }

    /// Emulate one complete video frame.
    pub fn run_frame(&mut self) {
        self.frame += 1;
        let total = self.bus.vdp2.total_lines();
        // VBlank-OUT
        {
            let v = &mut self.bus.vdp2;
            v.vblank = false;
            if v.interlace_mode() >= 2 {
                v.odd = !v.odd;
            } else {
                v.odd = true;
            }
            v.begin_frame();
        }
        self.bus.scu.vblank_out();
        self.bus.service_scu_dma();

        for line in 0..total {
            let lc = self.line_cycles();
            let vres = self.bus.vdp2.vres();
            self.bus.vdp2.line = line;
            self.bus.vdp2.hblank = false;
            let active = lc * 3 / 4;
            self.run_cycles(active);

            // HBlank-IN
            self.bus.vdp2.hblank = true;
            self.bus.vdp1.hblank_in();
            if line < vres {
                self.render_line(line);
            }
            if line == 0 {
                self.bus.vdp1.frame_start();
            }
            self.bus.scu.hblank_in();
            self.bus.service_scu_dma();
            if self.bus.slave_irl < 2 {
                self.bus.slave_irl = 2;
                self.bus.slave_vec = 0x41;
            }
            self.run_cycles(lc - active);

            // Once per frame: a taller display mode set during VBlank must not start a second one.
            if line + 1 == vres && !self.bus.vdp2.vblank {
                // VBlank-IN
                self.bus.vdp2.vblank = true;
                self.bus.smpc.vblank_in();
                self.bus.scu.vblank_in();
                self.bus.vdp1.vblank_in();
                self.bus.service_scu_dma();
                self.bus.slave_irl = 6;
                self.bus.slave_vec = 0x43;
            }
        }
    }

    fn render_line(&mut self, line: u32) {
        let b = &mut self.bus;
        if self.skip_render {
            // VDP1 display-time framebuffer erase must still advance.
            b.vdp1.display_line(line, &mut self.scratch_line);
            return;
        }
        // In double-density interlace, `render_line` itself places the field line.
        b.vdp2.render_line(line, &mut b.vdp1);
    }

    fn run_cycles(&mut self, cycles: i64) {
        let end = self.now + cycles;
        while self.now < end {
            let step = SLICE.min(end - self.now);
            let target = self.now + step;
            self.msh2.run(&mut self.bus, target);
            if self.slave_running {
                self.ssh2.run(&mut self.bus, target);
            } else {
                self.ssh2.cycles = target;
            }
            self.now = target;
            self.tick_devices(step);
        }
    }

    fn tick_devices(&mut self, step: i64) {
        let clock = self.sh2_clock_hz();
        let b = &mut self.bus;

        if b.minit {
            b.minit = false;
            self.msh2.trigger_frt_input_capture();
        }
        if b.sinit {
            b.sinit = false;
            self.ssh2.trigger_frt_input_capture();
        }

        // SMPC
        b.smpc.run(step);
        if b.smpc.take_irq() {
            b.scu.pulse_int(scu::INT_SMPC);
        }
        if !b.smpc.actions.is_empty() {
            let actions = std::mem::take(&mut b.smpc.actions);
            for a in actions {
                self.smpc_action(a);
            }
        }
        let b = &mut self.bus;

        // CD block
        b.cdb_clock_step(step, clock, &mut self.cd_acc);
        b.scu.set_int(scu::INT_ABUS_CD, b.cdb.irq_out);

        // Sound
        self.audio_acc += step * AUDIO_HZ;
        while self.audio_acc >= clock {
            self.audio_acc -= clock;
            let cd = b.cdb.cdda_sample();
            b.scsp.step_sample(cd);
        }
        b.scu.set_int(scu::INT_SOUND_REQ, b.scsp.scu_irq());

        // VDP1 draw end
        b.vdp1.tick(step as u32);
        if b.vdp1.draw_end_irq {
            b.vdp1.draw_end_irq = false;
            b.scu.pulse_int(scu::INT_SPRITE_END);
        }

        // SCU timers already advanced on HBlank; DMA + DSP
        b.service_scu_dma();
        b.run_dsp(step as i32);
    }

    fn smpc_action(&mut self, a: SmpcAction) {
        if self.trace {
            eprintln!("SMPC {a:?} (msh2 pc={:08X} pr={:08X})", self.msh2.pc, self.msh2.pr);
        }
        match a {
            SmpcAction::SlaveOn => {
                self.ssh2 = Sh2::new(false);
                self.ssh2.reset(&mut self.bus);
                self.ssh2.cycles = self.now;
                self.slave_running = true;
            }
            SmpcAction::SlaveOff => self.slave_running = false,
            SmpcAction::SoundOn => self.bus.scsp.set_cpu_enabled(true),
            SmpcAction::SoundOff => self.bus.scsp.set_cpu_enabled(false),
            SmpcAction::CdOn | SmpcAction::CdOff => {}
            SmpcAction::SystemReset => self.system_reset(),
            SmpcAction::ClockChange { .. } => {
                // The new dot clock is selected by the VDP2 HRES setting the BIOS writes next.
                self.bus.vdp2.reset(self.region.is_pal());
                self.bus.vdp1.reset();
                self.bus.scu.reset();
                self.bus.scsp.set_cpu_enabled(false);
                self.slave_running = false;
            }
            SmpcAction::Nmi => {
                self.msh2.set_nmi(false);
                self.msh2.set_nmi(true);
                self.msh2.nmi_pending = true;
            }
        }
    }
}

impl Bus {
    fn cdb_clock_step(&mut self, step: i64, clock: i64, acc: &mut i64) {
        *acc += step * CD_CLOCK_HZ;
        let clocks = *acc / clock;
        *acc -= clocks * clock;
        if clocks > 0 {
            self.cdb.run(clocks);
        }
    }
}

fn read_disc_info(disc: &mut Disc) -> DiscInfo {
    let mut raw = [0u8; RAW_SECTOR];
    if !disc.read_raw(150, &mut raw) {
        return DiscInfo::default();
    }
    let ud = &raw[16..16 + 256];
    let text = |r: std::ops::Range<usize>| String::from_utf8_lossy(&ud[r]).trim().to_string();
    if &ud[0..15] != b"SEGA SEGASATURN" {
        return DiscInfo::default();
    }
    DiscInfo { product: text(0x20..0x2A), areas: text(0x40..0x50), title: text(0x60..0xD0) }
}

/// Pick a console region compatible with a disc's area symbols.
pub fn region_for_areas(areas: &str, preferred: Region) -> Region {
    let has = |c: char| areas.contains(c);
    let ok = match preferred {
        Region::Japan => has('J'),
        Region::NorthAmerica => has('U'),
        Region::Europe => has('E'),
    };
    if ok || areas.is_empty() {
        preferred
    } else if has('U') {
        Region::NorthAmerica
    } else if has('J') {
        Region::Japan
    } else if has('E') {
        Region::Europe
    } else {
        preferred
    }
}
