//! SCSP (YMF292) sound processor: 32 PCM/FM slots, envelope generators,
//! LFOs, timers, interrupts and DMA, plus the MC68EC000 sound CPU memory map.
//! Slot processing follows Ymir; the effect DSP is not emulated.

use crate::m68k::{M68k, M68kBus};

pub const SAMPLE_RATE: u32 = 44100;
pub const M68K_CYCLES_PER_SAMPLE: i64 = 256;

const LFO_STEP: [u32; 32] = [1020, 892, 764, 636, 508, 444, 380, 316, 252, 220, 188, 156, 124, 108, 92, 76, 60, 52, 44, 36, 28, 24, 20, 16, 12, 10, 8, 6, 4, 3, 2, 1];

const INTR_DMA: u16 = 4;
const INTR_TIMER_A: u16 = 6;
const INTR_SAMPLE: u16 = 10;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Eg {
    Attack,
    Decay1,
    Decay2,
    Release,
}

#[derive(Clone, Copy)]
struct Slot {
    sa: u32,
    lsa: u16,
    lea: u16,
    pcm8: bool,
    kyonb: bool,
    lpctl: u8,
    sxor: u16,
    ssctl: u8,
    ar: u8,
    d1r: u8,
    d2r: u8,
    rr: u8,
    dl: u8,
    krs: u8,
    eghold: bool,
    lpslnk: bool,
    egbypass: bool,
    mdl: u8,
    mdxsl: u8,
    mdysl: u8,
    stwinh: bool,
    tl: u8,
    sdir: bool,
    oct: u8,
    fns: u16, // already XORed with 0x400
    msk: bool,
    lfore: bool,
    lfof: u8,
    alfos: u8,
    alfows: u8,
    plfos: u8,
    plfows: u8,
    imxl: u8,
    isel: u8,
    disdl: u8,
    dipan: u8,
    efsdl: u8,
    efpan: u8,
    raw: [u16; 12],

    active: bool,
    eg: Eg,
    eg_rate: u8,
    eg_level: u16,
    cur_eg_level: u16,
    attack_bug: bool,
    cur_sample: u32,
    cur_phase: u32,
    next_phase: u32,
    reverse: bool,
    crossed_lsa: bool,
    lfo_cycles: u32,
    lfo_step: u8,
    output: i16,
}

impl Default for Slot {
    fn default() -> Self {
        Slot {
            sa: 0,
            lsa: 0,
            lea: 0,
            pcm8: false,
            kyonb: false,
            lpctl: 0,
            sxor: 0,
            ssctl: 0,
            ar: 0,
            d1r: 0,
            d2r: 0,
            rr: 0,
            dl: 0,
            krs: 0,
            eghold: false,
            lpslnk: false,
            egbypass: false,
            mdl: 0,
            mdxsl: 0,
            mdysl: 0,
            stwinh: false,
            tl: 0,
            sdir: false,
            oct: 0,
            fns: 0x400,
            msk: false,
            lfore: false,
            lfof: 0,
            alfos: 0,
            alfows: 0,
            plfos: 0,
            plfows: 0,
            imxl: 0,
            isel: 0,
            disdl: 0,
            dipan: 0,
            efsdl: 0,
            efpan: 0,
            raw: [0; 12],
            active: false,
            eg: Eg::Release,
            eg_rate: 0,
            eg_level: 0x3FF,
            cur_eg_level: 0x3FF,
            attack_bug: false,
            cur_sample: 0,
            cur_phase: 0,
            next_phase: 0,
            reverse: false,
            crossed_lsa: false,
            lfo_cycles: 0,
            lfo_step: 0,
            output: 0,
        }
    }
}

impl Slot {
    fn check_attack_bug(&mut self) {
        if self.krs == 0xF {
            self.attack_bug = false;
        } else {
            let oct = ((self.oct ^ 8) as i32) - 8;
            let krs = (self.krs as i32 + oct).clamp(0, 15);
            self.attack_bug = self.ar as i32 + krs >= 0x20;
        }
    }

    fn mask(&self) -> u32 {
        if !self.msk {
            return !0;
        }
        let l = self.lea as u32;
        ((l & 0x80).wrapping_sub(1)) & ((l & 0x100).wrapping_sub(1)) & ((l & 0x200).wrapping_sub(1)) & ((l & 0x400).wrapping_sub(1))
    }

    fn trigger_key(&mut self) {
        let trigger = (self.eg == Eg::Release) == self.kyonb;
        if !trigger {
            return;
        }
        if self.kyonb {
            self.active = true;
            self.eg = Eg::Attack;
            self.eg_rate = self.ar;
            self.check_attack_bug();
            self.eg_level = if self.krs == 0xF || !self.attack_bug { 0x280 } else { 0 };
            self.cur_eg_level = self.eg_level;
            self.cur_sample = 0;
            self.cur_phase = 0;
            self.next_phase = 0;
            self.reverse = false;
            self.crossed_lsa = false;
            self.output = 0;
        } else {
            self.eg = Eg::Release;
            self.eg_rate = self.rr;
        }
    }

    fn write_reg(&mut self, idx: usize, v: u16) {
        self.raw[idx] = v;
        match idx {
            0 => {
                self.sa = (self.sa & 0xFFFF) | (((v & 0xF) as u32) << 16);
                self.pcm8 = v & 0x10 != 0;
                self.lpctl = ((v >> 5) & 3) as u8;
                self.ssctl = ((v >> 7) & 3) as u8;
                self.sxor = [0x0000, 0x7FFF, 0x8000, 0xFFFF][((v >> 9) & 3) as usize];
                self.kyonb = v & 0x800 != 0;
            }
            1 => self.sa = (self.sa & 0xF0000) | v as u32,
            2 => self.lsa = v,
            3 => self.lea = v,
            4 => {
                self.ar = (v & 0x1F) as u8;
                self.eghold = v & 0x20 != 0;
                self.d1r = ((v >> 6) & 0x1F) as u8;
                self.d2r = ((v >> 11) & 0x1F) as u8;
                self.check_attack_bug();
                self.eg_rate = match self.eg {
                    Eg::Attack => self.ar,
                    Eg::Decay1 => self.d1r,
                    Eg::Decay2 => self.d2r,
                    Eg::Release => self.eg_rate,
                };
            }
            5 => {
                self.rr = (v & 0x1F) as u8;
                if self.eg == Eg::Release {
                    self.eg_rate = self.rr;
                }
                self.dl = ((v >> 5) & 0x1F) as u8;
                self.krs = ((v >> 10) & 0xF) as u8;
                self.lpslnk = v & 0x4000 != 0;
                self.egbypass = v & 0x8000 != 0;
                self.check_attack_bug();
            }
            6 => {
                self.tl = v as u8;
                self.sdir = v & 0x100 != 0;
                self.stwinh = v & 0x200 != 0;
            }
            7 => {
                self.mdysl = (v & 0x3F) as u8;
                self.mdxsl = ((v >> 6) & 0x3F) as u8;
                self.mdl = ((v >> 12) & 0xF) as u8;
            }
            8 => {
                self.fns = (v & 0x7FF) ^ 0x400;
                self.oct = ((v >> 11) & 0xF) as u8;
                self.msk = v & 0x8000 != 0;
                self.check_attack_bug();
            }
            9 => {
                self.alfos = (v & 7) as u8;
                self.alfows = ((v >> 3) & 3) as u8;
                self.plfos = ((v >> 5) & 7) as u8;
                self.plfows = ((v >> 8) & 3) as u8;
                self.lfof = ((v >> 10) & 0x1F) as u8;
                self.lfore = v & 0x8000 != 0;
            }
            10 => {
                self.imxl = (v & 7) as u8;
                self.isel = ((v >> 3) & 0xF) as u8;
            }
            _ => {
                self.efpan = (v & 0x1F) as u8;
                self.efsdl = ((v >> 5) & 7) as u8;
                self.dipan = ((v >> 8) & 0x1F) as u8;
                self.disdl = ((v >> 13) & 7) as u8;
            }
        }
    }

    fn read_reg(&self, idx: usize) -> u16 {
        match idx {
            0 => self.raw[0] & 0x0FFF,
            8 => (self.raw[8] & 0xF800) | ((self.fns ^ 0x400) & 0x7FF),
            _ => self.raw[idx],
        }
    }

    fn increment_phase(&mut self, plfo: i32) {
        if !self.active {
            self.cur_phase = 0;
            return;
        }
        self.cur_phase = self.next_phase;
        let inc = ((self.fns as i32 + plfo) as u32) << (self.oct ^ 8) >> 4;
        self.next_phase = (self.next_phase & 0x3FFF).wrapping_add(inc);
    }

    fn increment_sample_counter(&mut self, suppress: &mut bool) {
        self.cur_sample = self.cur_sample.wrapping_add(self.cur_phase >> 14);
        let cur_suppress = *suppress;
        *suppress = false;
        if !self.active {
            return;
        }
        let lsa = self.lsa as u32;
        let lea = self.lea as u32;
        if !self.crossed_lsa {
            let next = (self.cur_sample.wrapping_add(1)) as u16;
            if next as u32 > lsa {
                self.crossed_lsa = true;
                *suppress = true;
                if self.lpctl == 2 {
                    self.cur_sample = self.cur_sample.wrapping_sub(lsa + lea);
                    self.reverse = true;
                }
            }
        } else {
            let base = if self.reverse { !self.cur_sample } else { self.cur_sample };
            let next = (base.wrapping_add(1)) as u16 as u32;
            let loop_point = if self.reverse && (self.lpctl == 2 || self.lpctl == 3) { lsa } else { lea };
            let crossed = next > loop_point;
            *suppress = crossed && (self.lpctl != 0 || !cur_suppress);
            if self.reverse != crossed {
                match self.lpctl {
                    0 => {
                        if !cur_suppress {
                            self.active = false;
                            self.reverse = false;
                            self.crossed_lsa = false;
                        }
                    }
                    1 => {
                        if self.reverse {
                            self.cur_sample = self.cur_sample.wrapping_add(lea.wrapping_sub(lsa));
                        } else {
                            self.cur_sample = self.cur_sample.wrapping_add(lsa.wrapping_sub(lea));
                        }
                    }
                    2 => self.cur_sample = self.cur_sample.wrapping_add(lsa.wrapping_sub(lea)),
                    _ => {
                        self.reverse = !self.reverse;
                        if self.reverse {
                            self.cur_sample = self.cur_sample.wrapping_sub(lea * 2);
                        } else {
                            self.cur_sample = self.cur_sample.wrapping_add(lsa * 2);
                        }
                    }
                }
            }
        }
    }

    fn increment_eg(&mut self, counter: u64) {
        const INC: [[u8; 8]; 16] = [
            [0, 1, 0, 1, 0, 1, 0, 1],
            [0, 1, 0, 1, 1, 1, 0, 1],
            [0, 1, 1, 1, 0, 1, 1, 1],
            [0, 1, 1, 1, 1, 1, 1, 1],
            [1, 1, 1, 1, 1, 1, 1, 1],
            [1, 1, 1, 2, 1, 1, 1, 2],
            [2, 1, 2, 1, 2, 1, 2, 1],
            [1, 2, 2, 2, 1, 2, 2, 2],
            [2, 2, 2, 2, 2, 2, 2, 2],
            [2, 2, 2, 4, 2, 2, 2, 4],
            [4, 2, 4, 2, 4, 2, 4, 2],
            [2, 4, 4, 4, 2, 4, 4, 4],
            [4, 4, 4, 4, 4, 4, 4, 4],
            [4, 4, 4, 8, 4, 4, 4, 8],
            [8, 4, 8, 4, 8, 4, 8, 4],
            [4, 8, 8, 8, 4, 8, 8, 8],
        ];
        let mut eff = self.eg_rate as i32;
        if self.krs < 0xF {
            eff += (self.krs as i32 + (self.oct ^ 8) as i32 - 8).clamp(0, 15);
        }
        let rate = ((eff << 1).min(0x3F)) as u32;
        let shift = if rate < 48 { 12 - (rate >> 2) } else { 1 };
        let mask = (1u64 << shift) - 1;
        let inc: u32 = if counter & mask != 0 {
            0
        } else {
            let col = ((counter >> shift) & 7) as usize;
            if rate < 2 {
                0
            } else if rate < 48 {
                INC[(rate & 3) as usize][col] as u32
            } else if rate >= 60 {
                8
            } else {
                INC[(rate - 48 + 4) as usize][col] as u32
            }
        };
        let prev = self.cur_eg_level;
        let cur = self.eg_level;
        self.cur_eg_level = if self.egbypass || (self.eg == Eg::Attack && self.eghold) { 0 } else { self.eg_level };
        match self.eg {
            Eg::Attack => {
                if !self.attack_bug && inc > 0 && self.eg_level > 0 && self.eg_rate > 0 {
                    let delta = ((!(cur as u32)).wrapping_mul(inc) as i32) >> 4;
                    self.eg_level = (self.eg_level as i32 + delta).clamp(0, 0x3FF) as u16;
                }
                let done = if self.lpslnk { self.crossed_lsa } else { cur == 0 };
                if done {
                    self.eg = Eg::Decay1;
                    self.eg_rate = self.d1r;
                }
            }
            Eg::Decay1 | Eg::Decay2 | Eg::Release => {
                if self.eg == Eg::Decay1 && (self.eg_level >> 5) as u8 == self.dl {
                    self.eg = Eg::Decay2;
                    self.eg_rate = self.d2r;
                }
                if self.eg_rate > 0 {
                    self.eg_level = (self.eg_level as u32 + inc).min(0x3FF) as u16;
                }
            }
        }
        if prev >= 0x3C0 && !self.egbypass {
            self.active = false;
            self.reverse = false;
            self.crossed_lsa = false;
        }
    }
}

#[derive(Clone, Copy, Default)]
struct Timer {
    interval: u8,
    reload: u8,
    do_reload: bool,
    counter: u8,
}

/// Sound RAM + SCSP registers, as seen by the 68k (and by the SH-2 via the bus).
pub struct ScspCore {
    pub ram: Vec<u8>,
    slots: [Slot; 32],
    stack: [i16; 64],
    stack_pos: usize,
    sample_counter: u64,
    lfsr: u32,
    kyonex: bool,
    suppress: bool,
    mvol: u8,
    dac18: bool,
    mem4mb: bool,
    rbl: u16,
    mslc: u8,
    timers: [Timer; 3],
    scieb: u16,
    scipd: u16,
    scilv: [u8; 3],
    mcieb: u16,
    mcipd: u16,
    dma_mem: u32,
    dma_reg: u32,
    dma_len: u32,
    dma_exec: bool,
    dma_to_mem: bool,
    dma_gate: bool,
    /// Raw words for the DSP register area (stored only).
    dsp_regs: Vec<u16>,
    pub m68k_irq_level: u8,
    pub scu_irq: bool,
}

pub struct Scsp {
    pub core: ScspCore,
    pub cpu: M68k,
    pub cpu_enabled: bool,
    pub out: Vec<i16>,
}

impl Default for Scsp {
    fn default() -> Self {
        Self::new()
    }
}

impl ScspCore {
    fn new() -> Self {
        ScspCore {
            ram: vec![0; 0x80000],
            slots: [Slot::default(); 32],
            stack: [0; 64],
            stack_pos: 0,
            sample_counter: 0,
            lfsr: 1,
            kyonex: false,
            suppress: false,
            mvol: 0,
            dac18: false,
            mem4mb: false,
            rbl: 0,
            mslc: 0,
            timers: [Timer::default(); 3],
            scieb: 0,
            scipd: 0,
            scilv: [0; 3],
            mcieb: 0,
            mcipd: 0,
            dma_mem: 0,
            dma_reg: 0,
            dma_len: 0,
            dma_exec: false,
            dma_to_mem: false,
            dma_gate: false,
            dsp_regs: vec![0; 0x400],
            m68k_irq_level: 0,
            scu_irq: false,
        }
    }

    #[inline(always)]
    fn ram_read8(&self, a: u32) -> u8 {
        self.ram[(a & 0x7FFFF) as usize]
    }
    #[inline(always)]
    fn ram_read16(&self, a: u32) -> u16 {
        let i = (a & 0x7FFFE) as usize;
        u16::from_be_bytes([self.ram[i], self.ram[i + 1]])
    }

    fn set_interrupt(&mut self, n: u16) {
        self.scipd |= 1 << n;
        self.mcipd |= 1 << n;
        self.update_irqs();
    }

    fn update_irqs(&mut self) {
        let base = self.scipd & self.scieb;
        let mut m = (base as u8) | if base & !0xFF != 0 { 0x80 } else { 0 };
        let mut level = 0u8;
        if self.scilv[2] & m != 0 {
            level |= 4;
            m &= self.scilv[2];
        }
        if self.scilv[1] & m != 0 {
            level |= 2;
            m &= self.scilv[1];
        }
        if self.scilv[0] & m != 0 {
            level |= 1;
        }
        self.m68k_irq_level = level;
        self.scu_irq = self.mcipd & self.mcieb != 0;
    }

    pub fn reg_read16(&mut self, a: u32) -> u16 {
        let a = a & 0xFFE;
        if a < 0x400 {
            let s = (a >> 5) as usize;
            let r = ((a & 0x1F) >> 1) as usize;
            if r < 12 {
                return self.slots[s].read_reg(r);
            }
            return 0;
        }
        match a {
            0x400 => 0,

            0x404 => 0x0900,     // MIDI in empty, MIDI out empty
            0x408 => {
                let s = &self.slots[self.mslc as usize & 31];
                let eg = match s.eg {
                    Eg::Attack => 0,
                    Eg::Decay1 => 1,
                    Eg::Decay2 => 2,
                    Eg::Release => 3,
                };
                ((self.mslc as u16) << 11) | (((s.cur_sample >> 12) as u16 & 0xF) << 7) | (eg << 5) | ((s.cur_eg_level >> 5) & 0x1F)
            }
            0x416 => ((self.dma_exec as u16) << 12) | ((self.dma_to_mem as u16) << 13) | ((self.dma_gate as u16) << 14),
            0x418 | 0x41A | 0x41C => {
                let t = &self.timers[((a - 0x418) >> 1) as usize];
                ((t.interval as u16) << 8) | t.counter as u16
            }
            0x41E => self.scieb,
            0x420 => self.scipd,
            0x424 => self.scilv[0] as u16,
            0x426 => self.scilv[1] as u16,
            0x428 => self.scilv[2] as u16,
            0x42A => self.mcieb,
            0x42C => self.mcipd,
            _ if a >= 0x700 => self.dsp_regs[((a - 0x700) >> 1) as usize & 0x3FF],
            _ => 0,
        }
    }

    pub fn reg_write16(&mut self, a: u32, v: u16, mask: u16) {
        let a = a & 0xFFE;
        if a < 0x400 {
            let s = (a >> 5) as usize;
            let r = ((a & 0x1F) >> 1) as usize;
            if r < 12 {
                let old = self.slots[s].raw[r];
                let nv = (old & !mask) | (v & mask);
                self.slots[s].write_reg(r, nv);
                if r == 0 && mask & 0xFF00 != 0 && v & 0x1000 != 0 {
                    self.kyonex = true;
                }
            }
            return;
        }
        let cur = self.reg_read16(a);
        let nv = (cur & !mask) | (v & mask);
        match a {
            0x400 => {
                if mask & 0xFF != 0 {
                    self.mvol = (v & 0xF) as u8;
                }
                if mask & 0xFF00 != 0 {
                    self.dac18 = v & 0x100 != 0;
                    self.mem4mb = v & 0x200 != 0;
                }
            }
            0x402 => self.rbl = nv,
            0x408 => {
                if mask & 0xFF00 != 0 {
                    self.mslc = ((v >> 11) & 0x1F) as u8;
                }
            }
            0x412 => self.dma_mem = (self.dma_mem & 0x70000) | (nv as u32 & 0xFFFE),
            0x414 => {
                self.dma_mem = (self.dma_mem & 0xFFFF) | (((nv >> 12) as u32 & 7) << 16);
                self.dma_reg = (nv as u32) & 0xFFE;
            }
            0x416 => {
                if mask & 0xFF != 0 {
                    self.dma_len = (self.dma_len & 0xF00) | (v as u32 & 0xFE);
                }
                if mask & 0xFF00 != 0 {
                    self.dma_len = (self.dma_len & 0xFE) | (v as u32 & 0xF00);
                    self.dma_exec |= v & 0x1000 != 0;
                    self.dma_to_mem = v & 0x2000 != 0;
                    self.dma_gate = v & 0x4000 != 0;
                    self.execute_dma();
                }
            }
            0x418 | 0x41A | 0x41C => {
                let t = &mut self.timers[((a - 0x418) >> 1) as usize];
                if mask & 0xFF != 0 {
                    t.reload = v as u8;
                    t.do_reload = true;
                }
                if mask & 0xFF00 != 0 {
                    t.interval = ((v >> 8) & 7) as u8;
                }
            }
            0x41E => {
                self.scieb = nv & 0x7FF;
                self.update_irqs();
            }
            0x420 => {
                if mask & 0xFF != 0 {
                    self.scipd = (self.scipd & !0x20) | (v & 0x20);
                    self.update_irqs();
                }
            }
            0x422 => {
                self.scipd &= !(v & mask);
                self.update_irqs();
            }
            0x424 | 0x426 | 0x428 => {
                if mask & 0xFF != 0 {
                    self.scilv[((a - 0x424) >> 1) as usize] = v as u8;
                    self.update_irqs();
                }
            }
            0x42A => {
                self.mcieb = nv & 0x7FF;
                self.update_irqs();
            }
            0x42C => {
                if mask & 0xFF != 0 {
                    self.mcipd = (self.mcipd & !0x20) | (v & 0x20);
                    self.update_irqs();
                }
            }
            0x42E => {
                self.mcipd &= !(v & mask);
                self.update_irqs();
            }
            _ if a >= 0x700 => self.dsp_regs[((a - 0x700) >> 1) as usize & 0x3FF] = nv,
            _ => {}
        }
    }

    pub fn reg_read8(&mut self, a: u32) -> u8 {
        let w = self.reg_read16(a & !1);
        if a & 1 == 0 {
            (w >> 8) as u8
        } else {
            w as u8
        }
    }

    pub fn reg_write8(&mut self, a: u32, v: u8) {
        if a & 1 == 0 {
            self.reg_write16(a & !1, (v as u16) << 8, 0xFF00);
        } else {
            self.reg_write16(a & !1, v as u16, 0x00FF);
        }
    }

    fn execute_dma(&mut self) {
        let mut guard = 0;
        while self.dma_exec && guard < 0x1000 {
            guard += 1;
            if self.dma_to_mem {
                let v = if self.dma_gate { 0 } else { self.reg_read16(self.dma_reg) };
                let i = (self.dma_mem & 0x7FFFE) as usize;
                self.ram[i..i + 2].copy_from_slice(&v.to_be_bytes());
            } else {
                let v = if self.dma_gate { 0 } else { self.ram_read16(self.dma_mem) };
                self.reg_write16(self.dma_reg, v, 0xFFFF);
            }
            self.dma_mem = (self.dma_mem + 2) & 0x7FFFE;
            self.dma_reg = (self.dma_reg + 2) & 0xFFE;
            self.dma_len = self.dma_len.wrapping_sub(2) & 0xFFE;
            if self.dma_len == 0 {
                self.dma_exec = false;
                self.set_interrupt(INTR_DMA);
            }
        }
    }

    /// Generate one output sample.
    fn generate(&mut self, cdda: (i16, i16)) -> (i16, i16) {
        let mut out = [0i32; 2];
        let kyonex = std::mem::take(&mut self.kyonex);
        let counter = self.sample_counter + 1;
        for i in 0..32 {
            self.lfsr = (self.lfsr >> 1) | ((((self.lfsr >> 5) ^ self.lfsr) & 1) << 16);
            let lfsr = self.lfsr;
            let stack_base = self.stack_pos;
            let mod_x = self.stack[(stack_base + self.slots[i].mdxsl as usize) & 63];
            let mod_y = self.stack[(stack_base + self.slots[i].mdysl as usize) & 63];
            let mut suppress = self.suppress;
            let s = &mut self.slots[i];
            if kyonex {
                s.trigger_key();
            }

            // Pitch LFO
            let mut plfo = 0i32;
            if s.plfos != 0 {
                let st = s.lfo_step;
                let w: i32 = match s.plfows {
                    0 => (st as i8 as i32) & !1,
                    1 => {
                        if st < 128 {
                            126
                        } else {
                            -128
                        }
                    }
                    2 => {
                        let t = st.wrapping_add(64);
                        let v = if t < 128 { t as i32 * 2 - 128 } else { (255 - t as i32) * 2 - 128 };
                        v
                    }
                    _ => ((lfsr ^ 0x80) as u8 as i8 as i32) & !1,
                };
                plfo = ((w >> (7 - s.plfos as i32)) * (s.fns >> 4) as i32) >> 6;
            }
            s.lfo_cycles += 1;
            if s.lfo_cycles >= LFO_STEP[s.lfof as usize] {
                s.lfo_cycles = 0;
                s.lfo_step = s.lfo_step.wrapping_add(1);
            }
            if s.lfore {
                s.lfo_step = 0;
            }
            s.increment_phase(plfo);
            s.increment_sample_counter(&mut suppress);

            // Sample fetch
            let mut out_s: i32;
            match s.ssctl {
                0 => {
                    if s.active {
                        let modulation = if s.mdl >= 5 {
                            let zd = ((mod_x as i32 + mod_y as i32) & 0x3FFFFE) as i32;
                            (((zd << 5) >> (16 - s.mdl as i32)) << 16) >> 16
                        } else {
                            0
                        };
                        let cur = if s.reverse { !s.cur_sample } else { s.cur_sample } as u16;
                        let phase = if s.reverse { !s.cur_phase } else { s.cur_phase };
                        let mod_phase = ((phase >> 8) & 0x3F) as i32 + ((modulation & 0x1F) << 1);
                        let mod_int = ((modulation >> 5) << 21) >> 21;
                        let msk = s.mask();
                        let inc1 = ((((cur as i32 + mod_int + (mod_phase >> 6)) as u32) & msk) << 15) as i32 >> 15;
                        let inc2 = (((((cur.wrapping_add(1)) as i32 + mod_int + (mod_phase >> 6)) as u32) & msk) << 15) as i32 >> 15;
                        let (s1, s2) = if s.pcm8 {
                            let a1 = s.sa.wrapping_add(inc1 as u32);
                            let a2 = s.sa.wrapping_add(inc2 as u32);
                            ((self.ram[(a1 & 0x7FFFF) as usize] as i8 as i16) << 8, (self.ram[(a2 & 0x7FFFF) as usize] as i8 as i16) << 8)
                        } else {
                            let b = s.sa & !1;
                            let a1 = (b.wrapping_add((inc1 as u32) << 1) & 0x7FFFE) as usize;
                            let a2 = (b.wrapping_add((inc2 as u32) << 1) & 0x7FFFE) as usize;
                            (i16::from_be_bytes([self.ram[a1], self.ram[a1 + 1]]), i16::from_be_bytes([self.ram[a2], self.ram[a2 + 1]]))
                        };
                        let s1 = (s1 as u16 ^ s.sxor) as i16 as i32;
                        let s2 = (s2 as u16 ^ s.sxor) as i16 as i32;
                        let frac = mod_phase & 0x3F;
                        out_s = s1 + (((s2 - s1) * frac) >> 6);
                    } else {
                        out_s = 0;
                    }
                }
                1 => out_s = ((((lfsr & 0xFF) << 8) as u16) ^ s.sxor) as i16 as i32,
                _ => out_s = 0,
            }

            // Amplitude LFO
            let mut alfo = 0u32;
            if s.alfos != 0 {
                let st = s.lfo_step;
                alfo = match s.alfows {
                    0 => (st & !1) as u32,
                    1 => {
                        if st < 128 {
                            0
                        } else {
                            0xFE
                        }
                    }
                    2 => {
                        if st < 128 {
                            st as u32 * 2
                        } else {
                            (255 - st as u32) * 2
                        }
                    }
                    _ => (lfsr as u8 & !1) as u32,
                };
                alfo >>= 7 - s.alfos;
            }
            s.increment_eg(counter);

            if s.ssctl == 0 && !s.active {
                out_s = if s.cur_eg_level < 0x3C0 { s.sxor as i16 as i32 } else { 0 };
            } else if !s.sdir {
                let fl = (alfo + s.cur_eg_level as u32 + ((s.tl as u32) << 2)).min(0x3FF);
                out_s = (out_s * (((fl & 0x3F) ^ 0x7F) as i32)) >> ((fl >> 6) + 7);
            }
            s.output = out_s.clamp(-32768, 32767) as i16;
            self.suppress = suppress;

            let (disdl, dipan, stwinh, o) = (s.disdl, s.dipan, s.stwinh, s.output);
            if !stwinh {
                self.stack[(stack_base) & 63] = o;
            }
            self.stack_pos = (self.stack_pos + 1) & 63;
            add_output(&mut out, o as i32, disdl, dipan);
        }
        // CD audio enters through EXTS (slots 16/17 effect send).
        let (l_sdl, l_pan) = (self.slots[16].efsdl, self.slots[16].efpan);
        let (r_sdl, r_pan) = (self.slots[17].efsdl, self.slots[17].efpan);
        add_output(&mut out, cdda.0 as i32, l_sdl, l_pan);
        add_output(&mut out, cdda.1 as i32, r_sdl, r_pan);

        let mv = self.mvol;
        let apply = |o: i32| -> i32 {
            if mv == 0 {
                return 0;
            }
            let m = (mv ^ 0xF) as u32;
            let mut o = o << 8;
            o >>= m >> 1;
            if m & 1 != 0 {
                o -= o >> 2;
            }
            o >> 8
        };
        let l = apply(out[0]).clamp(-32768, 32767) as i16;
        let r = apply(out[1]).clamp(-32768, 32767) as i16;

        self.sample_counter += 1;
        for i in 0..3 {
            let mask = (1u64 << self.timers[i].interval) - 1;
            if self.sample_counter & mask == 0 {
                let t = &mut self.timers[i];
                if t.do_reload {
                    t.counter = t.reload;
                    t.do_reload = false;
                } else {
                    t.counter = t.counter.wrapping_add(1);
                }
                if t.counter == 0xFF {
                    self.set_interrupt(INTR_TIMER_A + i as u16);
                }
            }
        }
        self.set_interrupt(INTR_SAMPLE);
        (l, r)
    }
}

fn add_output(out: &mut [i32; 2], o: i32, sdl: u8, pan: u8) {
    if sdl == 0 {
        return;
    }
    let mut v = o << 14;
    v >>= sdl ^ 7;
    let amt = pan & 0xF;
    let pv = if amt == 0xF {
        0
    } else {
        let mut p = v >> (amt >> 1);
        if amt & 1 != 0 {
            p -= p >> 2;
        }
        p
    };
    if pan & 0x10 != 0 {
        out[0] += v >> 14;
        out[1] += pv >> 14;
    } else {
        out[0] += pv >> 14;
        out[1] += v >> 14;
    }
}

impl M68kBus for ScspCore {
    fn read8(&mut self, a: u32) -> u8 {
        if a < 0x100000 {
            self.ram_read8(a)
        } else if (0x100000..0x100C00).contains(&a) {
            self.reg_read8(a)
        } else {
            0
        }
    }
    fn read16(&mut self, a: u32) -> u16 {
        if a < 0x100000 {
            self.ram_read16(a)
        } else if (0x100000..0x100C00).contains(&a) {
            self.reg_read16(a)
        } else {
            0
        }
    }
    fn write8(&mut self, a: u32, v: u8) {
        if a < 0x100000 {
            self.ram[(a & 0x7FFFF) as usize] = v;
        } else if (0x100000..0x100C00).contains(&a) {
            self.reg_write8(a, v);
        }
    }
    fn write16(&mut self, a: u32, v: u16) {
        if a < 0x100000 {
            let i = (a & 0x7FFFE) as usize;
            self.ram[i..i + 2].copy_from_slice(&v.to_be_bytes());
        } else if (0x100000..0x100C00).contains(&a) {
            self.reg_write16(a, v, 0xFFFF);
        }
    }
}

impl Scsp {
    pub fn new() -> Self {
        Scsp { core: ScspCore::new(), cpu: M68k::new(), cpu_enabled: false, out: Vec::with_capacity(4096) }
    }

    pub fn reset(&mut self) {
        let ram = std::mem::take(&mut self.core.ram);
        self.core = ScspCore::new();
        self.core.ram = ram;
        self.core.ram.fill(0);
        self.cpu = M68k::new();
        self.cpu_enabled = false;
        self.out.clear();
    }

    /// SH-2 side: turn the sound CPU on (SNDON) or off (SNDOFF).
    pub fn set_cpu_enabled(&mut self, on: bool) {
        if on && !self.cpu_enabled {
            self.cpu.reset(&mut self.core);
        }
        self.cpu_enabled = on;
    }

    /// Run one sample period (68k + sound generation).
    pub fn step_sample(&mut self, cdda: (i16, i16)) {
        if self.cpu_enabled {
            self.cpu.irq_level = self.core.m68k_irq_level;
            self.cpu.run(&mut self.core, M68K_CYCLES_PER_SAMPLE);
        }
        let (l, r) = self.core.generate(cdda);
        self.out.push(l);
        self.out.push(r);
    }

    pub fn scu_irq(&self) -> bool {
        self.core.scu_irq
    }
}
