//! Hitachi SH7604 (SH-2) interpreter with its on-chip peripherals
//! (interrupt controller, DIVU, FRT, WDT, DMAC, BSC/cache registers).

pub trait Sh2Bus {
    fn read8(&mut self, addr: u32) -> u8;
    fn read16(&mut self, addr: u32) -> u16;
    fn read32(&mut self, addr: u32) -> u32;
    fn write8(&mut self, addr: u32, v: u8);
    fn write16(&mut self, addr: u32, v: u16);
    fn write32(&mut self, addr: u32, v: u32);
    /// External interrupt level (IRL pins) seen by this CPU.
    fn irl(&self, master: bool) -> u8;
    /// External vector fetch (acknowledges the interrupt).
    fn irq_ack(&mut self, master: bool) -> u8;
    /// Extra wait-state cycles accumulated by the last accesses; reset on read.
    fn take_wait(&mut self) -> u32;
}

const SR_T: u32 = 0x001;
const SR_S: u32 = 0x002;
const SR_Q: u32 = 0x100;
const SR_M: u32 = 0x200;
const SR_MASK: u32 = 0x3F3;

#[derive(Clone, Default)]
struct Frt {
    tier: u8,
    ftcsr: u8,
    frc: u16,
    ocra: u16,
    ocrb: u16,
    tcr: u8,
    tocr: u8,
    ficr: u16,
    temp: u8,
    accum: u32,
}

#[derive(Clone, Default)]
struct Wdt {
    wtcsr: u8,
    wtcnt: u8,
    rstcsr: u8,
    accum: u32,
}

#[derive(Clone, Copy, Default)]
struct DmaChan {
    sar: u32,
    dar: u32,
    tcr: u32,
    chcr: u32,
    vcr: u8,
    chcr_te_read: bool,
}

#[derive(Clone)]
pub struct Sh2 {
    pub r: [u32; 16],
    pub pc: u32,
    pub pr: u32,
    pub sr: u32,
    pub gbr: u32,
    pub vbr: u32,
    pub mach: u32,
    pub macl: u32,
    /// Address of the instruction being executed + 4 (pipeline PC).
    exec_pc: u32,
    pub master: bool,
    pub cycles: i64,
    sleeping: bool,
    pub nmi_pending: bool,
    nmi_line: bool,
    /// Print non-interrupt exceptions to stderr (debugging).
    pub trace: bool,
    /// Print every CPU write to this longword address, 0 = off (debugging).
    pub watch: u32,
    /// Print accepted interrupts to stderr (debugging).
    pub trace_irq: bool,

    // Cache data array used as RAM (0xC0000000).
    cache_ram: Box<[u8; 4096]>,

    // On-chip interrupt controller
    ipra: u16,
    iprb: u16,
    vcra: u16,
    vcrb: u16,
    vcrc: u16,
    vcrd: u16,
    vcrwdt: u16,
    vcrdiv: u32,
    icr: u16,

    // DIVU
    dvsr: u32,
    dvdnt: u32,
    dvcr: u32,
    dvdnth: u32,
    dvdntl: u32,
    dvdntl_shadow: u32,
    dvdnth_shadow: u32,

    frt: Frt,
    wdt: Wdt,
    dma: [DmaChan; 2],
    dmaor: u32,

    // BSC / misc
    bcr1: u32,
    bcr2: u32,
    wcr: u32,
    mcr: u32,
    rtcsr: u32,
    rtcnt: u32,
    rtcor: u32,
    sbycr: u8,
    ccr: u8,
    pub frt_input_capture: bool,
    dma_pending: bool,
    on_chip_irq_dirty: bool,
    on_chip_level: u8,
    on_chip_vector: u8,
}

impl Sh2 {
    pub fn new(master: bool) -> Self {
        let mut s = Sh2 {
            r: [0; 16],
            pc: 0,
            pr: 0,
            sr: 0xF0,
            gbr: 0,
            vbr: 0,
            mach: 0,
            macl: 0,
            exec_pc: 0,
            master,
            cycles: 0,
            sleeping: false,
            nmi_pending: false,
            nmi_line: true,
            trace: false,
            watch: 0,
            trace_irq: false,
            cache_ram: Box::new([0; 4096]),
            ipra: 0,
            iprb: 0,
            vcra: 0,
            vcrb: 0,
            vcrc: 0,
            vcrd: 0,
            vcrwdt: 0,
            vcrdiv: 0,
            icr: 0,
            dvsr: 0,
            dvdnt: 0,
            dvcr: 0,
            dvdnth: 0,
            dvdntl: 0,
            dvdntl_shadow: 0,
            dvdnth_shadow: 0,
            frt: Frt::default(),
            wdt: Wdt::default(),
            dma: [DmaChan::default(); 2],
            dmaor: 0,
            bcr1: 0x03F0,
            bcr2: 0xFC,
            wcr: 0xAAFF,
            mcr: 0,
            rtcsr: 0,
            rtcnt: 0,
            rtcor: 0,
            sbycr: 0,
            ccr: 0,
            frt_input_capture: false,
            dma_pending: false,
            on_chip_irq_dirty: true,
            on_chip_level: 0,
            on_chip_vector: 0,
        };
        s.reset_onchip();
        s
    }

    fn reset_onchip(&mut self) {
        self.ipra = 0;
        self.iprb = 0;
        self.vcra = 0;
        self.vcrb = 0;
        self.vcrc = 0;
        self.vcrd = 0;
        self.vcrwdt = 0;
        self.vcrdiv = 0;
        self.icr = 0;
        self.dvcr = 0;
        self.frt = Frt { tier: 0x01, ftcsr: 0, frc: 0, ocra: 0xFFFF, ocrb: 0xFFFF, tcr: 0, tocr: 0xE0, ficr: 0, temp: 0, accum: 0 };
        self.wdt = Wdt { wtcsr: 0x18, wtcnt: 0, rstcsr: 0x1F, accum: 0 };
        self.dma = [DmaChan::default(); 2];
        self.dmaor = 0;
        self.ccr = 0;
        self.sbycr = 0;
        self.on_chip_irq_dirty = true;
    }

    pub fn reset<B: Sh2Bus>(&mut self, bus: &mut B) {
        self.reset_onchip();
        self.sr = 0xF0;
        self.vbr = 0;
        self.sleeping = false;
        self.nmi_pending = false;
        self.pc = bus.read32(self.vbr);
        self.r[15] = bus.read32(self.vbr + 4);
        let _ = bus.take_wait();
    }

    /// Pulse the NMI line (falling edge with ICR.NMIE=0 triggers).
    pub fn set_nmi(&mut self, level: bool) {
        let nmie = self.icr & 0x0100 != 0;
        let edge = if nmie { !self.nmi_line && level } else { self.nmi_line && !level };
        self.nmi_line = level;
        if edge {
            self.nmi_pending = true;
        }
    }

    #[inline(always)]
    fn t(&self) -> bool {
        self.sr & SR_T != 0
    }
    #[inline(always)]
    fn set_t(&mut self, v: bool) {
        self.sr = (self.sr & !SR_T) | v as u32;
    }

    // ------------------------------------------------------------------
    // Memory access
    // ------------------------------------------------------------------

    #[inline(always)]
    fn rd8<B: Sh2Bus>(&mut self, bus: &mut B, a: u32) -> u8 {
        match a >> 29 {
            0 | 1 | 4 | 5 => bus.read8(a & 0x07FF_FFFF),
            6 => self.cache_ram[(a & 0xFFF) as usize],
            7 => self.onchip_read8(a),
            _ => 0,
        }
    }
    #[inline(always)]
    fn rd16<B: Sh2Bus>(&mut self, bus: &mut B, a: u32) -> u16 {
        match a >> 29 {
            0 | 1 | 4 | 5 => bus.read16(a & 0x07FF_FFFE),
            6 => {
                let i = (a & 0xFFE) as usize;
                u16::from_be_bytes([self.cache_ram[i], self.cache_ram[i + 1]])
            }
            7 => self.onchip_read16(a),
            _ => 0,
        }
    }
    #[inline(always)]
    fn rd32<B: Sh2Bus>(&mut self, bus: &mut B, a: u32) -> u32 {
        match a >> 29 {
            0 | 1 | 4 | 5 => bus.read32(a & 0x07FF_FFFC),
            6 => {
                let i = (a & 0xFFC) as usize;
                u32::from_be_bytes(self.cache_ram[i..i + 4].try_into().unwrap())
            }
            7 => self.onchip_read32(a),
            _ => 0,
        }
    }
    #[inline(always)]
    fn wr8<B: Sh2Bus>(&mut self, bus: &mut B, a: u32, v: u8) {
        self.check_watch(a, v as u32);
        match a >> 29 {
            0 | 1 | 4 | 5 => bus.write8(a & 0x07FF_FFFF, v),
            6 => self.cache_ram[(a & 0xFFF) as usize] = v,
            7 => self.onchip_write8(a, v),
            _ => {}
        }
    }
    #[inline(always)]
    fn wr16<B: Sh2Bus>(&mut self, bus: &mut B, a: u32, v: u16) {
        self.check_watch(a, v as u32);
        match a >> 29 {
            0 | 1 | 4 | 5 => bus.write16(a & 0x07FF_FFFE, v),
            6 => {
                let i = (a & 0xFFE) as usize;
                self.cache_ram[i..i + 2].copy_from_slice(&v.to_be_bytes());
            }
            7 => self.onchip_write16(a, v),
            _ => {}
        }
    }
    #[inline(always)]
    fn wr32<B: Sh2Bus>(&mut self, bus: &mut B, a: u32, v: u32) {
        self.check_watch(a, v);
        match a >> 29 {
            0 | 1 | 4 | 5 => bus.write32(a & 0x07FF_FFFC, v),
            6 => {
                let i = (a & 0xFFC) as usize;
                self.cache_ram[i..i + 4].copy_from_slice(&v.to_be_bytes());
            }
            7 => self.onchip_write32(a, v),
            _ => {}
        }
    }

    // ------------------------------------------------------------------
    // Execution
    // ------------------------------------------------------------------

    /// Run until `self.cycles` reaches `target`.
    pub fn run<B: Sh2Bus>(&mut self, bus: &mut B, target: i64) {
        while self.cycles < target {
            let start = self.cycles;
            if self.check_interrupts(bus) {
                self.cycles += 13;
            }
            if self.sleeping {
                // Skip ahead in small steps while waiting for an interrupt.
                self.cycles = target.min(self.cycles + 32);
            } else {
                let op = self.rd16(bus, self.pc);
                self.exec_pc = self.pc.wrapping_add(4);
                self.pc = self.pc.wrapping_add(2);
                self.cycles += 1;
                self.execute(bus, op);
                self.cycles += bus.take_wait() as i64;
                if self.dma_pending {
                    self.run_dma(bus);
                }
            }
            let elapsed = (self.cycles - start) as u32;
            self.tick_timers(elapsed);
        }
    }

    fn tick_timers(&mut self, cycles: u32) {
        // FRT
        let div = match self.frt.tcr & 3 {
            0 => 8,
            1 => 32,
            2 => 128,
            _ => 0,
        };
        if div != 0 {
            self.frt.accum += cycles;
            if self.frt.accum >= div {
                let ticks = self.frt.accum / div;
                self.frt.accum %= div;
                self.frt_advance(ticks);
            }
        }
        // WDT
        if self.wdt.wtcsr & 0x20 != 0 {
            const DIVS: [u32; 8] = [2, 64, 128, 256, 512, 1024, 4096, 8192];
            let div = DIVS[(self.wdt.wtcsr & 7) as usize];
            self.wdt.accum += cycles;
            while self.wdt.accum >= div {
                self.wdt.accum -= div;
                self.wdt.wtcnt = self.wdt.wtcnt.wrapping_add(1);
                if self.wdt.wtcnt == 0 {
                    if self.wdt.wtcsr & 0x40 == 0 {
                        self.wdt.wtcsr |= 0x80;
                        self.on_chip_irq_dirty = true;
                    } else {
                        // Watchdog mode reset: not emulated, just flag overflow.
                        self.wdt.rstcsr |= 0x80;
                    }
                }
            }
        }
        if self.frt_input_capture {
            self.frt_input_capture = false;
            self.frt.ficr = self.frt.frc;
            self.frt.ftcsr |= 0x80;
            self.on_chip_irq_dirty = true;
        }
    }

    fn frt_advance(&mut self, ticks: u32) {
        let old = self.frt.frc as u32;
        let new = old + ticks;
        let a = self.frt.ocra as u32;
        let b = self.frt.ocrb as u32;
        let mut frc = new;
        if old < a && new >= a {
            self.frt.ftcsr |= 0x08;
            self.on_chip_irq_dirty = true;
            if self.frt.ftcsr & 0x01 != 0 {
                frc = new - a;
            }
        }
        if old < b && new >= b {
            self.frt.ftcsr |= 0x04;
            self.on_chip_irq_dirty = true;
        }
        if frc > 0xFFFF {
            self.frt.ftcsr |= 0x02;
            self.on_chip_irq_dirty = true;
        }
        self.frt.frc = frc as u16;
    }

    pub fn trigger_frt_input_capture(&mut self) {
        self.frt_input_capture = true;
    }

    fn update_on_chip_irq(&mut self) {
        self.on_chip_irq_dirty = false;
        let mut level = 0u8;
        let mut vector = 0u8;
        let mut consider = |lvl: u8, vec: u8| {
            if lvl > level {
                level = lvl;
                vector = vec;
            }
        };
        // DIVU overflow
        if self.dvcr & 3 == 3 {
            consider(((self.ipra >> 12) & 0xF) as u8, (self.vcrdiv & 0x7F) as u8);
        }
        // DMAC
        let dma_lvl = ((self.ipra >> 8) & 0xF) as u8;
        for ch in 0..2 {
            let c = &self.dma[ch];
            if c.chcr & 0x6 == 0x6 {
                consider(dma_lvl, c.vcr & 0x7F);
            }
        }
        // WDT interval
        if self.wdt.wtcsr & 0xC0 == 0x80 {
            consider(((self.ipra >> 4) & 0xF) as u8, ((self.vcrwdt >> 8) & 0x7F) as u8);
        }
        // FRT
        let frt_lvl = ((self.iprb >> 8) & 0xF) as u8;
        let f = &self.frt;
        if f.ftcsr & f.tier & 0x80 != 0 {
            consider(frt_lvl, ((self.vcrc >> 8) & 0x7F) as u8);
        } else if f.ftcsr & f.tier & 0x0C != 0 {
            consider(frt_lvl, (self.vcrc & 0x7F) as u8);
        } else if f.ftcsr & f.tier & 0x02 != 0 {
            consider(frt_lvl, ((self.vcrd >> 8) & 0x7F) as u8);
        }
        self.on_chip_level = level;
        self.on_chip_vector = vector;
    }

    fn check_interrupts<B: Sh2Bus>(&mut self, bus: &mut B) -> bool {
        if self.nmi_pending {
            self.nmi_pending = false;
            self.dmaor |= 2;
            self.enter_exception(bus, 11, Some(15));
            return true;
        }
        if self.on_chip_irq_dirty {
            self.update_on_chip_irq();
        }
        let imask = ((self.sr >> 4) & 0xF) as u8;
        let ext = bus.irl(self.master);
        if ext <= imask && self.on_chip_level <= imask {
            return false;
        }
        if ext > self.on_chip_level {
            let vec = bus.irq_ack(self.master);
            self.enter_exception(bus, vec as u32, Some(ext));
        } else {
            let lvl = self.on_chip_level;
            let vec = self.on_chip_vector;
            self.enter_exception(bus, vec as u32, Some(lvl));
        }
        true
    }

    #[inline(always)]
    fn check_watch(&self, a: u32, v: u32) {
        if self.watch != 0 && (a & 0x07FF_FFFC) == (self.watch & 0x07FF_FFFC) {
            eprintln!("SH2{} write {a:08X} = {v:X} at pc={:08X} pr={:08X} sr={:03X}", if self.master { 'M' } else { 'S' }, self.pc, self.pr, self.sr);
        }
    }

    fn enter_exception<B: Sh2Bus>(&mut self, bus: &mut B, vector: u32, level: Option<u8>) {
        if self.trace && level.is_none() {
            eprintln!("SH2{} exception vector {vector} at pc={:08X} pr={:08X}", if self.master { 'M' } else { 'S' }, self.pc, self.pr);
        }
        if let (true, Some(l)) = (self.trace_irq, level) {
            eprintln!("SH2{} irq vector {vector:02X} level {l} at pc={:08X} sr={:03X}", if self.master { 'M' } else { 'S' }, self.pc, self.sr);
        }
        self.sleeping = false;
        let sp = self.r[15].wrapping_sub(4);
        self.wr32(bus, sp, self.sr);
        let sp = sp.wrapping_sub(4);
        self.wr32(bus, sp, self.pc);
        self.r[15] = sp;
        if let Some(l) = level {
            self.sr = (self.sr & !0xF0) | ((l.min(15) as u32) << 4);
        }
        self.pc = self.rd32(bus, self.vbr.wrapping_add(vector << 2));
    }

    #[inline(always)]
    fn delay_slot<B: Sh2Bus>(&mut self, bus: &mut B, target: u32) {
        let slot_addr = self.pc;
        let op = self.rd16(bus, slot_addr);
        self.exec_pc = target.wrapping_add(2);
        self.pc = slot_addr.wrapping_add(2);
        self.cycles += 1;
        self.execute(bus, op);
        self.pc = target;
    }

    #[inline(always)]
    fn execute<B: Sh2Bus>(&mut self, bus: &mut B, op: u16) {
        let n = ((op >> 8) & 0xF) as usize;
        let m = ((op >> 4) & 0xF) as usize;
        match op >> 12 {
            0x0 => self.op0(bus, op, n, m),
            0x1 => {
                let a = self.r[n].wrapping_add(((op & 0xF) as u32) << 2);
                self.wr32(bus, a, self.r[m]);
            }
            0x2 => self.op2(bus, op, n, m),
            0x3 => self.op3(op, n, m),
            0x4 => self.op4(bus, op, n, m),
            0x5 => {
                let a = self.r[m].wrapping_add(((op & 0xF) as u32) << 2);
                self.r[n] = self.rd32(bus, a);
            }
            0x6 => self.op6(bus, op, n, m),
            0x7 => self.r[n] = self.r[n].wrapping_add(op as u8 as i8 as u32),
            0x8 => self.op8(bus, op),
            0x9 => {
                let a = self.exec_pc.wrapping_add(((op & 0xFF) as u32) << 1);
                self.r[n] = self.rd16(bus, a) as i16 as u32;
            }
            0xA => {
                let target = self.exec_pc.wrapping_add((((op & 0xFFF) as i16) << 4 >> 3) as u32);
                self.cycles += 1;
                self.delay_slot(bus, target);
            }
            0xB => {
                let target = self.exec_pc.wrapping_add((((op & 0xFFF) as i16) << 4 >> 3) as u32);
                self.pr = self.exec_pc;
                self.cycles += 1;
                self.delay_slot(bus, target);
            }
            0xC => self.opc(bus, op, n),
            0xD => {
                let a = (self.exec_pc & !3).wrapping_add(((op & 0xFF) as u32) << 2);
                self.r[n] = self.rd32(bus, a);
            }
            0xE => self.r[n] = op as u8 as i8 as u32,
            _ => self.illegal(bus),
        }
    }

    fn illegal<B: Sh2Bus>(&mut self, bus: &mut B) {
        // PC saved points at the illegal instruction.
        self.pc = self.pc.wrapping_sub(2);
        self.enter_exception(bus, 4, None);
    }

    fn op0<B: Sh2Bus>(&mut self, bus: &mut B, op: u16, n: usize, m: usize) {
        match op & 0xF {
            0x2 => match m {
                0 => self.r[n] = self.sr,
                1 => self.r[n] = self.gbr,
                2 => self.r[n] = self.vbr,
                _ => self.illegal(bus),
            },
            0x3 => match m {
                0 => {
                    // BSRF
                    let target = self.exec_pc.wrapping_add(self.r[n]);
                    self.pr = self.exec_pc;
                    self.cycles += 1;
                    self.delay_slot(bus, target);
                }
                2 => {
                    // BRAF
                    let target = self.exec_pc.wrapping_add(self.r[n]);
                    self.cycles += 1;
                    self.delay_slot(bus, target);
                }
                _ => self.illegal(bus),
            },
            0x4 => {
                let a = self.r[n].wrapping_add(self.r[0]);
                self.wr8(bus, a, self.r[m] as u8);
            }
            0x5 => {
                let a = self.r[n].wrapping_add(self.r[0]);
                self.wr16(bus, a, self.r[m] as u16);
            }
            0x6 => {
                let a = self.r[n].wrapping_add(self.r[0]);
                self.wr32(bus, a, self.r[m]);
            }
            0x7 => {
                self.macl = self.r[n].wrapping_mul(self.r[m]);
                self.cycles += 1;
            }
            0x8 => match op {
                0x0008 => self.sr &= !SR_T,
                0x0018 => self.sr |= SR_T,
                0x0028 => {
                    self.mach = 0;
                    self.macl = 0;
                }
                _ => self.illegal(bus),
            },
            0x9 => match op & 0xFF {
                0x09 => {}
                0x19 => self.sr &= !(SR_M | SR_Q | SR_T),
                0x29 => self.r[n] = self.sr & SR_T,
                _ => self.illegal(bus),
            },
            0xA => match m {
                0 => self.r[n] = self.mach,
                1 => self.r[n] = self.macl,
                2 => self.r[n] = self.pr,
                _ => self.illegal(bus),
            },
            0xB => match op {
                0x000B => {
                    let target = self.pr;
                    self.cycles += 1;
                    self.delay_slot(bus, target);
                }
                0x001B => {
                    self.sleeping = true;
                    self.cycles += 2;
                }
                0x002B => {
                    let sp = self.r[15];
                    let new_pc = self.rd32(bus, sp);
                    let new_sr = self.rd32(bus, sp.wrapping_add(4));
                    self.r[15] = sp.wrapping_add(8);
                    self.cycles += 3;
                    self.delay_slot(bus, new_pc);
                    self.sr = new_sr & SR_MASK;
                }
                _ => self.illegal(bus),
            },
            0xC => {
                let a = self.r[m].wrapping_add(self.r[0]);
                self.r[n] = self.rd8(bus, a) as i8 as u32;
            }
            0xD => {
                let a = self.r[m].wrapping_add(self.r[0]);
                self.r[n] = self.rd16(bus, a) as i16 as u32;
            }
            0xE => {
                let a = self.r[m].wrapping_add(self.r[0]);
                self.r[n] = self.rd32(bus, a);
            }
            0xF => self.mac_l(bus, n, m),
            _ => self.illegal(bus),
        }
    }

    fn mac_l<B: Sh2Bus>(&mut self, bus: &mut B, n: usize, m: usize) {
        let vn = self.rd32(bus, self.r[n]) as i32 as i64;
        self.r[n] = self.r[n].wrapping_add(4);
        let vm = self.rd32(bus, self.r[m]) as i32 as i64;
        self.r[m] = self.r[m].wrapping_add(4);
        let mul = vn.wrapping_mul(vm);
        let mac = (((self.mach as u64) << 32) | self.macl as u64) as i64;
        let mut res = mac.wrapping_add(mul);
        if self.sr & SR_S != 0 {
            const MAX: i64 = 0x0000_7FFF_FFFF_FFFF;
            const MIN: i64 = -0x0000_8000_0000_0000;
            res = res.clamp(MIN, MAX);
        }
        self.mach = (res >> 32) as u32;
        self.macl = res as u32;
        self.cycles += 2;
    }

    fn mac_w<B: Sh2Bus>(&mut self, bus: &mut B, n: usize, m: usize) {
        let vn = self.rd16(bus, self.r[n]) as i16 as i64;
        self.r[n] = self.r[n].wrapping_add(2);
        let vm = self.rd16(bus, self.r[m]) as i16 as i64;
        self.r[m] = self.r[m].wrapping_add(2);
        let mul = vn * vm;
        if self.sr & SR_S != 0 {
            let res = self.macl as i32 as i64 + mul;
            if res > i32::MAX as i64 {
                self.macl = 0x7FFF_FFFF;
                self.mach |= 1;
            } else if res < i32::MIN as i64 {
                self.macl = 0x8000_0000;
                self.mach |= 1;
            } else {
                self.macl = res as u32;
            }
        } else {
            let mac = (((self.mach as u64) << 32) | self.macl as u64) as i64;
            let res = mac.wrapping_add(mul);
            self.mach = (res >> 32) as u32;
            self.macl = res as u32;
        }
        self.cycles += 2;
    }

    fn op2<B: Sh2Bus>(&mut self, bus: &mut B, op: u16, n: usize, m: usize) {
        match op & 0xF {
            0x0 => self.wr8(bus, self.r[n], self.r[m] as u8),
            0x1 => self.wr16(bus, self.r[n], self.r[m] as u16),
            0x2 => self.wr32(bus, self.r[n], self.r[m]),
            0x4 => {
                let v = self.r[m] as u8;
                let a = self.r[n].wrapping_sub(1);
                self.wr8(bus, a, v);
                self.r[n] = a;
            }
            0x5 => {
                let v = self.r[m] as u16;
                let a = self.r[n].wrapping_sub(2);
                self.wr16(bus, a, v);
                self.r[n] = a;
            }
            0x6 => {
                let v = self.r[m];
                let a = self.r[n].wrapping_sub(4);
                self.wr32(bus, a, v);
                self.r[n] = a;
            }
            0x7 => {
                let q = self.r[n] & 0x8000_0000 != 0;
                let mm = self.r[m] & 0x8000_0000 != 0;
                self.sr &= !(SR_Q | SR_M | SR_T);
                if q {
                    self.sr |= SR_Q;
                }
                if mm {
                    self.sr |= SR_M;
                }
                self.set_t(q != mm);
            }
            0x8 => {
                let v = self.r[n] & self.r[m] == 0;
                self.set_t(v);
            }
            0x9 => self.r[n] &= self.r[m],
            0xA => self.r[n] ^= self.r[m],
            0xB => self.r[n] |= self.r[m],
            0xC => {
                let t = self.r[n] ^ self.r[m];
                let v = t & 0xFF00_0000 == 0 || t & 0x00FF_0000 == 0 || t & 0x0000_FF00 == 0 || t & 0xFF == 0;
                self.set_t(v);
            }
            0xD => self.r[n] = (self.r[n] >> 16) | (self.r[m] << 16),
            0xE => {
                self.macl = (self.r[n] as u16 as u32).wrapping_mul(self.r[m] as u16 as u32);
            }
            0xF => {
                self.macl = ((self.r[n] as i16 as i32).wrapping_mul(self.r[m] as i16 as i32)) as u32;
            }
            _ => self.illegal(bus),
        }
    }

    fn op3(&mut self, op: u16, n: usize, m: usize) {
        let rn = self.r[n];
        let rm = self.r[m];
        match op & 0xF {
            0x0 => self.set_t(rn == rm),
            0x2 => self.set_t(rn >= rm),
            0x3 => self.set_t(rn as i32 >= rm as i32),
            0x4 => self.div1(n, m),
            0x5 => {
                let r = rn as u64 * rm as u64;
                self.mach = (r >> 32) as u32;
                self.macl = r as u32;
                self.cycles += 2;
            }
            0x6 => self.set_t(rn > rm),
            0x7 => self.set_t(rn as i32 > rm as i32),
            0x8 => self.r[n] = rn.wrapping_sub(rm),
            0xA => {
                let t = self.t() as u32;
                let tmp1 = rn.wrapping_sub(rm);
                let res = tmp1.wrapping_sub(t);
                self.r[n] = res;
                self.set_t(rn < tmp1 || tmp1 < res);
            }
            0xB => {
                let (res, ov) = (rn as i32).overflowing_sub(rm as i32);
                self.r[n] = res as u32;
                self.set_t(ov);
            }
            0xC => self.r[n] = rn.wrapping_add(rm),
            0xD => {
                let r = (rn as i32 as i64).wrapping_mul(rm as i32 as i64);
                self.mach = (r >> 32) as u32;
                self.macl = r as u32;
                self.cycles += 2;
            }
            0xE => {
                let t = self.t() as u32;
                let tmp1 = rn.wrapping_add(rm);
                let res = tmp1.wrapping_add(t);
                self.r[n] = res;
                self.set_t(tmp1 < rn || res < tmp1);
            }
            0xF => {
                let (res, ov) = (rn as i32).overflowing_add(rm as i32);
                self.r[n] = res as u32;
                self.set_t(ov);
            }
            _ => {
                // 0x1, 0x9: illegal; treat as NOP to stay robust.
            }
        }
    }

    fn div1(&mut self, n: usize, m: usize) {
        let old_q = self.sr & SR_Q != 0;
        let mflag = self.sr & SR_M != 0;
        let mut q = self.r[n] & 0x8000_0000 != 0;
        let tmp2 = self.r[m];
        self.r[n] = (self.r[n] << 1) | self.t() as u32;
        let tmp0 = self.r[n];
        if !old_q {
            if !mflag {
                self.r[n] = self.r[n].wrapping_sub(tmp2);
                let tmp1 = self.r[n] > tmp0;
                q = if q { !tmp1 } else { tmp1 };
            } else {
                self.r[n] = self.r[n].wrapping_add(tmp2);
                let tmp1 = self.r[n] < tmp0;
                q = if q { tmp1 } else { !tmp1 };
            }
        } else if !mflag {
            self.r[n] = self.r[n].wrapping_add(tmp2);
            let tmp1 = self.r[n] < tmp0;
            q = if q { !tmp1 } else { tmp1 };
        } else {
            self.r[n] = self.r[n].wrapping_sub(tmp2);
            let tmp1 = self.r[n] > tmp0;
            q = if q { tmp1 } else { !tmp1 };
        }
        if q {
            self.sr |= SR_Q;
        } else {
            self.sr &= !SR_Q;
        }
        self.set_t(q == mflag);
    }

    fn op4<B: Sh2Bus>(&mut self, bus: &mut B, op: u16, n: usize, m: usize) {
        if op & 0xF == 0xF {
            self.mac_w(bus, n, m);
            return;
        }
        match op & 0xFF {
            0x00 => {
                self.set_t(self.r[n] & 0x8000_0000 != 0);
                self.r[n] <<= 1;
            }
            0x01 => {
                self.set_t(self.r[n] & 1 != 0);
                self.r[n] >>= 1;
            }
            0x02 => self.push(bus, n, self.mach),
            0x03 => {
                self.push(bus, n, self.sr);
                self.cycles += 1;
            }
            0x06 => self.mach = self.pop(bus, n),
            0x07 => {
                self.sr = self.pop(bus, n) & SR_MASK;
                self.cycles += 2;
            }
            0x08 => self.r[n] <<= 2,
            0x09 => self.r[n] >>= 2,
            0x0A => self.mach = self.r[n],
            0x0B => {
                let target = self.r[n];
                self.pr = self.exec_pc;
                self.cycles += 1;
                self.delay_slot(bus, target);
            }
            0x0E => self.sr = self.r[n] & SR_MASK,
            0x10 => {
                self.r[n] = self.r[n].wrapping_sub(1);
                self.set_t(self.r[n] == 0);
            }
            0x11 => self.set_t(self.r[n] as i32 >= 0),
            0x12 => self.push(bus, n, self.macl),
            0x13 => {
                self.push(bus, n, self.gbr);
                self.cycles += 1;
            }
            0x15 => self.set_t(self.r[n] as i32 > 0),
            0x16 => self.macl = self.pop(bus, n),
            0x17 => {
                self.gbr = self.pop(bus, n);
                self.cycles += 2;
            }
            0x18 => self.r[n] <<= 8,
            0x19 => self.r[n] >>= 8,
            0x1A => self.macl = self.r[n],
            0x1B => {
                let a = self.r[n];
                let v = self.rd8(bus, a);
                self.set_t(v == 0);
                self.wr8(bus, a, v | 0x80);
                self.cycles += 3;
            }
            0x1E => self.gbr = self.r[n],
            0x20 => {
                self.set_t(self.r[n] & 0x8000_0000 != 0);
                self.r[n] <<= 1;
            }
            0x21 => {
                self.set_t(self.r[n] & 1 != 0);
                self.r[n] = ((self.r[n] as i32) >> 1) as u32;
            }
            0x22 => self.push(bus, n, self.pr),
            0x23 => {
                self.push(bus, n, self.vbr);
                self.cycles += 1;
            }
            0x24 => {
                let t = self.t() as u32;
                self.set_t(self.r[n] & 0x8000_0000 != 0);
                self.r[n] = (self.r[n] << 1) | t;
            }
            0x25 => {
                let t = self.t() as u32;
                self.set_t(self.r[n] & 1 != 0);
                self.r[n] = (self.r[n] >> 1) | (t << 31);
            }
            0x26 => self.pr = self.pop(bus, n),
            0x27 => {
                self.vbr = self.pop(bus, n);
                self.cycles += 2;
            }
            0x28 => self.r[n] <<= 16,
            0x29 => self.r[n] >>= 16,
            0x2A => self.pr = self.r[n],
            0x2B => {
                let target = self.r[n];
                self.cycles += 1;
                self.delay_slot(bus, target);
            }
            0x2E => self.vbr = self.r[n],
            0x04 => {
                self.set_t(self.r[n] & 0x8000_0000 != 0);
                self.r[n] = self.r[n].rotate_left(1);
            }
            0x05 => {
                self.set_t(self.r[n] & 1 != 0);
                self.r[n] = self.r[n].rotate_right(1);
            }
            _ => {
                let _ = m;
                self.illegal(bus)
            }
        }
    }

    #[inline(always)]
    fn push<B: Sh2Bus>(&mut self, bus: &mut B, n: usize, v: u32) {
        let a = self.r[n].wrapping_sub(4);
        self.wr32(bus, a, v);
        self.r[n] = a;
    }
    #[inline(always)]
    fn pop<B: Sh2Bus>(&mut self, bus: &mut B, n: usize) -> u32 {
        let v = self.rd32(bus, self.r[n]);
        self.r[n] = self.r[n].wrapping_add(4);
        v
    }

    fn op6<B: Sh2Bus>(&mut self, bus: &mut B, op: u16, n: usize, m: usize) {
        match op & 0xF {
            0x0 => self.r[n] = self.rd8(bus, self.r[m]) as i8 as u32,
            0x1 => self.r[n] = self.rd16(bus, self.r[m]) as i16 as u32,
            0x2 => self.r[n] = self.rd32(bus, self.r[m]),
            0x3 => self.r[n] = self.r[m],
            0x4 => {
                let v = self.rd8(bus, self.r[m]) as i8 as u32;
                if n != m {
                    self.r[m] = self.r[m].wrapping_add(1);
                }
                self.r[n] = v;
            }
            0x5 => {
                let v = self.rd16(bus, self.r[m]) as i16 as u32;
                if n != m {
                    self.r[m] = self.r[m].wrapping_add(2);
                }
                self.r[n] = v;
            }
            0x6 => {
                let v = self.rd32(bus, self.r[m]);
                if n != m {
                    self.r[m] = self.r[m].wrapping_add(4);
                }
                self.r[n] = v;
            }
            0x7 => self.r[n] = !self.r[m],
            0x8 => {
                let v = self.r[m];
                self.r[n] = (v & 0xFFFF_0000) | ((v & 0xFF) << 8) | ((v >> 8) & 0xFF);
            }
            0x9 => self.r[n] = self.r[m].rotate_left(16),
            0xA => {
                let rm = self.r[m];
                let t = self.t() as u32;
                let tmp = 0u32.wrapping_sub(rm);
                let res = tmp.wrapping_sub(t);
                self.r[n] = res;
                self.set_t(tmp > 0 || res > tmp);
            }
            0xB => self.r[n] = 0u32.wrapping_sub(self.r[m]),
            0xC => self.r[n] = self.r[m] & 0xFF,
            0xD => self.r[n] = self.r[m] & 0xFFFF,
            0xE => self.r[n] = self.r[m] as i8 as u32,
            _ => self.r[n] = self.r[m] as i16 as u32,
        }
    }

    fn op8<B: Sh2Bus>(&mut self, bus: &mut B, op: u16) {
        let disp = (op & 0xF) as u32;
        let rn = ((op >> 4) & 0xF) as usize;
        match (op >> 8) & 0xF {
            0x0 => {
                let a = self.r[rn].wrapping_add(disp);
                self.wr8(bus, a, self.r[0] as u8);
            }
            0x1 => {
                let a = self.r[rn].wrapping_add(disp << 1);
                self.wr16(bus, a, self.r[0] as u16);
            }
            0x4 => {
                let a = self.r[rn].wrapping_add(disp);
                self.r[0] = self.rd8(bus, a) as i8 as u32;
            }
            0x5 => {
                let a = self.r[rn].wrapping_add(disp << 1);
                self.r[0] = self.rd16(bus, a) as i16 as u32;
            }
            0x8 => self.set_t(self.r[0] == op as u8 as i8 as u32),
            0x9 | 0xB | 0xD | 0xF => {
                let cond = ((op >> 9) & 1 == 0) == self.t();
                let target = self.exec_pc.wrapping_add(((op as u8 as i8 as i32) << 1) as u32);
                let delayed = (op >> 10) & 1 != 0;
                if cond {
                    if delayed {
                        self.cycles += 1;
                        self.delay_slot(bus, target);
                    } else {
                        self.cycles += 2;
                        self.pc = target;
                    }
                }
            }
            _ => self.illegal(bus),
        }
    }

    fn opc<B: Sh2Bus>(&mut self, bus: &mut B, op: u16, _n: usize) {
        let imm = (op & 0xFF) as u32;
        match (op >> 8) & 0xF {
            0x0 => {
                let a = self.gbr.wrapping_add(imm);
                self.wr8(bus, a, self.r[0] as u8);
            }
            0x1 => {
                let a = self.gbr.wrapping_add(imm << 1);
                self.wr16(bus, a, self.r[0] as u16);
            }
            0x2 => {
                let a = self.gbr.wrapping_add(imm << 2);
                self.wr32(bus, a, self.r[0]);
            }
            0x3 => {
                // TRAPA: saved PC is the next instruction.
                self.cycles += 7;
                self.enter_exception(bus, imm, None);
            }
            0x4 => {
                let a = self.gbr.wrapping_add(imm);
                self.r[0] = self.rd8(bus, a) as i8 as u32;
            }
            0x5 => {
                let a = self.gbr.wrapping_add(imm << 1);
                self.r[0] = self.rd16(bus, a) as i16 as u32;
            }
            0x6 => {
                let a = self.gbr.wrapping_add(imm << 2);
                self.r[0] = self.rd32(bus, a);
            }
            0x7 => self.r[0] = (self.exec_pc & !3).wrapping_add(imm << 2),
            0x8 => self.set_t(self.r[0] & imm == 0),
            0x9 => self.r[0] &= imm,
            0xA => self.r[0] ^= imm,
            0xB => self.r[0] |= imm,
            0xC => {
                let a = self.gbr.wrapping_add(self.r[0]);
                let v = self.rd8(bus, a) as u32;
                self.set_t(v & imm == 0);
                self.cycles += 2;
            }
            0xD => {
                let a = self.gbr.wrapping_add(self.r[0]);
                let v = self.rd8(bus, a) & imm as u8;
                self.wr8(bus, a, v);
                self.cycles += 2;
            }
            0xE => {
                let a = self.gbr.wrapping_add(self.r[0]);
                let v = self.rd8(bus, a) ^ imm as u8;
                self.wr8(bus, a, v);
                self.cycles += 2;
            }
            _ => {
                let a = self.gbr.wrapping_add(self.r[0]);
                let v = self.rd8(bus, a) | imm as u8;
                self.wr8(bus, a, v);
                self.cycles += 2;
            }
        }
    }

    // ------------------------------------------------------------------
    // On-chip peripherals (0xFFFFFE00 - 0xFFFFFFFF)
    // ------------------------------------------------------------------

    fn onchip_read8(&mut self, a: u32) -> u8 {
        let a = a & 0x1FF;
        match a {
            0x010 => self.frt.tier,
            0x011 => self.frt.ftcsr,
            0x012 => {
                self.frt.temp = self.frt.frc as u8;
                (self.frt.frc >> 8) as u8
            }
            0x013 => self.frt.temp,
            0x014 => {
                let r = if self.frt.tocr & 0x10 != 0 { self.frt.ocrb } else { self.frt.ocra };
                (r >> 8) as u8
            }
            0x015 => {
                let r = if self.frt.tocr & 0x10 != 0 { self.frt.ocrb } else { self.frt.ocra };
                r as u8
            }
            0x016 => self.frt.tcr,
            0x017 => self.frt.tocr,
            0x018 => {
                self.frt.temp = self.frt.ficr as u8;
                (self.frt.ficr >> 8) as u8
            }
            0x019 => self.frt.temp,
            0x060 => (self.iprb >> 8) as u8,
            0x061 => self.iprb as u8,
            0x062 => (self.vcra >> 8) as u8,
            0x063 => self.vcra as u8,
            0x064 => (self.vcrb >> 8) as u8,
            0x065 => self.vcrb as u8,
            0x066 => (self.vcrc >> 8) as u8,
            0x067 => self.vcrc as u8,
            0x068 => (self.vcrd >> 8) as u8,
            0x069 => self.vcrd as u8,
            0x080 => self.wdt.wtcsr | 0x18,
            0x081 => self.wdt.wtcnt,
            0x083 => self.wdt.rstcsr | 0x1F,
            0x091 => self.sbycr,
            0x092 => self.ccr,
            0x0E0 => (self.icr >> 8) as u8 | if self.nmi_line { 0x80 } else { 0 },
            0x0E1 => self.icr as u8,
            0x0E2 => (self.ipra >> 8) as u8,
            0x0E3 => self.ipra as u8,
            0x0E4 => (self.vcrwdt >> 8) as u8,
            0x0E5 => self.vcrwdt as u8,
            0x004 => 0x84, // SCI SSR: TDRE | TEND
            _ => {
                if a >= 0x100 {
                    let v = self.onchip_read32(a & !3);
                    (v >> ((3 - (a & 3)) * 8)) as u8
                } else {
                    0
                }
            }
        }
    }

    fn onchip_read16(&mut self, a: u32) -> u16 {
        let a = a & 0x1FE;
        if a >= 0x100 {
            let v = self.onchip_read32(a & !3);
            return if a & 2 != 0 { v as u16 } else { (v >> 16) as u16 };
        }
        match a {
            0x060 => self.iprb,
            0x062 => self.vcra,
            0x064 => self.vcrb,
            0x066 => self.vcrc,
            0x068 => self.vcrd,
            0x0E0 => self.icr | if self.nmi_line { 0x8000 } else { 0 },
            0x0E2 => self.ipra,
            0x0E4 => self.vcrwdt,
            0x080 => ((self.wdt.wtcsr as u16 | 0x18) << 8) | self.wdt.wtcnt as u16,
            0x082 => 0xFF00 | (self.wdt.rstcsr as u16 | 0x1F),
            _ => {
                let hi = self.onchip_read8(a) as u16;
                let lo = self.onchip_read8(a + 1) as u16;
                (hi << 8) | lo
            }
        }
    }

    fn onchip_read32(&mut self, a: u32) -> u32 {
        let a = a & 0x1FC;
        match a {
            0x100 | 0x120 => self.dvsr,
            0x104 | 0x124 => self.dvdntl,
            0x108 | 0x128 => self.dvcr,
            0x10C | 0x12C => self.vcrdiv,
            0x110 | 0x130 | 0x118 | 0x138 => self.dvdnth,
            0x114 | 0x134 | 0x11C | 0x13C => self.dvdntl,
            0x180 => self.dma[0].sar,
            0x184 => self.dma[0].dar,
            0x188 => self.dma[0].tcr,
            0x18C => {
                self.dma[0].chcr_te_read = true;
                self.dma[0].chcr
            }
            0x190 => self.dma[1].sar,
            0x194 => self.dma[1].dar,
            0x198 => self.dma[1].tcr,
            0x19C => {
                self.dma[1].chcr_te_read = true;
                self.dma[1].chcr
            }
            0x1A0 => self.dma[0].vcr as u32,
            0x1A8 => self.dma[1].vcr as u32,
            0x1B0 => self.dmaor,
            0x1E0 => self.bcr1 | if self.master { 0 } else { 0x8000 },
            0x1E4 => self.bcr2,
            0x1E8 => self.wcr,
            0x1EC => self.mcr,
            0x1F0 => self.rtcsr,
            0x1F4 => self.rtcnt,
            0x1F8 => self.rtcor,
            _ => {
                if a < 0x100 {
                    let hi = self.onchip_read16(a) as u32;
                    let lo = self.onchip_read16(a + 2) as u32;
                    (hi << 16) | lo
                } else {
                    0
                }
            }
        }
    }

    fn onchip_write8(&mut self, a: u32, v: u8) {
        let a = a & 0x1FF;
        match a {
            0x010 => {
                self.frt.tier = (v & 0x8E) | 1;
                self.on_chip_irq_dirty = true;
            }
            0x011 => {
                self.frt.ftcsr = (self.frt.ftcsr & (v & 0x8E)) | (v & 1);
                self.on_chip_irq_dirty = true;
            }
            0x012 | 0x014 | 0x018 => self.frt.temp = v,
            0x013 => self.frt.frc = ((self.frt.temp as u16) << 8) | v as u16,
            0x015 => {
                let val = ((self.frt.temp as u16) << 8) | v as u16;
                if self.frt.tocr & 0x10 != 0 {
                    self.frt.ocrb = val;
                } else {
                    self.frt.ocra = val;
                }
            }
            0x016 => self.frt.tcr = v & 0x83,
            0x017 => self.frt.tocr = 0xE0 | (v & 0x13),
            0x060 => self.iprb = (self.iprb & 0x00FF) | ((v as u16) << 8),
            0x061 => self.iprb = (self.iprb & 0xFF00) | v as u16,
            0x062 => self.vcra = (self.vcra & 0x00FF) | (((v & 0x7F) as u16) << 8),
            0x063 => self.vcra = (self.vcra & 0xFF00) | (v & 0x7F) as u16,
            0x064 => self.vcrb = (self.vcrb & 0x00FF) | (((v & 0x7F) as u16) << 8),
            0x065 => self.vcrb = (self.vcrb & 0xFF00) | (v & 0x7F) as u16,
            0x066 => self.vcrc = (self.vcrc & 0x00FF) | (((v & 0x7F) as u16) << 8),
            0x067 => self.vcrc = (self.vcrc & 0xFF00) | (v & 0x7F) as u16,
            0x068 => self.vcrd = (self.vcrd & 0x00FF) | (((v & 0x7F) as u16) << 8),
            0x069 => self.vcrd = (self.vcrd & 0xFF00) | (v & 0x7F) as u16,
            0x091 => self.sbycr = v,
            0x092 => self.ccr = v & !0x10,
            0x0E0 => self.icr = (self.icr & 0x00FF) | (((v & 0x01) as u16) << 8),
            0x0E1 => self.icr = (self.icr & 0xFF00) | (v & 1) as u16,
            0x0E2 => self.ipra = (self.ipra & 0x00FF) | ((v as u16) << 8),
            0x0E3 => self.ipra = (self.ipra & 0xFF00) | (v & 0xF0) as u16,
            0x0E4 => self.vcrwdt = (self.vcrwdt & 0x00FF) | (((v & 0x7F) as u16) << 8),
            0x0E5 => self.vcrwdt = (self.vcrwdt & 0xFF00) | (v & 0x7F) as u16,
            _ => {
                if a >= 0x100 {
                    // Byte writes to 32-bit-only modules are not valid; ignore.
                }
            }
        }
        self.on_chip_irq_dirty = true;
    }

    fn onchip_write16(&mut self, a: u32, v: u16) {
        let a = a & 0x1FE;
        match a {
            0x080 => {
                let lo = v as u8;
                match v >> 8 {
                    0xA5 => {
                        self.wdt.wtcsr = (self.wdt.wtcsr & lo & 0x80) | (lo & 0x67);
                        if self.wdt.wtcsr & 0x20 == 0 {
                            self.wdt.wtcnt = 0;
                        }
                    }
                    0x5A => self.wdt.wtcnt = lo,
                    _ => {}
                }
                self.on_chip_irq_dirty = true;
            }
            0x082 => {
                if v >> 8 == 0xA5 {
                    self.wdt.rstcsr = (self.wdt.rstcsr & 0x80 & v as u8) | (v as u8 & 0x60);
                } else if v >> 8 == 0x5A {
                    self.wdt.rstcsr = (self.wdt.rstcsr & 0x7F) | (v as u8 & 0x60);
                }
            }
            _ if a >= 0x100 => {
                // 16-bit writes to the 32-bit area: treat as a 32-bit write of the zero-extended value.
                self.onchip_write32(a & !3, v as u32);
            }
            _ => {
                self.onchip_write8(a, (v >> 8) as u8);
                self.onchip_write8(a + 1, v as u8);
            }
        }
    }

    fn onchip_write32(&mut self, a: u32, v: u32) {
        let a = a & 0x1FC;
        match a {
            0x100 | 0x120 => self.dvsr = v,
            0x104 | 0x124 => {
                self.dvdnt = v;
                self.dvdnth = if (v as i32) < 0 { 0xFFFF_FFFF } else { 0 };
                self.dvdntl = v;
                self.divide_32();
            }
            0x108 | 0x128 => {
                self.dvcr = v & 3;
                self.on_chip_irq_dirty = true;
            }
            0x10C | 0x12C => self.vcrdiv = v & 0x7F,
            0x110 | 0x130 | 0x118 | 0x138 => self.dvdnth = v,
            0x114 | 0x134 | 0x11C | 0x13C => {
                self.dvdntl = v;
                self.divide_64();
            }
            0x180 => self.dma[0].sar = v,
            0x184 => self.dma[0].dar = v,
            0x188 => self.dma[0].tcr = v & 0x00FF_FFFF,
            0x18C => self.write_chcr(0, v),
            0x190 => self.dma[1].sar = v,
            0x194 => self.dma[1].dar = v,
            0x198 => self.dma[1].tcr = v & 0x00FF_FFFF,
            0x19C => self.write_chcr(1, v),
            0x1A0 => self.dma[0].vcr = v as u8 & 0x7F,
            0x1A8 => self.dma[1].vcr = v as u8 & 0x7F,
            0x1B0 => {
                let keep = self.dmaor & v & 0x6;
                self.dmaor = keep | (v & 0x9);
                self.dma_pending = true;
            }
            0x1E0 => {
                if v >> 16 == 0xA55A {
                    self.bcr1 = v & 0x1FF7;
                }
            }
            0x1E4 => {
                if v >> 16 == 0xA55A {
                    self.bcr2 = v & 0xFC;
                }
            }
            0x1E8 => {
                if v >> 16 == 0xA55A {
                    self.wcr = v & 0xFFFF;
                }
            }
            0x1EC => {
                if v >> 16 == 0xA55A {
                    self.mcr = v & 0xFEFC;
                }
            }
            0x1F0 => {
                if v >> 16 == 0xA55A {
                    self.rtcsr = v & 0xF8;
                }
            }
            0x1F4 => {
                if v >> 16 == 0xA55A {
                    self.rtcnt = v & 0xFF;
                }
            }
            0x1F8 => {
                if v >> 16 == 0xA55A {
                    self.rtcor = v & 0xFF;
                }
            }
            _ => {
                if a < 0x100 {
                    self.onchip_write16(a, (v >> 16) as u16);
                    self.onchip_write16(a + 2, v as u16);
                }
            }
        }
        self.on_chip_irq_dirty = true;
    }

    fn write_chcr(&mut self, ch: usize, v: u32) {
        let c = &mut self.dma[ch];
        // TE can only be cleared after having been read as 1.
        let te = if v & 2 == 0 && c.chcr_te_read { 0 } else { c.chcr & 2 };
        c.chcr = (v & 0xFFFD) | te;
        c.chcr_te_read = false;
        self.dma_pending = true;
    }

    fn divide_32(&mut self) {
        let dividend = self.dvdnt as i32;
        let divisor = self.dvsr as i32;
        self.cycles += 39;
        if divisor == 0 || (dividend == i32::MIN && divisor == -1) {
            self.dvcr |= 1;
            self.dvdnth = (dividend >> 29) as u32;
            self.dvdntl = if (dividend < 0) != (divisor < 0) { 0x8000_0000 } else { 0x7FFF_FFFF };
            if divisor == 0 {
                self.dvdntl = if dividend < 0 { 0x8000_0000 } else { 0x7FFF_FFFF };
            }
            self.on_chip_irq_dirty = true;
        } else {
            self.dvdntl = dividend.wrapping_div(divisor) as u32;
            self.dvdnth = dividend.wrapping_rem(divisor) as u32;
        }
        self.dvdntl_shadow = self.dvdntl;
        self.dvdnth_shadow = self.dvdnth;
    }

    fn divide_64(&mut self) {
        let dividend = (((self.dvdnth as u64) << 32) | self.dvdntl as u64) as i64;
        let divisor = self.dvsr as i32 as i64;
        self.cycles += 39;
        if divisor == 0 {
            self.dvcr |= 1;
            self.dvdntl = if dividend < 0 { 0x8000_0000 } else { 0x7FFF_FFFF };
            self.on_chip_irq_dirty = true;
            return;
        }
        let q = dividend.wrapping_div(divisor);
        let r = dividend.wrapping_rem(divisor);
        if q > i32::MAX as i64 || q < i32::MIN as i64 {
            self.dvcr |= 1;
            self.dvdntl = if q < 0 { 0x8000_0000 } else { 0x7FFF_FFFF };
            self.dvdnth = r as u32;
            self.on_chip_irq_dirty = true;
        } else {
            self.dvdntl = q as u32;
            self.dvdnth = r as u32;
        }
        self.dvdntl_shadow = self.dvdntl;
        self.dvdnth_shadow = self.dvdnth;
    }

    /// Run any enabled auto-request DMA channels to completion.
    pub fn run_dma<B: Sh2Bus>(&mut self, bus: &mut B) {
        if !self.dma_pending {
            return;
        }
        self.dma_pending = false;
        if self.dmaor & 0x7 != 0x1 {
            return;
        }
        for ch in 0..2 {
            let c = self.dma[ch];
            if c.chcr & 0x3 != 0x1 || c.chcr & 0x200 == 0 {
                continue;
            }
            let ts = (c.chcr >> 10) & 3;
            let unit: u32 = [1, 2, 4, 16][ts as usize];
            let src_mode = (c.chcr >> 12) & 3;
            let dst_mode = (c.chcr >> 14) & 3;
            let step = |mode: u32, sz: u32| -> i32 {
                match mode {
                    1 => sz as i32,
                    2 => -(sz as i32),
                    _ => 0,
                }
            };
            let mut sar = c.sar;
            let mut dar = c.dar;
            let mut count = if c.tcr == 0 { 0x0100_0000 } else { c.tcr };
            while count > 0 {
                match ts {
                    0 => {
                        let v = self.rd8(bus, sar);
                        self.wr8(bus, dar, v);
                        sar = sar.wrapping_add(step(src_mode, 1) as u32);
                        dar = dar.wrapping_add(step(dst_mode, 1) as u32);
                        count -= 1;
                    }
                    1 => {
                        let v = self.rd16(bus, sar);
                        self.wr16(bus, dar, v);
                        sar = sar.wrapping_add(step(src_mode, 2) as u32);
                        dar = dar.wrapping_add(step(dst_mode, 2) as u32);
                        count -= 1;
                    }
                    2 => {
                        let v = self.rd32(bus, sar);
                        self.wr32(bus, dar, v);
                        sar = sar.wrapping_add(step(src_mode, 4) as u32);
                        dar = dar.wrapping_add(step(dst_mode, 4) as u32);
                        count -= 1;
                    }
                    _ => {
                        for _ in 0..4 {
                            let v = self.rd32(bus, sar);
                            self.wr32(bus, dar, v);
                            sar = sar.wrapping_add(4);
                            dar = dar.wrapping_add(step(dst_mode, 4) as u32);
                        }
                        count = count.saturating_sub(4);
                    }
                }
                self.cycles += 2;
            }
            let _ = unit;
            self.cycles += bus.take_wait() as i64;
            let c = &mut self.dma[ch];
            c.sar = sar;
            c.dar = dar;
            c.tcr = 0;
            c.chcr |= 2;
            self.on_chip_irq_dirty = true;
        }
    }

    pub fn is_sleeping(&self) -> bool {
        self.sleeping
    }
}
