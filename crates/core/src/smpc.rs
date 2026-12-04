//! SMPC (System Manager & Peripheral Control): system commands, INTBACK,
//! real-time clock and controller ports (high-level emulation).

pub mod button {
    pub const UP: u16 = 1 << 0;
    pub const DOWN: u16 = 1 << 1;
    pub const LEFT: u16 = 1 << 2;
    pub const RIGHT: u16 = 1 << 3;
    pub const START: u16 = 1 << 4;
    pub const A: u16 = 1 << 5;
    pub const B: u16 = 1 << 6;
    pub const C: u16 = 1 << 7;
    pub const X: u16 = 1 << 8;
    pub const Y: u16 = 1 << 9;
    pub const Z: u16 = 1 << 10;
    pub const L: u16 = 1 << 11;
    pub const R: u16 = 1 << 12;
}

/// Players supported with a 6Player multitap on each port.
pub const MAX_PLAYERS: usize = 12;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SmpcAction {
    SlaveOn,
    SlaveOff,
    SoundOn,
    SoundOff,
    CdOn,
    CdOff,
    SystemReset,
    ClockChange { hires: bool },
    Nmi,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Region {
    Japan,
    NorthAmerica,
    Europe,
}

impl Region {
    pub fn area_code(self) -> u8 {
        match self {
            Region::Japan => 0x1,
            Region::NorthAmerica => 0x4,
            Region::Europe => 0xC,
        }
    }
    pub fn is_pal(self) -> bool {
        matches!(self, Region::Europe)
    }
}

pub struct Smpc {
    ireg: [u8; 7],
    comreg: u8,
    oreg: [u8; 32],
    sr: u8,
    sf: bool,
    pdr: [u8; 2],
    ddr: [u8; 2],
    iosel: u8,
    exle: u8,
    /// Remaining SH-2 cycles before the current command completes.
    busy_cycles: i64,
    executing: Option<u8>,
    intback_wait_continue: bool,
    intback_periph_pending: bool,
    next_cont_bit: bool,
    pub actions: Vec<SmpcAction>,
    pub irq: bool,
    /// Buttons of the pads on each port; index 0 is the pad plugged directly
    /// or the first multitap connector.
    pads: [[u16; 6]; 2],
    /// Pads behind a 6Player multitap on each port; 0 means a single pad
    /// plugged directly.
    multitap: [u8; 2],
    /// Peripheral data not yet transferred (reports longer than the 32 OREGs).
    periph_queue: Vec<u8>,
    periph_first: bool,
    pub region: Region,
    save_mem: [u8; 4],
    reset_nmi_enable: bool,
    rtc_offset_secs: i64,
    pub slave_on: bool,
    pub sound_on: bool,
    pub cd_on: bool,
    pub hires_clock: bool,
    /// Print commands and INTBACK events to stderr (debugging).
    pub trace: bool,
}

impl Smpc {
    pub fn new(region: Region) -> Self {
        Smpc {
            ireg: [0; 7],
            comreg: 0,
            oreg: [0; 32],
            sr: 0,
            sf: false,
            pdr: [0x7F; 2],
            ddr: [0; 2],
            iosel: 0,
            exle: 0,
            busy_cycles: 0,
            executing: None,
            intback_wait_continue: false,
            intback_periph_pending: false,
            next_cont_bit: true,
            actions: Vec::new(),
            irq: false,
            pads: [[0; 6]; 2],
            multitap: [0; 2],
            periph_queue: Vec::new(),
            periph_first: true,
            region,
            save_mem: [0; 4],
            reset_nmi_enable: false,
            rtc_offset_secs: 0,
            slave_on: false,
            sound_on: false,
            cd_on: true,
            hires_clock: false,
            trace: false,
        }
    }

    pub fn reset(&mut self) {
        self.ireg = [0; 7];
        self.oreg = [0; 32];
        self.sr = 0;
        self.sf = false;
        self.busy_cycles = 0;
        self.executing = None;
        self.intback_wait_continue = false;
        self.intback_periph_pending = false;
        self.periph_queue.clear();
        self.slave_on = false;
        self.sound_on = false;
        self.iosel = 0;
        self.ddr = [0; 2];
    }

    /// Connect `n` pads (1..=12): players 1 and 2 on the console ports, a
    /// multitap on port 2 for 3 to 7 players, multitaps on both ports beyond.
    pub fn set_players(&mut self, n: usize) {
        let n = n.clamp(1, MAX_PLAYERS);
        self.multitap = match n {
            0..=2 => [0, 0],
            3..=7 => [0, (n - 1) as u8],
            _ => [6, (n - 6) as u8],
        };
    }

    /// Port and connector of `player` for the current layout.
    fn slot(&self, player: usize) -> Option<(usize, usize)> {
        let first = self.multitap[0].max(1) as usize;
        let second = self.multitap[1].max(1) as usize;
        if player < first {
            Some((0, player))
        } else if player < first + second {
            Some((1, player - first))
        } else {
            None
        }
    }

    pub fn set_pad(&mut self, player: usize, buttons: u16) {
        if let Some((port, sub)) = self.slot(player) {
            self.pads[port][sub] = buttons;
        }
    }

    pub fn read(&mut self, a: u32) -> u8 {
        let r = (a & 0x7F) | 1;
        match r {
            0x01..=0x0D => self.ireg[(r >> 1) as usize],
            0x21..=0x5F => self.oreg[((r - 0x21) >> 1) as usize],
            0x61 => self.sr,
            0x63 => self.sf as u8,
            0x75 => self.read_port(0),
            0x77 => self.read_port(1),
            _ => 0xFF,
        }
    }

    pub fn write(&mut self, a: u32, v: u8) {
        let r = (a & 0x7F) | 1;
        match r {
            0x01..=0x0D => {
                let i = (r >> 1) as usize;
                self.ireg[i] = v;
                if i == 0 && self.trace {
                    eprintln!("SMPC IREG0={v:02X} wait_continue={} sf={}", self.intback_wait_continue, self.sf);
                }
                if i == 0 && self.intback_wait_continue {
                    if v & 0x40 != 0 {
                        // Break
                        self.intback_wait_continue = false;
                        self.periph_queue.clear();
                        self.sr &= !0x20;
                        self.sf = false;
                    } else if (v & 0x80 != 0) == self.next_cont_bit {
                        self.next_cont_bit = !self.next_cont_bit;
                        self.intback_wait_continue = false;
                        self.intback_periph_pending = true;
                        self.sf = true;
                        self.busy_cycles = 2000;
                        self.executing = Some(0x10);
                    }
                }
            }
            0x1F => {
                self.comreg = v;
                self.start_command(v);
            }
            0x63 => self.sf = true,
            0x75 => self.pdr[0] = v & 0x7F,
            0x77 => self.pdr[1] = v & 0x7F,
            0x79 => self.ddr[0] = v & 0x7F,
            0x7B => self.ddr[1] = v & 0x7F,
            0x7D => self.iosel = v & 3,
            0x7F => self.exle = v & 3,
            _ => {}
        }
    }

    fn start_command(&mut self, cmd: u8) {
        if self.trace {
            eprintln!("SMPC command {cmd:02X} ireg={:02X?} busy={:?}", self.ireg, self.executing);
        }
        self.sf = true;
        self.intback_wait_continue = false;
        self.executing = Some(cmd);
        self.busy_cycles = match cmd {
            0x10 => {
                self.next_cont_bit = true;
                self.intback_periph_pending = false;
                self.periph_queue.clear();
                3000
            }
            0x0E | 0x0F | 0x0D => 30000,
            _ => 1500,
        };
    }

    /// Advance the SMPC by `cycles` SH-2 cycles.
    pub fn run(&mut self, cycles: i64) {
        if self.executing.is_none() {
            return;
        }
        self.busy_cycles -= cycles;
        if self.busy_cycles > 0 {
            return;
        }
        let cmd = self.executing.take().unwrap();
        self.execute(cmd);
    }

    fn execute(&mut self, cmd: u8) {
        let mut done = true;
        match cmd {
            // MSHON: the master SH-2 is always running; real hardware does nothing visible.
            0x00 => {}
            0x02 => {
                self.slave_on = true;
                self.actions.push(SmpcAction::SlaveOn);
            }
            0x03 => {
                self.slave_on = false;
                self.actions.push(SmpcAction::SlaveOff);
            }
            0x06 => {
                self.sound_on = true;
                self.actions.push(SmpcAction::SoundOn);
            }
            0x07 => {
                self.sound_on = false;
                self.actions.push(SmpcAction::SoundOff);
            }
            0x08 => {
                self.cd_on = true;
                self.actions.push(SmpcAction::CdOn);
            }
            0x09 => {
                self.cd_on = false;
                self.actions.push(SmpcAction::CdOff);
            }
            0x0D => self.actions.push(SmpcAction::SystemReset),
            0x0E | 0x0F => {
                self.hires_clock = cmd == 0x0E;
                self.slave_on = false;
                self.actions.push(SmpcAction::ClockChange { hires: self.hires_clock });
                self.actions.push(SmpcAction::Nmi);
            }
            0x10 => done = self.intback(),
            0x16 => {
                // SETTIME
                if let Some(secs) = rtc_from_bcd(&self.ireg) {
                    self.rtc_offset_secs = secs - host_time_secs();
                }
            }
            0x17 => self.save_mem.copy_from_slice(&self.ireg[0..4]),
            0x18 => self.actions.push(SmpcAction::Nmi),
            0x19 => self.reset_nmi_enable = true,
            0x1A => self.reset_nmi_enable = false,
            _ => {}
        }
        if cmd != 0x10 {
            self.oreg[31] = cmd;
        }
        if done {
            self.sf = false;
        }
    }

    /// Returns true when the command is finished (SF can be cleared).
    fn intback(&mut self) -> bool {
        if self.intback_periph_pending {
            self.intback_periph_pending = false;
            self.write_peripheral_data();
            self.irq = true;
            return true;
        }
        let want_status = self.ireg[0] & 0x0F != 0;
        let want_periph = self.ireg[1] & 0x08 != 0;
        if want_status {
            let t = host_time_secs() + self.rtc_offset_secs;
            let rtc = rtc_to_bcd(t);
            self.oreg[0] = 0x80 | ((!self.reset_nmi_enable as u8) << 6);
            self.oreg[1..8].copy_from_slice(&rtc);
            self.oreg[8] = 0;
            self.oreg[9] = self.region.area_code();
            self.oreg[10] = 0x24
                | ((self.hires_clock as u8) << 6)
                | ((self.slave_on as u8) << 4)
                | (1 << 3)
                | (1 << 1)
                | self.sound_on as u8;
            self.oreg[11] = ((self.cd_on as u8) << 6) | (1 << 1);
            self.oreg[12..16].copy_from_slice(&self.save_mem);
            self.sr = (self.sr & !0x80) | 0x0F;
            if want_periph {
                self.sr |= 0x20;
                self.intback_wait_continue = true;
            } else {
                self.sr &= !0x20;
            }
            self.irq = true;
            // SF drops after the status report even when peripheral data follows: the game
            // requests it with IREG0 "continue", or it is cancelled at VBlank-IN.
            true
        } else if want_periph {
            self.write_peripheral_data();
            self.irq = true;
            true
        } else {
            true
        }
    }

    /// Full peripheral report of both ports, as the SMPC lays it out in the OREGs.
    fn peripheral_report(&self) -> Vec<u8> {
        let mut out = Vec::new();
        for port in 0..2 {
            let mode = (self.ireg[1] >> (4 + port * 2)) & 3;
            if mode & 2 != 0 {
                continue;
            }
            match self.multitap[port] {
                0 => {
                    out.push(0xF1);
                    out.extend(pad_report(self.pads[port][0]));
                }
                n => {
                    // 6Player: multitap ID 1 with 6 connectors, 0xFF for an empty one.
                    out.push(0x16);
                    for sub in 0..6 {
                        if sub < n as usize {
                            out.extend(pad_report(self.pads[port][sub]));
                        } else {
                            out.push(0xFF);
                        }
                    }
                }
            }
        }
        out
    }

    /// Transfer the next 32 bytes of peripheral data; SR.PDE asks the game to
    /// continue when more remains.
    fn write_peripheral_data(&mut self) {
        if self.periph_queue.is_empty() {
            self.periph_queue = self.peripheral_report();
            self.periph_first = true;
        }
        self.oreg = [0; 32];
        let n = self.periph_queue.len().min(32);
        for (o, b) in self.oreg.iter_mut().zip(self.periph_queue.drain(..n)) {
            *o = b;
        }
        let modes = (self.ireg[1] >> 4) & 0xF;
        let more = !self.periph_queue.is_empty();
        self.sr = 0x80 | ((self.periph_first as u8) << 6) | ((more as u8) << 5) | modes;
        self.periph_first = false;
        self.intback_wait_continue = more;
    }

    fn read_port(&self, port: usize) -> u8 {
        let p = self.pads[port][0];
        let out = self.pdr[port];
        let ddr = self.ddr[port];
        let th = if ddr & 0x40 != 0 { out & 0x40 != 0 } else { true };
        let tr = if ddr & 0x20 != 0 { out & 0x20 != 0 } else { true };
        // Buttons are active low; the TH=TR=1 nibble is L,1,0,0 (digital pad ID).
        let low: u8 = match (th, tr) {
            (true, true) => (!bit(p, button::L, 3) & 0x8) | 0x4,
            (false, true) => !(bit(p, button::RIGHT, 3) | bit(p, button::LEFT, 2) | bit(p, button::DOWN, 1) | bit(p, button::UP, 0)) & 0xF,
            (true, false) => !(bit(p, button::START, 3) | bit(p, button::A, 2) | bit(p, button::C, 1) | bit(p, button::B, 0)) & 0xF,
            (false, false) => !(bit(p, button::R, 3) | bit(p, button::X, 2) | bit(p, button::Y, 1) | bit(p, button::Z, 0)) & 0xF,
        };
        let inputs = 0x70 | low;
        ((out & ddr) | (inputs & !ddr)) & 0x7F
    }

    /// VBlank-IN cancels an INTBACK still waiting for its continue request.
    pub fn vblank_in(&mut self) {
        if self.intback_wait_continue {
            if self.trace {
                eprintln!("SMPC INTBACK cancelled at VBlank-IN");
            }
            self.intback_wait_continue = false;
            self.periph_queue.clear();
            self.sr &= !0x20;
            self.sf = false;
        }
    }

    pub fn take_irq(&mut self) -> bool {
        std::mem::take(&mut self.irq)
    }
}

#[inline]
fn bit(p: u16, mask: u16, pos: u8) -> u8 {
    ((p & mask != 0) as u8) << pos
}

/// Digital pad report: ID 0 with 2 data bytes, buttons active low.
fn pad_report(p: u16) -> [u8; 3] {
    let b1 = !(bit(p, button::RIGHT, 7)
        | bit(p, button::LEFT, 6)
        | bit(p, button::DOWN, 5)
        | bit(p, button::UP, 4)
        | bit(p, button::START, 3)
        | bit(p, button::A, 2)
        | bit(p, button::C, 1)
        | bit(p, button::B, 0));
    let b2 = !(bit(p, button::R, 7) | bit(p, button::X, 6) | bit(p, button::Y, 5) | bit(p, button::Z, 4) | bit(p, button::L, 3));
    [0x02, b1, b2 | 0x07]
}

fn host_time_secs() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn to_bcd(v: u32) -> u8 {
    (((v / 10) % 10) << 4 | (v % 10)) as u8
}

fn from_bcd(v: u8) -> u32 {
    (v >> 4) as u32 * 10 + (v & 0xF) as u32
}

/// Days since 1970-01-01 to (year, month, day).
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let mp = if m > 2 { m - 3 } else { m + 9 } as i64;
    let doy = (153 * mp + 2) / 5 + d as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

fn rtc_to_bcd(t: i64) -> [u8; 7] {
    let days = t.div_euclid(86_400);
    let secs = t.rem_euclid(86_400) as u32;
    let (y, m, d) = civil_from_days(days);
    let wday = ((days + 4).rem_euclid(7)) as u8; // 1970-01-01 was a Thursday.
    let y = y.clamp(0, 9999) as u32;
    [
        to_bcd(y / 100),
        to_bcd(y % 100),
        (wday << 4) | m as u8,
        to_bcd(d),
        to_bcd(secs / 3600),
        to_bcd((secs / 60) % 60),
        to_bcd(secs % 60),
    ]
}

fn rtc_from_bcd(r: &[u8; 7]) -> Option<i64> {
    let y = from_bcd(r[0]) * 100 + from_bcd(r[1]);
    let m = (r[2] & 0xF) as u32;
    let d = from_bcd(r[3]);
    if !(1..=12).contains(&m) || d == 0 || d > 31 {
        return None;
    }
    let days = days_from_civil(y as i64, m, d);
    Some(days * 86_400 + (from_bcd(r[4]) * 3600 + from_bcd(r[5]) * 60 + from_bcd(r[6])) as i64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rtc_roundtrip() {
        let t = 1_700_000_000;
        let bcd = rtc_to_bcd(t);
        assert_eq!(rtc_from_bcd(&bcd), Some(t));
    }

    fn intback_periph(s: &mut Smpc) {
        s.ireg[0] = 0;
        s.ireg[1] = 0x08;
        s.write(0x1F, 0x10);
        s.run(1_000_000);
    }

    fn continue_periph(s: &mut Smpc) {
        let v = if s.next_cont_bit { 0x80 } else { 0 };
        s.write(0x01, v);
        s.run(1_000_000);
    }

    #[test]
    fn two_direct_pads() {
        let mut s = Smpc::new(Region::Europe);
        s.set_players(2);
        s.set_pad(1, button::START);
        intback_periph(&mut s);
        assert_eq!(&s.oreg[..8], &[0xF1, 0x02, 0xFF, 0xFF, 0xF1, 0x02, 0xF7, 0xFF]);
        assert_eq!(s.sr & 0x60, 0x40);
    }

    #[test]
    fn multitap_on_port_2() {
        let mut s = Smpc::new(Region::Europe);
        s.set_players(4);
        s.set_pad(3, button::A);
        intback_periph(&mut s);
        // Port 1: direct pad. Port 2: multitap, players 2-4 on connectors 1-3.
        assert_eq!(&s.oreg[..5], &[0xF1, 0x02, 0xFF, 0xFF, 0x16]);
        assert_eq!(&s.oreg[5..14], &[0x02, 0xFF, 0xFF, 0x02, 0xFF, 0xFF, 0x02, 0xFB, 0xFF]);
        assert_eq!(&s.oreg[14..17], &[0xFF, 0xFF, 0xFF]);
        assert_eq!(s.sr & 0x60, 0x40);
    }

    #[test]
    fn two_multitaps_need_a_continue() {
        let mut s = Smpc::new(Region::Europe);
        s.set_players(12);
        s.set_pad(11, button::B);
        intback_periph(&mut s);
        assert_eq!(s.oreg[0], 0x16);
        assert_eq!(s.oreg[19], 0x16);
        assert_eq!(s.sr & 0x60, 0x60, "first chunk, more data pending");
        continue_periph(&mut s);
        // 38 bytes in total: the last 6 are player 12's report (connector 6 of port 2).
        assert_eq!(&s.oreg[..6], &[0x02, 0xFF, 0xFF, 0x02, 0xFE, 0xFF]);
        assert_eq!(s.sr & 0x60, 0x00);
    }
}
