//! SCU (System Control Unit): interrupt controller, timers, DMA registers and the DSP.
//! DMA transfers themselves are executed by the bus (see `bus.rs`).

pub const INT_VBLANK_IN: u32 = 0;
pub const INT_VBLANK_OUT: u32 = 1;
pub const INT_HBLANK_IN: u32 = 2;
pub const INT_TIMER0: u32 = 3;
pub const INT_TIMER1: u32 = 4;
pub const INT_DSP_END: u32 = 5;
pub const INT_SOUND_REQ: u32 = 6;
pub const INT_SMPC: u32 = 7;
pub const INT_PAD: u32 = 8;
pub const INT_L2_DMA: u32 = 9;
pub const INT_L1_DMA: u32 = 10;
pub const INT_L0_DMA: u32 = 11;
pub const INT_DMA_ILLEGAL: u32 = 12;
pub const INT_SPRITE_END: u32 = 13;
pub const INT_ABUS_CD: u32 = 16;

#[derive(Clone, Copy, Default)]
pub struct DmaLevel {
    pub read_addr: u32,
    pub write_addr: u32,
    pub count: u32,
    pub read_add: bool,
    pub write_add: u8,
    pub enable: bool,
    pub indirect: bool,
    pub read_update: bool,
    pub write_update: bool,
    pub start_factor: u8,
    pub active: bool,
}

pub struct Scu {
    pub imask: u32,
    pub pending: u32,
    asserted: u32,
    abus_prohibit: u32,
    pub ilevel: u8,
    pub ivec: u8,

    pub dma: [DmaLevel; 3],
    /// Bit n set: DMA level n must be started by the bus.
    pub dma_start_req: u8,

    timer0_counter: u32,
    pub timer0_compare: u32,
    pub timer1_reload: u32,
    timer1_mode: bool,
    timer_enable: bool,

    asr0: u32,
    asr1: u32,
    aref: u32,
    rsel: u32,

    pub dsp: Option<Box<Dsp>>,
    /// Print VBlank interrupt events and master interrupt selection to stderr (debugging).
    pub trace: bool,
}

impl Default for Scu {
    fn default() -> Self {
        Self::new()
    }
}

impl Scu {
    pub fn new() -> Self {
        let mut s = Scu {
            imask: 0xBFFF,
            trace: false,
            pending: 0,
            asserted: 0,
            abus_prohibit: 0,
            ilevel: 0,
            ivec: 0,
            dma: [DmaLevel::default(); 3],
            dma_start_req: 0,
            timer0_counter: 0,
            timer0_compare: 0,
            timer1_reload: 0,
            timer1_mode: false,
            timer_enable: false,
            asr0: 0,
            asr1: 0,
            aref: 0,
            rsel: 0,
            dsp: Some(Box::new(Dsp::new())),
        };
        s.reset();
        s
    }

    pub fn reset(&mut self) {
        self.imask = 0xBFFF;
        self.pending = 0;
        self.abus_prohibit = 0;
        self.ilevel = 0;
        self.ivec = 0;
        for d in self.dma.iter_mut() {
            *d = DmaLevel { read_add: true, write_add: 1, start_factor: 7, ..Default::default() };
        }
        self.dma_start_req = 0;
        if let Some(d) = self.dsp.as_mut() {
            d.reset();
        }
    }

    fn check_master_int(&mut self) {
        if self.ilevel != 0 {
            return;
        }
        const INTERNAL: [u8; 17] = [0xF, 0xE, 0xD, 0xC, 0xB, 0xA, 0x9, 0x8, 0x8, 0x6, 0x6, 0x5, 0x3, 0x2, 0x0, 0x0, 0x0];
        const EXTERNAL: [u8; 17] = [0x7, 0x7, 0x7, 0x7, 0x4, 0x4, 0x4, 0x4, 0x1, 0x1, 0x1, 0x1, 0x1, 0x1, 0x1, 0x1, 0x0];
        let ipmd = self.pending & !(self.imask as u16 as i16 as i32 as u32);
        let wi = ((ipmd & 0xFFFF) | 0x1_0000).trailing_zeros() as usize;
        let we = ((ipmd >> 16) | 0x1_0000).trailing_zeros() as usize;
        let (mut lev, mut vec, mut bit) = (INTERNAL[wi], 0x40 + wi as u8, wi);
        if EXTERNAL[we] > INTERNAL[wi] {
            lev = EXTERNAL[we];
            vec = 0x50 + we as u8;
            bit = 16 + we;
        }
        if lev != 0 {
            self.ilevel = lev;
            self.ivec = vec;
            self.pending &= !(1 << bit);
            if self.trace {
                eprintln!("SCU select vec {vec:02X} level {lev} pending={:08X} imask={:04X}", self.pending, self.imask);
            }
        }
    }

    /// Master SH-2 vector fetch.
    pub fn ack(&mut self) -> u8 {
        let v = self.ivec;
        if self.trace {
            eprintln!("SCU ack vec {v:02X} level {}", self.ilevel);
        }
        self.imask = 0xBFFF;
        self.ilevel = 0;
        v
    }

    fn abus_irq_check(&mut self) {
        let tt = (self.abus_prohibit ^ self.asserted) & (self.asserted & !0xFFFF);
        self.pending |= tt;
        self.abus_prohibit |= self.asserted & !0xFFFF;
        if tt != 0 {
            self.check_master_int();
        }
    }

    pub fn set_int(&mut self, which: u32, active: bool) {
        let old = self.asserted;
        self.asserted &= !(1 << which);
        self.asserted |= (active as u32) << which;
        if which >= 16 {
            self.abus_irq_check();
        } else if (old ^ self.asserted) & self.asserted != 0 {
            if self.trace && which < 2 {
                eprintln!(
                    "SCU raise {} pending={:08X} imask={:04X} ilevel={}",
                    if which == 0 { "VBI" } else { "VBO" },
                    self.pending,
                    self.imask,
                    self.ilevel
                );
            }
            self.pending |= 1 << which;
            self.check_dma_start_factor(which);
            self.check_master_int();
        }
    }

    pub fn pulse_int(&mut self, which: u32) {
        self.set_int(which, true);
        self.set_int(which, false);
    }

    fn check_dma_start_factor(&mut self, which: u32) {
        let factor = match which {
            INT_VBLANK_IN => 0,
            INT_VBLANK_OUT => 1,
            INT_HBLANK_IN => 2,
            INT_TIMER0 => 3,
            INT_TIMER1 => 4,
            INT_SOUND_REQ => 5,
            INT_SPRITE_END => 6,
            _ => return,
        };
        for (i, d) in self.dma.iter().enumerate() {
            if d.enable && d.start_factor == factor {
                self.dma_start_req |= 1 << i;
            }
        }
    }

    /// Called at each HBlank-IN and VBlank transitions by the system.
    pub fn hblank_in(&mut self) {
        if self.timer_enable {
            self.timer0_counter = (self.timer0_counter + 1) & 0x3FF;
            let met = self.timer0_counter == self.timer0_compare;
            if met {
                self.pulse_int(INT_TIMER0);
            }
            if !self.timer1_mode || met {
                self.pulse_int(INT_TIMER1);
            }
        }
        self.pulse_int(INT_HBLANK_IN);
    }

    pub fn vblank_out(&mut self) {
        self.timer0_counter = 0;
        if self.timer_enable && self.timer0_compare == 0 {
            self.pulse_int(INT_TIMER0);
        }
        self.pulse_int(INT_VBLANK_OUT);
    }

    pub fn vblank_in(&mut self) {
        self.pulse_int(INT_VBLANK_IN);
    }

    pub fn read32(&mut self, a: u32) -> u32 {
        let a = a & 0xFC;
        match a {
            0x00 | 0x20 | 0x40 => self.dma[(a >> 5) as usize].read_addr,
            0x04 | 0x24 | 0x44 => self.dma[(a >> 5) as usize].write_addr,
            0x08 | 0x28 | 0x48 => self.dma[(a >> 5) as usize].count,
            0x7C => {
                let mut v = 0;
                for (i, d) in self.dma.iter().enumerate() {
                    if d.active {
                        v |= 0x10 << (i * 4);
                    }
                }
                v
            }
            0x80 => {
                let dsp = match self.dsp.as_mut() {
                    Some(d) => d,
                    None => return 0,
                };
                let v = dsp.read_ppaf();
                self.set_int(INT_DSP_END, false);
                v
            }
            0x8C => self.dsp.as_mut().map(|d| d.read_data()).unwrap_or(0),
            0xA0 => self.imask,
            0xA4 => self.pending,
            0xA8 => 0,
            0xB0 => self.asr0,
            0xB4 => self.asr1,
            0xB8 => self.aref,
            0xC4 => self.rsel,
            0xC8 => 0x4,
            _ => 0,
        }
    }

    pub fn write32(&mut self, a: u32, v: u32, mask: u32) {
        let a = a & 0xFC;
        let merge = |old: u32| (old & !mask) | (v & mask);
        match a {
            0x00 | 0x20 | 0x40 => {
                let d = &mut self.dma[(a >> 5) as usize];
                d.read_addr = merge(d.read_addr) & 0x07FF_FFFF;
            }
            0x04 | 0x24 | 0x44 => {
                let d = &mut self.dma[(a >> 5) as usize];
                d.write_addr = merge(d.write_addr) & 0x07FF_FFFF;
            }
            0x08 | 0x28 | 0x48 => {
                let lvl = (a >> 5) as usize;
                let d = &mut self.dma[lvl];
                d.count = merge(d.count) & if lvl == 0 { 0xF_FFFF } else { 0xFFF };
            }
            0x0C | 0x2C | 0x4C => {
                let d = &mut self.dma[(a >> 5) as usize];
                let t = merge(((d.read_add as u32) << 8) | d.write_add as u32);
                d.read_add = t & 0x100 != 0;
                d.write_add = (t & 7) as u8;
            }
            0x10 | 0x30 | 0x50 => {
                let lvl = (a >> 5) as usize;
                let d = &mut self.dma[lvl];
                let t = merge((d.enable as u32) << 8);
                d.enable = t & 0x100 != 0;
                if d.enable && t & 1 != 0 && d.start_factor == 7 {
                    self.dma_start_req |= 1 << lvl;
                }
            }
            0x14 | 0x34 | 0x54 => {
                let d = &mut self.dma[(a >> 5) as usize];
                let old = ((d.indirect as u32) << 24) | ((d.read_update as u32) << 16) | ((d.write_update as u32) << 8) | d.start_factor as u32;
                let t = merge(old);
                d.indirect = t & (1 << 24) != 0;
                d.read_update = t & (1 << 16) != 0;
                d.write_update = t & (1 << 8) != 0;
                d.start_factor = (t & 7) as u8;
            }
            0x60 => {
                // DSTP: force-stop all DMA (instant DMA is never mid-transfer here).
            }
            0x80 => {
                if let Some(d) = self.dsp.as_mut() {
                    d.write_ppaf(v);
                }
            }
            0x84 => {
                if let Some(d) = self.dsp.as_mut() {
                    d.write_program(v);
                }
            }
            0x88 => {
                if let Some(d) = self.dsp.as_mut() {
                    d.ra = v as u8;
                }
            }
            0x8C => {
                if let Some(d) = self.dsp.as_mut() {
                    d.write_data(v);
                }
            }
            0x90 => self.timer0_compare = merge(self.timer0_compare) & 0x3FF,
            0x94 => self.timer1_reload = merge(self.timer1_reload) & 0x1FF,
            0x98 => {
                let t = merge(((self.timer1_mode as u32) << 8) | self.timer_enable as u32);
                self.timer1_mode = t & 0x100 != 0;
                self.timer_enable = t & 1 != 0;
                if !self.timer_enable {
                    self.timer0_counter = 0;
                }
            }
            0xA0 => {
                self.imask = merge(self.imask) & 0xBFFF;
                if self.trace {
                    eprintln!("SCU IMS={:04X} pending={:08X} ilevel={}", self.imask, self.pending, self.ilevel);
                }
                self.check_master_int();
            }
            0xA4 => {
                self.pending &= v | !mask;
            }
            0xA8 => {
                if v & mask & 1 != 0 {
                    self.abus_prohibit = 0;
                    self.abus_irq_check();
                }
            }
            0xB0 => self.asr0 = merge(self.asr0),
            0xB4 => self.asr1 = merge(self.asr1),
            0xB8 => self.aref = merge(self.aref) & 0xF,
            0xC4 => self.rsel = merge(self.rsel) & 1,
            _ => {}
        }
    }

    pub fn dsp_running(&self) -> bool {
        self.dsp.as_ref().map(|d| d.running()).unwrap_or(false)
    }
}

// ----------------------------------------------------------------------
// SCU DSP
// ----------------------------------------------------------------------

pub trait DspBus {
    fn dsp_read32(&mut self, addr: u32) -> u32;
    fn dsp_write32(&mut self, addr: u32, v: u32);
    fn dsp_write16(&mut self, addr: u32, v: u16);
}

pub struct Dsp {
    pc: u8,
    pub ra: u8,
    flag_z: bool,
    flag_s: bool,
    flag_v: bool,
    flag_c: bool,
    flag_end: bool,
    executing: bool,
    paused: bool,
    top: u8,
    lop: u16,
    ac: u64,
    p: u64,
    ct: [u8; 4],
    rx: u32,
    ry: u32,
    rao: u32,
    wao: u32,
    data: [[u32; 64]; 4],
    prog: [u32; 256],
    next_instr: u32,
    looping: bool,
    pram_buf: Vec<u32>,
    pub end_irq: bool,
    cycle_acc: i32,
}

#[inline(always)]
fn sx48(v: u64) -> i64 {
    ((v << 16) as i64) >> 16
}

impl Default for Dsp {
    fn default() -> Self {
        Self::new()
    }
}

impl Dsp {
    pub fn new() -> Self {
        Dsp {
            pc: 0,
            ra: 0,
            flag_z: false,
            flag_s: false,
            flag_v: false,
            flag_c: false,
            flag_end: false,
            executing: false,
            paused: false,
            top: 0,
            lop: 0,
            ac: 0,
            p: 0,
            ct: [0; 4],
            rx: 0,
            ry: 0,
            rao: 0,
            wao: 0,
            data: [[0; 64]; 4],
            prog: [0; 256],
            next_instr: 0,
            looping: false,
            pram_buf: Vec::new(),
            end_irq: false,
            cycle_acc: 0,
        }
    }

    pub fn reset(&mut self) {
        self.executing = false;
        self.paused = false;
        self.pc = 0;
        self.ra = 0;
        self.flag_z = false;
        self.flag_s = false;
        self.flag_v = false;
        self.flag_c = false;
        self.flag_end = false;
        self.next_instr = 0;
        self.top = 0;
        self.lop = 0;
        self.ac = 0;
        self.p = 0;
        self.ct = [0; 4];
        self.rx = 0;
        self.ry = 0;
        self.rao = 0;
        self.wao = 0;
        self.looping = false;
        self.pram_buf.clear();
    }

    pub fn running(&self) -> bool {
        self.executing && !self.paused
    }

    fn read_ppaf(&mut self) -> u32 {
        let mut v = self.pc as u32;
        v |= (self.flag_s as u32) << 22;
        v |= (self.flag_z as u32) << 21;
        v |= (self.flag_c as u32) << 20;
        v |= (self.flag_v as u32) << 19;
        v |= (self.flag_end as u32) << 18;
        v |= (self.running() as u32) << 16;
        self.flag_v = false;
        self.flag_end = false;
        v
    }

    fn write_ppaf(&mut self, v: u32) {
        if v & (1 << 25) != 0 {
            self.paused = true;
        } else if v & (1 << 26) != 0 {
            self.paused = false;
        } else {
            self.executing = v & (1 << 16) != 0;
        }
        if v & (1 << 15) != 0 {
            self.pc = v as u8;
            self.next_instr = 0;
            self.looping = false;
            self.pram_buf.clear();
        }
    }

    fn write_program(&mut self, v: u32) {
        if !self.running() {
            self.prog[self.pc as usize] = v;
            self.pc = self.pc.wrapping_add(1);
        }
    }

    fn write_data(&mut self, v: u32) {
        if !self.running() {
            let i = self.ra as usize & 0xFF;
            self.data[i >> 6][i & 63] = v;
            self.ra = self.ra.wrapping_add(1);
        }
    }

    fn read_data(&mut self) -> u32 {
        if self.running() {
            return 0xFFFF_FFFF;
        }
        let i = self.ra as usize & 0xFF;
        self.ra = self.ra.wrapping_add(1);
        self.data[i >> 6][i & 63]
    }

    fn finish_pram_dma(&mut self) {
        let buf = std::mem::take(&mut self.pram_buf);
        for w in buf {
            self.prog[self.pc as usize] = w;
            self.pc = self.pc.wrapping_add(1);
        }
        self.pc = self.top;
        self.next_instr = 0;
    }

    /// Run for `sh2_cycles` (one DSP instruction every 2 SH-2 cycles).
    pub fn run<B: DspBus>(&mut self, bus: &mut B, sh2_cycles: i32) {
        if !self.running() {
            self.cycle_acc = 0;
            return;
        }
        self.cycle_acc += sh2_cycles;
        while self.cycle_acc > 0 && self.running() {
            self.cycle_acc -= 2;
            self.step(bus);
        }
        if !self.running() {
            self.cycle_acc = 0;
        }
    }

    #[inline]
    fn fetch(&mut self) -> u32 {
        let instr = self.next_instr;
        let was_looping = self.looping;
        if !was_looping || self.lop == 0 {
            self.next_instr = self.prog[self.pc as usize];
            self.pc = self.pc.wrapping_add(1);
            self.looping = false;
        }
        if was_looping {
            self.lop = self.lop.wrapping_sub(1) & 0xFFF;
        }
        instr
    }

    fn test_cond(&self, cond: u32) -> bool {
        if cond & 0x40 == 0 {
            return true;
        }
        let mut r = false;
        if cond & 1 != 0 {
            r |= self.flag_z;
        }
        if cond & 2 != 0 {
            r |= self.flag_s;
        }
        if cond & 4 != 0 {
            r |= self.flag_c;
        }
        // T0 (DMA in progress) is never set: DMA completes instantly.
        r == (cond & 0x20 != 0)
    }

    fn step<B: DspBus>(&mut self, bus: &mut B) {
        let looped = self.looping;
        let instr = self.fetch();
        match instr >> 28 {
            0x0..=0x3 => self.general(instr, looped),
            0x8..=0xB => self.mvi(instr, looped),
            0xC => self.dma(bus, instr),
            0xD => {
                if self.test_cond((instr >> 19) & 0x7F) {
                    self.pc = instr as u8;
                }
            }
            0xE | 0xF => match (instr >> 27) & 3 {
                0 => {
                    // BTM
                    if self.lop != 0 {
                        self.pc = self.top;
                    }
                    self.lop = self.lop.wrapping_sub(1) & 0xFFF;
                }
                1 => {
                    // LPS: repeat the next instruction LOP times.
                    self.looping = true;
                }
                op => {
                    if op == 3 {
                        self.flag_end = true;
                        self.end_irq = true;
                    }
                    if !self.pram_buf.is_empty() {
                        self.finish_pram_dma();
                    } else {
                        self.executing = false;
                    }
                }
            },
            _ => {}
        }
    }

    fn set_zs32(&mut self, v: u32) {
        self.flag_s = (v as i32) < 0;
        self.flag_z = v == 0;
    }

    fn general(&mut self, instr: u32, looped: bool) {
        let alu_op = (instr >> 26) & 0xF;
        let x_op = (instr >> 23) & 7;
        let y_op = (instr >> 17) & 7;
        let d1_op = (instr >> 12) & 3;
        let mut alu = self.ac;
        let mut dr_read = 0u32;
        let mut ct_inc = [false; 4];
        let pl = self.p as u32;
        let al = alu as u32;
        match alu_op {
            0x1 => {
                let r = al & pl;
                self.flag_c = false;
                self.set_zs32(r);
                alu = (alu & !0xFFFF_FFFF) | r as u64;
            }
            0x2 => {
                let r = al | pl;
                self.flag_c = false;
                self.set_zs32(r);
                alu = (alu & !0xFFFF_FFFF) | r as u64;
            }
            0x3 => {
                let r = al ^ pl;
                self.flag_c = false;
                self.set_zs32(r);
                alu = (alu & !0xFFFF_FFFF) | r as u64;
            }
            0x4 => {
                let t = al as u64 + pl as u64;
                self.flag_v |= ((!(al ^ pl) & (al ^ t as u32)) >> 31) & 1 != 0;
                self.flag_c = (t >> 32) & 1 != 0;
                self.set_zs32(t as u32);
                alu = (alu & !0xFFFF_FFFF) | (t as u32) as u64;
            }
            0x5 => {
                let t = (al as u64).wrapping_sub(pl as u64);
                self.flag_v |= (((al ^ pl) & (al ^ t as u32)) >> 31) & 1 != 0;
                self.flag_c = (t >> 32) & 1 != 0;
                self.set_zs32(t as u32);
                alu = (alu & !0xFFFF_FFFF) | (t as u32) as u64;
            }
            0x6 => {
                let a = alu & 0xFFFF_FFFF_FFFF;
                let b = self.p & 0xFFFF_FFFF_FFFF;
                let t = a + b;
                self.flag_v |= ((!(a ^ b) & (a ^ t)) >> 47) & 1 != 0;
                self.flag_c = (t >> 48) & 1 != 0;
                let t48 = t << 16;
                self.flag_s = (t48 as i64) < 0;
                self.flag_z = t48 == 0;
                alu = t & 0xFFFF_FFFF_FFFF;
            }
            0x8 => {
                self.flag_c = al & 1 != 0;
                let r = ((al as i32) >> 1) as u32;
                self.set_zs32(r);
                alu = (alu & !0xFFFF_FFFF) | r as u64;
            }
            0x9 => {
                let c = al & 1;
                self.flag_c = c != 0;
                let r = (al >> 1) | (c << 31);
                self.set_zs32(r);
                alu = (alu & !0xFFFF_FFFF) | r as u64;
            }
            0xA => {
                self.flag_c = al >> 31 != 0;
                let r = al << 1;
                self.set_zs32(r);
                alu = (alu & !0xFFFF_FFFF) | r as u64;
            }
            0xB => {
                let c = al >> 31;
                self.flag_c = c != 0;
                let r = (al << 1) | c;
                self.set_zs32(r);
                alu = (alu & !0xFFFF_FFFF) | r as u64;
            }
            0xF => {
                self.flag_c = (al >> 24) & 1 != 0;
                let r = al.rotate_left(8);
                self.set_zs32(r);
                alu = (alu & !0xFFFF_FFFF) | r as u64;
            }
            _ => {}
        }

        // X bus
        if x_op & 3 == 2 {
            self.p = ((self.rx as i32 as i64) * (self.ry as i32 as i64)) as u64;
        }
        if x_op >= 3 {
            let s = ((instr >> 20) & 7) as usize;
            let bank = s & 3;
            let v = self.data[bank][self.ct[bank] as usize];
            dr_read |= 1 << bank;
            if s & 4 != 0 {
                ct_inc[bank] = true;
            }
            if x_op & 3 == 3 {
                self.p = v as i32 as i64 as u64;
            }
            if x_op & 4 != 0 {
                self.rx = v;
            }
        }

        // Y bus
        match y_op & 3 {
            1 => self.ac = 0,
            2 => self.ac = alu,
            _ => {}
        }
        if y_op >= 3 {
            let s = ((instr >> 14) & 7) as usize;
            let bank = s & 3;
            let v = self.data[bank][self.ct[bank] as usize];
            dr_read |= 1 << bank;
            if s & 4 != 0 {
                ct_inc[bank] = true;
            }
            if y_op & 3 == 3 {
                self.ac = v as i32 as i64 as u64;
            }
            if y_op & 4 != 0 {
                self.ry = v;
            }
        }

        // D1 bus
        if d1_op & 1 != 0 {
            let d = (instr >> 8) & 0xF;
            let mut src = instr as u8 as i8 as i32 as u32;
            if d1_op & 2 != 0 {
                let s = instr & 0xF;
                src = match s {
                    0..=3 => {
                        dr_read |= 1 << s;
                        self.data[s as usize][self.ct[s as usize] as usize]
                    }
                    4..=7 => {
                        let b = (s & 3) as usize;
                        dr_read |= 1 << b;
                        if d as usize != b {
                            ct_inc[b] = true;
                        }
                        self.data[b][self.ct[b] as usize]
                    }
                    9 => alu as u32,
                    0xA => (alu >> 16) as u32,
                    _ => 0xFFFF_FFFF,
                };
            }
            match d {
                0..=3 => {
                    let b = d as usize;
                    if dr_read & (1 << b) == 0 {
                        self.data[b][self.ct[b] as usize] = src;
                        ct_inc[b] = true;
                    }
                }
                4 => self.rx = src,
                5 => self.p = src as i32 as i64 as u64,
                6 => self.rao = src,
                7 => self.wao = src,
                0xA => {
                    if !looped || self.lop == 0xFFF {
                        self.lop = (src & 0xFFF) as u16;
                    }
                }
                0xB => self.top = src as u8,
                0xC..=0xF => {
                    let b = (d - 0xC) as usize;
                    self.ct[b] = (src & 0x3F) as u8;
                    ct_inc[b] = false;
                }
                _ => {}
            }
        }

        for b in 0..4 {
            if ct_inc[b] {
                self.ct[b] = (self.ct[b] + 1) & 0x3F;
            }
        }
        let _ = sx48;
    }

    fn mvi(&mut self, instr: u32, looped: bool) {
        let dest = (instr >> 26) & 0xF;
        let cond = (instr >> 19) & 0x7F;
        let imm = if cond & 0x40 != 0 {
            ((instr << 13) as i32 >> 13) as u32
        } else {
            ((instr << 7) as i32 >> 7) as u32
        };
        if !self.test_cond(cond) {
            return;
        }
        match dest {
            0..=3 => {
                let b = dest as usize;
                self.data[b][self.ct[b] as usize] = imm;
                self.ct[b] = (self.ct[b] + 1) & 0x3F;
            }
            4 => self.rx = imm,
            5 => self.p = imm as i32 as i64 as u64,
            6 => self.rao = imm,
            7 => self.wao = imm,
            0xA => {
                if !looped || self.lop == 0xFFF {
                    self.lop = (imm & 0xFFF) as u16;
                }
            }
            0xC => {
                self.top = self.pc.wrapping_sub(1);
                self.pc = imm as u8;
                if !self.pram_buf.is_empty() {
                    self.finish_pram_dma();
                }
            }
            _ => {}
        }
    }

    fn dma<B: DspBus>(&mut self, bus: &mut B, instr: u32) {
        let add_mode = (instr >> 15) & 7;
        let hold = instr & (1 << 14) != 0;
        let format = instr & (1 << 13) != 0;
        let dir = instr & (1 << 12) != 0;
        let drw = ((instr >> 8) & 7) as usize;
        let mut count: u32 = if format {
            let crw = (instr & 3) as usize;
            let c = self.data[crw][self.ct[crw] as usize] & 0xFF;
            if instr & 4 != 0 {
                self.ct[crw] = (self.ct[crw] + 1) & 0x3F;
            }
            c
        } else {
            instr & 0xFF
        };
        if count == 0 {
            count = 256;
        }
        if dir {
            let inc = (1u32 << add_mode) & !1;
            let mut addr = (self.wao << 2) & 0x07FF_FFFF;
            let bbus = (0x05A0_0000..0x0600_0000).contains(&addr);
            for _ in 0..count {
                let v = if drw & 4 != 0 {
                    0xFFFF_FFFF
                } else {
                    let v = self.data[drw][self.ct[drw] as usize];
                    self.ct[drw] = (self.ct[drw] + 1) & 0x3F;
                    v
                };
                if bbus {
                    bus.dsp_write16(addr, (v >> 16) as u16);
                    addr = addr.wrapping_add(inc);
                    bus.dsp_write16(addr, v as u16);
                    addr = addr.wrapping_add(inc);
                } else {
                    bus.dsp_write32(addr, v);
                    addr = addr.wrapping_add(inc);
                }
            }
            if !hold {
                self.wao = (addr + 2) >> 2;
            }
        } else {
            let inc = (1u32 << (add_mode & 2)) & !1;
            let mut addr = (self.rao << 2) & 0x07FF_FFFF;
            let bbus = (0x05A0_0000..0x0600_0000).contains(&addr);
            self.pram_buf.clear();
            for _ in 0..count {
                let v = bus.dsp_read32(addr);
                addr = addr.wrapping_add(if bbus { 4 } else { inc });
                if drw & 4 != 0 {
                    if drw & 3 == 0 {
                        self.pram_buf.push(v);
                    }
                } else {
                    self.data[drw][self.ct[drw] as usize] = v;
                    self.ct[drw] = (self.ct[drw] + 1) & 0x3F;
                }
            }
            if !hold {
                self.rao = addr >> 2;
            }
        }
    }
}
