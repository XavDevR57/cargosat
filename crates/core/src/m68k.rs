//! Motorola 68000 interpreter (used as the MC68EC000 sound CPU).

pub trait M68kBus {
    fn read8(&mut self, a: u32) -> u8;
    fn read16(&mut self, a: u32) -> u16;
    fn write8(&mut self, a: u32, v: u8);
    fn write16(&mut self, a: u32, v: u16);
}

const C: u16 = 0x01;
const V: u16 = 0x02;
const Z: u16 = 0x04;
const N: u16 = 0x08;
const X: u16 = 0x10;
const S: u16 = 0x2000;

#[derive(Clone, Copy)]
enum Loc {
    D(usize),
    A(usize),
    M(u32),
    I(u32),
}

pub struct M68k {
    pub d: [u32; 8],
    pub a: [u32; 8],
    pub pc: u32,
    pub sr: u16,
    other_sp: u32,
    stopped: bool,
    pub irq_level: u8,
    /// Remaining cycle budget (negative = overrun).
    budget: i64,
}

#[inline(always)]
fn mask(sz: u8) -> u32 {
    match sz {
        0 => 0xFF,
        1 => 0xFFFF,
        _ => 0xFFFF_FFFF,
    }
}

#[inline(always)]
fn msb(sz: u8) -> u32 {
    match sz {
        0 => 0x80,
        1 => 0x8000,
        _ => 0x8000_0000,
    }
}

#[inline(always)]
fn sext(sz: u8, v: u32) -> i32 {
    match sz {
        0 => v as u8 as i8 as i32,
        1 => v as u16 as i16 as i32,
        _ => v as i32,
    }
}

impl Default for M68k {
    fn default() -> Self {
        Self::new()
    }
}

impl M68k {
    pub fn new() -> Self {
        M68k { d: [0; 8], a: [0; 8], pc: 0, sr: 0x2700, other_sp: 0, stopped: false, irq_level: 0, budget: 0 }
    }

    pub fn reset<B: M68kBus>(&mut self, bus: &mut B) {
        self.sr = 0x2700;
        self.stopped = false;
        self.a[7] = self.read32(bus, 0);
        self.pc = self.read32(bus, 4);
        self.other_sp = 0;
    }

    // ------------------------------------------------------------------
    // Bus helpers
    // ------------------------------------------------------------------

    #[inline(always)]
    fn read8<B: M68kBus>(&mut self, bus: &mut B, a: u32) -> u8 {
        self.budget -= 4;
        bus.read8(a & 0xFF_FFFF)
    }
    #[inline(always)]
    fn read16<B: M68kBus>(&mut self, bus: &mut B, a: u32) -> u16 {
        self.budget -= 4;
        bus.read16(a & 0xFF_FFFE)
    }
    #[inline(always)]
    fn read32<B: M68kBus>(&mut self, bus: &mut B, a: u32) -> u32 {
        let h = self.read16(bus, a) as u32;
        let l = self.read16(bus, a.wrapping_add(2)) as u32;
        (h << 16) | l
    }
    #[inline(always)]
    fn write8<B: M68kBus>(&mut self, bus: &mut B, a: u32, v: u8) {
        self.budget -= 4;
        bus.write8(a & 0xFF_FFFF, v)
    }
    #[inline(always)]
    fn write16<B: M68kBus>(&mut self, bus: &mut B, a: u32, v: u16) {
        self.budget -= 4;
        bus.write16(a & 0xFF_FFFE, v)
    }
    #[inline(always)]
    fn write32<B: M68kBus>(&mut self, bus: &mut B, a: u32, v: u32) {
        self.write16(bus, a, (v >> 16) as u16);
        self.write16(bus, a.wrapping_add(2), v as u16);
    }
    fn read_sz<B: M68kBus>(&mut self, bus: &mut B, sz: u8, a: u32) -> u32 {
        match sz {
            0 => self.read8(bus, a) as u32,
            1 => self.read16(bus, a) as u32,
            _ => self.read32(bus, a),
        }
    }
    fn write_sz<B: M68kBus>(&mut self, bus: &mut B, sz: u8, a: u32, v: u32) {
        match sz {
            0 => self.write8(bus, a, v as u8),
            1 => self.write16(bus, a, v as u16),
            _ => self.write32(bus, a, v),
        }
    }
    #[inline(always)]
    fn fetch16<B: M68kBus>(&mut self, bus: &mut B) -> u16 {
        let v = self.read16(bus, self.pc);
        self.pc = self.pc.wrapping_add(2);
        v
    }
    #[inline(always)]
    fn fetch32<B: M68kBus>(&mut self, bus: &mut B) -> u32 {
        let h = self.fetch16(bus) as u32;
        (h << 16) | self.fetch16(bus) as u32
    }

    fn push16<B: M68kBus>(&mut self, bus: &mut B, v: u16) {
        self.a[7] = self.a[7].wrapping_sub(2);
        let sp = self.a[7];
        self.write16(bus, sp, v);
    }
    fn push32<B: M68kBus>(&mut self, bus: &mut B, v: u32) {
        self.a[7] = self.a[7].wrapping_sub(4);
        let sp = self.a[7];
        self.write32(bus, sp, v);
    }
    fn pop16<B: M68kBus>(&mut self, bus: &mut B) -> u16 {
        let v = self.read16(bus, self.a[7]);
        self.a[7] = self.a[7].wrapping_add(2);
        v
    }
    fn pop32<B: M68kBus>(&mut self, bus: &mut B) -> u32 {
        let v = self.read32(bus, self.a[7]);
        self.a[7] = self.a[7].wrapping_add(4);
        v
    }

    // ------------------------------------------------------------------
    // Status register
    // ------------------------------------------------------------------

    pub fn set_sr(&mut self, v: u16) {
        let v = v & 0xA71F;
        if (v ^ self.sr) & S != 0 {
            std::mem::swap(&mut self.a[7], &mut self.other_sp);
        }
        self.sr = v;
    }

    #[inline(always)]
    fn flag(&self, f: u16) -> bool {
        self.sr & f != 0
    }
    #[inline(always)]
    fn setf(&mut self, f: u16, on: bool) {
        if on {
            self.sr |= f;
        } else {
            self.sr &= !f;
        }
    }

    fn set_nz(&mut self, sz: u8, v: u32) {
        let v = v & mask(sz);
        self.sr &= !(N | Z | V | C);
        if v == 0 {
            self.sr |= Z;
        }
        if v & msb(sz) != 0 {
            self.sr |= N;
        }
    }

    fn cond(&self, cc: u16) -> bool {
        let c = self.flag(C);
        let v = self.flag(V);
        let z = self.flag(Z);
        let n = self.flag(N);
        match cc & 0xF {
            0 => true,
            1 => false,
            2 => !c && !z,
            3 => c || z,
            4 => !c,
            5 => c,
            6 => !z,
            7 => z,
            8 => !v,
            9 => v,
            10 => !n,
            11 => n,
            12 => n == v,
            13 => n != v,
            14 => !z && n == v,
            _ => z || n != v,
        }
    }

    // ------------------------------------------------------------------
    // Exceptions & interrupts
    // ------------------------------------------------------------------

    fn exception<B: M68kBus>(&mut self, bus: &mut B, vector: u32) {
        let old = self.sr;
        self.set_sr((self.sr | S) & !0x8000);
        self.push32(bus, self.pc);
        self.push16(bus, old);
        self.pc = self.read32(bus, vector * 4);
        self.budget -= 26;
    }

    fn check_irq<B: M68kBus>(&mut self, bus: &mut B) {
        let lvl = self.irq_level & 7;
        let m = ((self.sr >> 8) & 7) as u8;
        if lvl > m || lvl == 7 && self.pending_nmi_edge() {
            self.stopped = false;
            let old = self.sr;
            self.set_sr((self.sr | S) & !0x8000);
            self.sr = (self.sr & !0x0700) | ((lvl as u16) << 8);
            self.push32(bus, self.pc);
            self.push16(bus, old);
            self.pc = self.read32(bus, (24 + lvl as u32) * 4);
            self.budget -= 44;
        }
    }

    #[inline(always)]
    fn pending_nmi_edge(&self) -> bool {
        false
    }

    // ------------------------------------------------------------------
    // Effective addresses
    // ------------------------------------------------------------------

    fn index_ext<B: M68kBus>(&mut self, bus: &mut B, base: u32) -> u32 {
        let ext = self.fetch16(bus);
        let r = ((ext >> 12) & 7) as usize;
        let xn = if ext & 0x8000 != 0 { self.a[r] } else { self.d[r] };
        let xn = if ext & 0x800 != 0 { xn } else { xn as u16 as i16 as i32 as u32 };
        self.budget -= 2;
        base.wrapping_add(xn).wrapping_add(ext as u8 as i8 as i32 as u32)
    }

    fn ea<B: M68kBus>(&mut self, bus: &mut B, mode: u16, reg: u16, sz: u8) -> Loc {
        let r = reg as usize;
        match mode {
            0 => Loc::D(r),
            1 => Loc::A(r),
            2 => Loc::M(self.a[r]),
            3 => {
                let a = self.a[r];
                let inc = if sz == 0 && r == 7 { 2 } else { 1 << sz };
                self.a[r] = a.wrapping_add(inc);
                Loc::M(a)
            }
            4 => {
                let inc = if sz == 0 && r == 7 { 2 } else { 1 << sz };
                self.a[r] = self.a[r].wrapping_sub(inc);
                self.budget -= 2;
                Loc::M(self.a[r])
            }
            5 => {
                let d = self.fetch16(bus) as i16 as i32 as u32;
                Loc::M(self.a[r].wrapping_add(d))
            }
            6 => {
                let b = self.a[r];
                Loc::M(self.index_ext(bus, b))
            }
            _ => match reg {
                0 => Loc::M(self.fetch16(bus) as i16 as i32 as u32),
                1 => Loc::M(self.fetch32(bus)),
                2 => {
                    let b = self.pc;
                    let d = self.fetch16(bus) as i16 as i32 as u32;
                    Loc::M(b.wrapping_add(d))
                }
                3 => {
                    let b = self.pc;
                    Loc::M(self.index_ext(bus, b))
                }
                _ => {
                    let v = match sz {
                        0 => self.fetch16(bus) as u32 & 0xFF,
                        1 => self.fetch16(bus) as u32,
                        _ => self.fetch32(bus),
                    };
                    Loc::I(v)
                }
            },
        }
    }

    fn rd<B: M68kBus>(&mut self, bus: &mut B, loc: Loc, sz: u8) -> u32 {
        match loc {
            Loc::D(r) => self.d[r] & mask(sz),
            Loc::A(r) => self.a[r] & mask(sz),
            Loc::M(a) => self.read_sz(bus, sz, a),
            Loc::I(v) => v & mask(sz),
        }
    }

    fn wr<B: M68kBus>(&mut self, bus: &mut B, loc: Loc, sz: u8, v: u32) {
        match loc {
            Loc::D(r) => {
                let m = mask(sz);
                self.d[r] = (self.d[r] & !m) | (v & m);
            }
            Loc::A(r) => self.a[r] = v,
            Loc::M(a) => self.write_sz(bus, sz, a, v),
            Loc::I(_) => {}
        }
    }

    fn ea_addr<B: M68kBus>(&mut self, bus: &mut B, mode: u16, reg: u16) -> u32 {
        match self.ea(bus, mode, reg, 2) {
            Loc::M(a) => a,
            _ => 0,
        }
    }

    // ------------------------------------------------------------------
    // Arithmetic helpers
    // ------------------------------------------------------------------

    fn add(&mut self, sz: u8, s: u32, d: u32, x: bool) -> u32 {
        let m = mask(sz);
        let (s, d) = (s & m, d & m);
        let r = (d as u64 + s as u64 + x as u64) as u32 & m;
        let ms = msb(sz);
        let carry = ((s & d) | (!r & (s | d))) & ms != 0;
        let ovf = ((s ^ r) & (d ^ r)) & ms != 0;
        let z = if x { self.flag(Z) && r == 0 } else { r == 0 };
        self.sr &= !(X | N | Z | V | C);
        if carry {
            self.sr |= X | C;
        }
        if ovf {
            self.sr |= V;
        }
        if z {
            self.sr |= Z;
        }
        if r & ms != 0 {
            self.sr |= N;
        }
        r
    }

    fn sub(&mut self, sz: u8, s: u32, d: u32, x: bool, set_x: bool) -> u32 {
        let m = mask(sz);
        let (s, d) = (s & m, d & m);
        let r = (d as u64).wrapping_sub(s as u64).wrapping_sub(x as u64) as u32 & m;
        let ms = msb(sz);
        let borrow = ((s & !d) | (r & !d) | (s & r)) & ms != 0;
        let ovf = ((s ^ d) & (r ^ d)) & ms != 0;
        let z = if x { self.flag(Z) && r == 0 } else { r == 0 };
        let keep_x = self.sr & X;
        self.sr &= !(X | N | Z | V | C);
        if set_x {
            if borrow {
                self.sr |= X;
            }
        } else {
            self.sr |= keep_x;
        }
        if borrow {
            self.sr |= C;
        }
        if ovf {
            self.sr |= V;
        }
        if z {
            self.sr |= Z;
        }
        if r & ms != 0 {
            self.sr |= N;
        }
        r
    }

    // ------------------------------------------------------------------
    // Execution
    // ------------------------------------------------------------------

    /// Run for at least `cycles` cycles. Returns the overrun (<= 0 means exact).
    pub fn run<B: M68kBus>(&mut self, bus: &mut B, cycles: i64) {
        self.budget += cycles;
        while self.budget > 0 {
            self.check_irq(bus);
            if self.stopped {
                self.budget = 0;
                break;
            }
            let op = self.fetch16(bus);
            self.execute(bus, op);
        }
    }

    fn execute<B: M68kBus>(&mut self, bus: &mut B, op: u16) {
        let mode = (op >> 3) & 7;
        let reg = op & 7;
        let rx = ((op >> 9) & 7) as usize;
        match op >> 12 {
            0x0 => self.op_group0(bus, op),
            0x1 | 0x2 | 0x3 => {
                let sz = match op >> 12 {
                    1 => 0,
                    3 => 1,
                    _ => 2,
                };
                let src = self.ea(bus, mode, reg, sz);
                let v = self.rd(bus, src, sz);
                let dmode = (op >> 6) & 7;
                if dmode == 1 {
                    self.a[rx] = sext(sz, v) as u32;
                } else {
                    let dst = self.ea(bus, dmode, rx as u16, sz);
                    self.wr(bus, dst, sz, v);
                    let x = self.sr & X;
                    self.set_nz(sz, v);
                    self.sr |= x;
                }
            }
            0x4 => self.op_group4(bus, op),
            0x5 => {
                let sz = ((op >> 6) & 3) as u8;
                if sz == 3 {
                    let cc = (op >> 8) & 0xF;
                    if mode == 1 {
                        // DBcc
                        let disp = self.fetch16(bus) as i16 as i32 as u32;
                        if !self.cond(cc) {
                            let r = reg as usize;
                            let cnt = (self.d[r] as u16).wrapping_sub(1);
                            self.d[r] = (self.d[r] & 0xFFFF_0000) | cnt as u32;
                            if cnt != 0xFFFF {
                                self.pc = self.pc.wrapping_sub(2).wrapping_add(disp);
                            }
                        }
                    } else {
                        let loc = self.ea(bus, mode, reg, 0);
                        let v = if self.cond(cc) { 0xFF } else { 0 };
                        self.wr(bus, loc, 0, v);
                    }
                } else {
                    let mut q = ((op >> 9) & 7) as u32;
                    if q == 0 {
                        q = 8;
                    }
                    if mode == 1 {
                        let r = reg as usize;
                        self.a[r] = if op & 0x100 == 0 { self.a[r].wrapping_add(q) } else { self.a[r].wrapping_sub(q) };
                        self.budget -= 4;
                    } else {
                        let loc = self.ea(bus, mode, reg, sz);
                        let d = self.rd(bus, loc, sz);
                        let r = if op & 0x100 == 0 { self.add(sz, q, d, false) } else { self.sub(sz, q, d, false, true) };
                        self.wr(bus, loc, sz, r);
                    }
                }
            }
            0x6 => {
                let cc = (op >> 8) & 0xF;
                let base = self.pc;
                let mut disp = op as u8 as i8 as i32 as u32;
                if disp == 0 {
                    disp = self.fetch16(bus) as i16 as i32 as u32;
                }
                if cc == 1 {
                    // BSR
                    self.push32(bus, self.pc);
                    self.pc = base.wrapping_add(disp);
                } else if self.cond(cc) {
                    self.pc = base.wrapping_add(disp);
                    self.budget -= 2;
                }
            }
            0x7 => {
                let v = op as u8 as i8 as i32 as u32;
                self.d[rx] = v;
                let x = self.sr & X;
                self.set_nz(2, v);
                self.sr |= x;
            }
            0x8 | 0xC => self.op_or_and(bus, op),
            0x9 | 0xD => self.op_add_sub(bus, op),
            0xB => self.op_cmp_eor(bus, op),
            0xE => self.op_shift(bus, op),
            0xA => {
                self.pc = self.pc.wrapping_sub(2);
                self.exception(bus, 10);
            }
            _ => {
                self.pc = self.pc.wrapping_sub(2);
                self.exception(bus, 11);
            }
        }
    }

    fn op_group0<B: M68kBus>(&mut self, bus: &mut B, op: u16) {
        let mode = (op >> 3) & 7;
        let reg = op & 7;
        if op & 0x100 != 0 || (op >> 8) & 0xF == 8 {
            if op & 0x100 != 0 && mode == 1 {
                // MOVEP
                let dr = ((op >> 9) & 7) as usize;
                let disp = self.fetch16(bus) as i16 as i32 as u32;
                let addr = self.a[reg as usize].wrapping_add(disp);
                let long = op & 0x40 != 0;
                let n = if long { 4 } else { 2 };
                if op & 0x80 != 0 {
                    for i in 0..n {
                        let b = (self.d[dr] >> ((n - 1 - i) * 8)) as u8;
                        self.write8(bus, addr + i * 2, b);
                    }
                } else {
                    let mut v = 0u32;
                    for i in 0..n {
                        v = (v << 8) | self.read8(bus, addr + i * 2) as u32;
                    }
                    if long {
                        self.d[dr] = v;
                    } else {
                        self.d[dr] = (self.d[dr] & 0xFFFF_0000) | v;
                    }
                }
                return;
            }
            // Bit operations
            let bit = if op & 0x100 != 0 { self.d[((op >> 9) & 7) as usize] } else { self.fetch16(bus) as u32 };
            let kind = (op >> 6) & 3;
            if mode == 0 {
                let r = reg as usize;
                let b = bit & 31;
                let v = self.d[r];
                self.setf(Z, v & (1 << b) == 0);
                match kind {
                    1 => self.d[r] ^= 1 << b,
                    2 => self.d[r] &= !(1 << b),
                    3 => self.d[r] |= 1 << b,
                    _ => {}
                }
                self.budget -= 2;
            } else {
                let loc = self.ea(bus, mode, reg, 0);
                let b = bit & 7;
                let v = self.rd(bus, loc, 0);
                self.setf(Z, v & (1 << b) == 0);
                let nv = match kind {
                    1 => v ^ (1 << b),
                    2 => v & !(1 << b),
                    3 => v | (1 << b),
                    _ => return,
                };
                self.wr(bus, loc, 0, nv);
            }
            return;
        }
        let sz = ((op >> 6) & 3) as u8;
        let kind = (op >> 9) & 7;
        // CCR/SR immediate forms
        if mode == 7 && reg == 4 && (kind == 0 || kind == 1 || kind == 5) {
            let imm = self.fetch16(bus);
            if sz == 0 {
                let ccr = self.sr & 0xFF;
                let n = match kind {
                    0 => ccr | imm,
                    1 => ccr & imm,
                    _ => ccr ^ imm,
                } & 0x1F;
                self.sr = (self.sr & 0xFF00) | n;
            } else {
                if !self.flag(S) {
                    self.pc = self.pc.wrapping_sub(4);
                    self.exception(bus, 8);
                    return;
                }
                let n = match kind {
                    0 => self.sr | imm,
                    1 => self.sr & imm,
                    _ => self.sr ^ imm,
                };
                self.set_sr(n);
            }
            return;
        }
        let imm = match sz {
            0 => self.fetch16(bus) as u32 & 0xFF,
            1 => self.fetch16(bus) as u32,
            _ => self.fetch32(bus),
        };
        let loc = self.ea(bus, mode, reg, sz);
        let d = self.rd(bus, loc, sz);
        match kind {
            0 => {
                let r = d | imm;
                self.wr(bus, loc, sz, r);
                let x = self.sr & X;
                self.set_nz(sz, r);
                self.sr |= x;
            }
            1 => {
                let r = d & imm;
                self.wr(bus, loc, sz, r);
                let x = self.sr & X;
                self.set_nz(sz, r);
                self.sr |= x;
            }
            2 => {
                let r = self.sub(sz, imm, d, false, true);
                self.wr(bus, loc, sz, r);
            }
            3 => {
                let r = self.add(sz, imm, d, false);
                self.wr(bus, loc, sz, r);
            }
            5 => {
                let r = d ^ imm;
                self.wr(bus, loc, sz, r);
                let x = self.sr & X;
                self.set_nz(sz, r);
                self.sr |= x;
            }
            6 => {
                self.sub(sz, imm, d, false, false);
            }
            _ => {
                self.pc = self.pc.wrapping_sub(2);
                self.exception(bus, 4);
            }
        }
    }

    fn op_group4<B: M68kBus>(&mut self, bus: &mut B, op: u16) {
        let mode = (op >> 3) & 7;
        let reg = op & 7;
        let r = reg as usize;
        if op & 0x1C0 == 0x1C0 {
            // LEA
            let a = self.ea_addr(bus, mode, reg);
            self.a[((op >> 9) & 7) as usize] = a;
            return;
        }
        if op & 0x1C0 == 0x180 {
            // CHK.W
            let loc = self.ea(bus, mode, reg, 1);
            let bound = self.rd(bus, loc, 1) as u16 as i16;
            let v = self.d[((op >> 9) & 7) as usize] as u16 as i16;
            if v < 0 {
                self.sr |= N;
                self.exception(bus, 6);
            } else if v > bound {
                self.sr &= !N;
                self.exception(bus, 6);
            }
            return;
        }
        match op {
            0x4E70 => return, // RESET
            0x4E71 => return, // NOP
            0x4E72 => {
                let imm = self.fetch16(bus);
                if !self.flag(S) {
                    self.pc = self.pc.wrapping_sub(4);
                    self.exception(bus, 8);
                } else {
                    self.set_sr(imm);
                    self.stopped = true;
                }
                return;
            }
            0x4E73 => {
                if !self.flag(S) {
                    self.pc = self.pc.wrapping_sub(2);
                    self.exception(bus, 8);
                    return;
                }
                let sr = self.pop16(bus);
                let pc = self.pop32(bus);
                self.set_sr(sr);
                self.pc = pc;
                return;
            }
            0x4E75 => {
                self.pc = self.pop32(bus);
                return;
            }
            0x4E76 => {
                if self.flag(V) {
                    self.exception(bus, 7);
                }
                return;
            }
            0x4E77 => {
                let ccr = self.pop16(bus);
                self.sr = (self.sr & 0xFF00) | (ccr & 0x1F);
                self.pc = self.pop32(bus);
                return;
            }
            0x4AFC => {
                self.pc = self.pc.wrapping_sub(2);
                self.exception(bus, 4);
                return;
            }
            _ => {}
        }
        match op & 0xFFF0 {
            0x4E40 => {
                self.exception(bus, 32 + (op & 0xF) as u32);
                return;
            }
            0x4E50 => {
                if op & 8 == 0 {
                    // LINK
                    let disp = self.fetch16(bus) as i16 as i32 as u32;
                    let v = self.a[r];
                    self.push32(bus, v);
                    self.a[r] = self.a[7];
                    self.a[7] = self.a[7].wrapping_add(disp);
                } else {
                    // UNLK
                    self.a[7] = self.a[r];
                    self.a[r] = self.pop32(bus);
                }
                return;
            }
            0x4E60 => {
                if !self.flag(S) {
                    self.pc = self.pc.wrapping_sub(2);
                    self.exception(bus, 8);
                    return;
                }
                if op & 8 == 0 {
                    self.other_sp = self.a[r];
                } else {
                    self.a[r] = self.other_sp;
                }
                return;
            }
            _ => {}
        }
        match op & 0xFFC0 {
            0x4E80 => {
                let a = self.ea_addr(bus, mode, reg);
                self.push32(bus, self.pc);
                self.pc = a;
                return;
            }
            0x4EC0 => {
                self.pc = self.ea_addr(bus, mode, reg);
                return;
            }
            0x40C0 => {
                let loc = self.ea(bus, mode, reg, 1);
                let sr = self.sr as u32;
                self.wr(bus, loc, 1, sr);
                return;
            }
            0x44C0 => {
                let loc = self.ea(bus, mode, reg, 1);
                let v = self.rd(bus, loc, 1) as u16;
                self.sr = (self.sr & 0xFF00) | (v & 0x1F);
                return;
            }
            0x46C0 => {
                if !self.flag(S) {
                    self.pc = self.pc.wrapping_sub(2);
                    self.exception(bus, 8);
                    return;
                }
                let loc = self.ea(bus, mode, reg, 1);
                let v = self.rd(bus, loc, 1) as u16;
                self.set_sr(v);
                return;
            }
            0x4800 => {
                // NBCD
                let loc = self.ea(bus, mode, reg, 0);
                let d = self.rd(bus, loc, 0);
                let res = self.bcd_sub(0, d);
                self.wr(bus, loc, 0, res);
                return;
            }
            0x4840 => {
                if mode == 0 {
                    let v = self.d[r].rotate_left(16);
                    self.d[r] = v;
                    let x = self.sr & X;
                    self.set_nz(2, v);
                    self.sr |= x;
                } else {
                    let a = self.ea_addr(bus, mode, reg);
                    self.push32(bus, a);
                }
                return;
            }
            0x4AC0 => {
                // TAS
                let loc = self.ea(bus, mode, reg, 0);
                let v = self.rd(bus, loc, 0);
                let x = self.sr & X;
                self.set_nz(0, v);
                self.sr |= x;
                self.wr(bus, loc, 0, v | 0x80);
                return;
            }
            _ => {}
        }
        if op & 0xFB80 == 0x4880 {
            let long = op & 0x40 != 0;
            if mode == 0 {
                // EXT
                let x = self.sr & X;
                if long {
                    let v = self.d[r] as u16 as i16 as i32 as u32;
                    self.d[r] = v;
                    self.set_nz(2, v);
                } else {
                    let v = self.d[r] as u8 as i8 as i16 as u16 as u32;
                    self.d[r] = (self.d[r] & 0xFFFF_0000) | v;
                    self.set_nz(1, v);
                }
                self.sr |= x;
                return;
            }
            // MOVEM
            let sz: u8 = if long { 2 } else { 1 };
            let list = self.fetch16(bus);
            let step = if long { 4 } else { 2 };
            if op & 0x400 == 0 {
                // registers to memory
                if mode == 4 {
                    let mut a = self.a[r];
                    for i in (0..16).rev() {
                        if list & (1 << (15 - i)) != 0 {
                            a = a.wrapping_sub(step);
                            let v = if i < 8 { self.d[i] } else { self.a[i - 8] };
                            self.write_sz(bus, sz, a, v);
                        }
                    }
                    self.a[r] = a;
                } else {
                    let mut a = self.ea_addr(bus, mode, reg);
                    for i in 0..16 {
                        if list & (1 << i) != 0 {
                            let v = if i < 8 { self.d[i] } else { self.a[i - 8] };
                            self.write_sz(bus, sz, a, v);
                            a = a.wrapping_add(step);
                        }
                    }
                }
            } else {
                let mut a = if mode == 3 { self.a[r] } else { self.ea_addr(bus, mode, reg) };
                for i in 0..16 {
                    if list & (1 << i) != 0 {
                        let v = self.read_sz(bus, sz, a);
                        let v = sext(sz, v) as u32;
                        if i < 8 {
                            self.d[i] = v;
                        } else {
                            self.a[i - 8] = v;
                        }
                        a = a.wrapping_add(step);
                    }
                }
                if mode == 3 {
                    self.a[r] = a;
                }
            }
            return;
        }
        let sz = ((op >> 6) & 3) as u8;
        match (op >> 8) & 0xF {
            0x0 => {
                // NEGX
                let loc = self.ea(bus, mode, reg, sz);
                let d = self.rd(bus, loc, sz);
                let x = self.flag(X);
                let res = self.sub(sz, d, 0, x, true);
                self.wr(bus, loc, sz, res);
            }
            0x2 => {
                let loc = self.ea(bus, mode, reg, sz);
                self.wr(bus, loc, sz, 0);
                self.sr = (self.sr & !(N | V | C)) | Z;
            }
            0x4 => {
                let loc = self.ea(bus, mode, reg, sz);
                let d = self.rd(bus, loc, sz);
                let res = self.sub(sz, d, 0, false, true);
                self.wr(bus, loc, sz, res);
            }
            0x6 => {
                let loc = self.ea(bus, mode, reg, sz);
                let d = !self.rd(bus, loc, sz);
                self.wr(bus, loc, sz, d);
                let x = self.sr & X;
                self.set_nz(sz, d);
                self.sr |= x;
            }
            0xA => {
                let loc = self.ea(bus, mode, reg, sz);
                let d = self.rd(bus, loc, sz);
                let x = self.sr & X;
                self.set_nz(sz, d);
                self.sr |= x;
            }
            _ => {
                self.pc = self.pc.wrapping_sub(2);
                self.exception(bus, 4);
            }
        }
    }

    fn bcd_add(&mut self, s: u32, d: u32) -> u32 {
        let x = self.flag(X) as u32;
        let mut lo = (d & 0xF) + (s & 0xF) + x;
        let mut res = (d & 0xF0) + (s & 0xF0);
        if lo > 9 {
            lo += 6;
        }
        res += lo;
        let carry = res > 0x99;
        if carry {
            res += 0x60;
        }
        let res = res & 0xFF;
        self.setf(X, carry);
        self.setf(C, carry);
        if res != 0 {
            self.sr &= !Z;
        }
        self.setf(N, res & 0x80 != 0);
        res
    }

    fn bcd_sub(&mut self, s: u32, d: u32) -> u32 {
        let x = self.flag(X) as i32;
        let mut lo = (d & 0xF) as i32 - (s & 0xF) as i32 - x;
        let mut hi = (d & 0xF0) as i32 - (s & 0xF0) as i32;
        if lo < 0 {
            lo += 10;
            hi -= 0x10;
        }
        let mut res = hi + lo;
        let borrow = res < 0;
        if borrow {
            res += 0xA0;
        }
        let res = (res as u32) & 0xFF;
        self.setf(X, borrow);
        self.setf(C, borrow);
        if res != 0 {
            self.sr &= !Z;
        }
        self.setf(N, res & 0x80 != 0);
        res
    }

    fn op_or_and<B: M68kBus>(&mut self, bus: &mut B, op: u16) {
        let mode = (op >> 3) & 7;
        let reg = op & 7;
        let rx = ((op >> 9) & 7) as usize;
        let is_and = op >> 12 == 0xC;
        let opmode = (op >> 6) & 7;
        if opmode == 3 || opmode == 7 {
            let loc = self.ea(bus, mode, reg, 1);
            let s = self.rd(bus, loc, 1);
            let signed = opmode == 7;
            if is_and {
                // MULU / MULS
                let r = if signed {
                    ((self.d[rx] as u16 as i16 as i32) * (s as u16 as i16 as i32)) as u32
                } else {
                    (self.d[rx] & 0xFFFF) * (s & 0xFFFF)
                };
                self.d[rx] = r;
                let x = self.sr & X;
                self.set_nz(2, r);
                self.sr |= x;
                self.budget -= 38;
            } else {
                // DIVU / DIVS
                if s & 0xFFFF == 0 {
                    self.exception(bus, 5);
                    return;
                }
                self.budget -= 120;
                let x = self.sr & X;
                if signed {
                    let dv = self.d[rx] as i32;
                    let sv = s as u16 as i16 as i32;
                    if dv == i32::MIN && sv == -1 {
                        self.sr = (self.sr & !(N | Z | C)) | V;
                        return;
                    }
                    let q = dv / sv;
                    let rem = dv % sv;
                    if !(-32768..=32767).contains(&q) {
                        self.sr = (self.sr & !C) | V | N;
                        return;
                    }
                    self.d[rx] = ((rem as u32) << 16) | (q as u32 & 0xFFFF);
                    self.set_nz(1, q as u32);
                } else {
                    let dv = self.d[rx];
                    let sv = s & 0xFFFF;
                    let q = dv / sv;
                    let rem = dv % sv;
                    if q > 0xFFFF {
                        self.sr = (self.sr & !C) | V | N;
                        return;
                    }
                    self.d[rx] = (rem << 16) | q;
                    self.set_nz(1, q);
                }
                self.sr |= x;
            }
            return;
        }
        if opmode >= 4 && mode <= 1 {
            if opmode == 4 {
                // ABCD / SBCD
                let (s, d, dst) = if mode == 0 {
                    (self.d[reg as usize] & 0xFF, self.d[rx] & 0xFF, Loc::D(rx))
                } else {
                    self.a[reg as usize] = self.a[reg as usize].wrapping_sub(if reg == 7 { 2 } else { 1 });
                    let sa = self.a[reg as usize];
                    let s = self.read8(bus, sa) as u32;
                    self.a[rx] = self.a[rx].wrapping_sub(if rx == 7 { 2 } else { 1 });
                    let da = self.a[rx];
                    let d = self.read8(bus, da) as u32;
                    (s, d, Loc::M(da))
                };
                let r = if is_and { self.bcd_add(s, d) } else { self.bcd_sub(s, d) };
                self.wr(bus, dst, 0, r);
                return;
            }
            if is_and {
                // EXG
                let ry = reg as usize;
                match opmode {
                    5 => {
                        if mode == 0 {
                            self.d.swap(rx, ry);
                        } else {
                            self.a.swap(rx, ry);
                        }
                    }
                    6 => {
                        if mode == 1 {
                            std::mem::swap(&mut self.d[rx], &mut self.a[ry]);
                        }
                    }
                    _ => {}
                }
                return;
            }
        }
        let sz = (opmode & 3) as u8;
        let loc = self.ea(bus, mode, reg, sz);
        let e = self.rd(bus, loc, sz);
        let r = if is_and { e & self.d[rx] } else { e | self.d[rx] };
        if opmode < 4 {
            let m = mask(sz);
            self.d[rx] = (self.d[rx] & !m) | (r & m);
        } else {
            self.wr(bus, loc, sz, r);
        }
        let x = self.sr & X;
        self.set_nz(sz, r);
        self.sr |= x;
    }

    fn op_add_sub<B: M68kBus>(&mut self, bus: &mut B, op: u16) {
        let mode = (op >> 3) & 7;
        let reg = op & 7;
        let rx = ((op >> 9) & 7) as usize;
        let is_add = op >> 12 == 0xD;
        let opmode = (op >> 6) & 7;
        if opmode == 3 || opmode == 7 {
            // ADDA / SUBA
            let sz = if opmode == 3 { 1 } else { 2 };
            let loc = self.ea(bus, mode, reg, sz);
            let s = sext(sz, self.rd(bus, loc, sz)) as u32;
            self.a[rx] = if is_add { self.a[rx].wrapping_add(s) } else { self.a[rx].wrapping_sub(s) };
            self.budget -= 4;
            return;
        }
        let sz = (opmode & 3) as u8;
        if opmode >= 4 && mode <= 1 {
            // ADDX / SUBX
            let x = self.flag(X);
            if mode == 0 {
                let s = self.d[reg as usize];
                let d = self.d[rx];
                let r = if is_add { self.add(sz, s, d, x) } else { self.sub(sz, s, d, x, true) };
                let m = mask(sz);
                self.d[rx] = (self.d[rx] & !m) | (r & m);
            } else {
                let dec = |r: usize| if sz == 0 && r == 7 { 2 } else { 1 << sz };
                self.a[reg as usize] = self.a[reg as usize].wrapping_sub(dec(reg as usize));
                let sa = self.a[reg as usize];
                let s = self.read_sz(bus, sz, sa);
                self.a[rx] = self.a[rx].wrapping_sub(dec(rx));
                let da = self.a[rx];
                let d = self.read_sz(bus, sz, da);
                let r = if is_add { self.add(sz, s, d, x) } else { self.sub(sz, s, d, x, true) };
                self.write_sz(bus, sz, da, r);
            }
            return;
        }
        let loc = self.ea(bus, mode, reg, sz);
        let e = self.rd(bus, loc, sz);
        if opmode < 4 {
            let d = self.d[rx];
            let r = if is_add { self.add(sz, e, d, false) } else { self.sub(sz, e, d, false, true) };
            let m = mask(sz);
            self.d[rx] = (self.d[rx] & !m) | (r & m);
        } else {
            let s = self.d[rx];
            let r = if is_add { self.add(sz, s, e, false) } else { self.sub(sz, s, e, false, true) };
            self.wr(bus, loc, sz, r);
        }
    }

    fn op_cmp_eor<B: M68kBus>(&mut self, bus: &mut B, op: u16) {
        let mode = (op >> 3) & 7;
        let reg = op & 7;
        let rx = ((op >> 9) & 7) as usize;
        let opmode = (op >> 6) & 7;
        if opmode == 3 || opmode == 7 {
            let sz = if opmode == 3 { 1 } else { 2 };
            let loc = self.ea(bus, mode, reg, sz);
            let s = sext(sz, self.rd(bus, loc, sz)) as u32;
            let d = self.a[rx];
            self.sub(2, s, d, false, false);
            return;
        }
        let sz = (opmode & 3) as u8;
        if opmode < 3 {
            let loc = self.ea(bus, mode, reg, sz);
            let s = self.rd(bus, loc, sz);
            let d = self.d[rx];
            self.sub(sz, s, d, false, false);
            return;
        }
        if mode == 1 {
            // CMPM
            let inc = |r: usize| if sz == 0 && r == 7 { 2 } else { 1 << sz };
            let sa = self.a[reg as usize];
            self.a[reg as usize] = sa.wrapping_add(inc(reg as usize));
            let s = self.read_sz(bus, sz, sa);
            let da = self.a[rx];
            self.a[rx] = da.wrapping_add(inc(rx));
            let d = self.read_sz(bus, sz, da);
            self.sub(sz, s, d, false, false);
            return;
        }
        let loc = self.ea(bus, mode, reg, sz);
        let r = self.rd(bus, loc, sz) ^ self.d[rx];
        self.wr(bus, loc, sz, r);
        let x = self.sr & X;
        self.set_nz(sz, r);
        self.sr |= x;
    }

    fn op_shift<B: M68kBus>(&mut self, bus: &mut B, op: u16) {
        let sz = ((op >> 6) & 3) as u8;
        let left = op & 0x100 != 0;
        if sz == 3 {
            // Memory shift by 1, word size
            let mode = (op >> 3) & 7;
            let reg = op & 7;
            let kind = (op >> 9) & 3;
            let loc = self.ea(bus, mode, reg, 1);
            let v = self.rd(bus, loc, 1);
            let r = self.shift(1, kind, left, v, 1);
            self.wr(bus, loc, 1, r);
            return;
        }
        let r = (op & 7) as usize;
        let cnt = if op & 0x20 != 0 {
            self.d[((op >> 9) & 7) as usize] & 63
        } else {
            let c = ((op >> 9) & 7) as u32;
            if c == 0 {
                8
            } else {
                c
            }
        };
        let kind = (op >> 3) & 3;
        let v = self.d[r] & mask(sz);
        let res = self.shift(sz, kind, left, v, cnt);
        let m = mask(sz);
        self.d[r] = (self.d[r] & !m) | (res & m);
        self.budget -= 2 + 2 * cnt as i64;
    }

    fn shift(&mut self, sz: u8, kind: u16, left: bool, v: u32, cnt: u32) -> u32 {
        let m = mask(sz);
        let ms = msb(sz);
        let bits = match sz {
            0 => 8,
            1 => 16,
            _ => 32,
        };
        let mut v = v & m;
        let mut c = false;
        let mut ovf = false;
        let mut x = self.flag(X);
        match kind {
            0 => {
                // ASx
                for _ in 0..cnt {
                    if left {
                        c = v & ms != 0;
                        let nv = (v << 1) & m;
                        if (nv ^ v) & ms != 0 {
                            ovf = true;
                        }
                        v = nv;
                    } else {
                        c = v & 1 != 0;
                        v = (v >> 1) | (v & ms);
                    }
                    x = c;
                }
            }
            1 => {
                // LSx
                for _ in 0..cnt {
                    if left {
                        c = v & ms != 0;
                        v = (v << 1) & m;
                    } else {
                        c = v & 1 != 0;
                        v >>= 1;
                    }
                    x = c;
                }
            }
            2 => {
                // ROXx
                for _ in 0..cnt {
                    if left {
                        c = v & ms != 0;
                        v = ((v << 1) | x as u32) & m;
                    } else {
                        c = v & 1 != 0;
                        v = (v >> 1) | if x { ms } else { 0 };
                    }
                    x = c;
                }
                if cnt == 0 {
                    c = x;
                }
            }
            _ => {
                // ROx
                let n = cnt % bits;
                if cnt != 0 {
                    if left {
                        v = ((v << n) | (v >> ((bits - n) % bits))) & m;
                        if n == 0 {
                            v &= m;
                        }
                        c = v & 1 != 0;
                    } else {
                        v = ((v >> n) | (v << ((bits - n) % bits))) & m;
                        c = v & ms != 0;
                    }
                }
            }
        }
        self.sr &= !(N | Z | V | C);
        if kind != 3 && cnt != 0 {
            self.setf(X, x);
        }
        if kind == 2 && cnt == 0 {
            self.setf(C, x);
        } else {
            self.setf(C, c && cnt != 0);
        }
        self.setf(V, ovf);
        self.setf(Z, v == 0);
        self.setf(N, v & ms != 0);
        v
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Ram(Vec<u8>);
    impl M68kBus for Ram {
        fn read8(&mut self, a: u32) -> u8 {
            self.0[a as usize % self.0.len()]
        }
        fn read16(&mut self, a: u32) -> u16 {
            let a = a as usize % self.0.len();
            u16::from_be_bytes([self.0[a], self.0[a + 1]])
        }
        fn write8(&mut self, a: u32, v: u8) {
            let l = self.0.len();
            self.0[a as usize % l] = v;
        }
        fn write16(&mut self, a: u32, v: u16) {
            let l = self.0.len();
            let a = a as usize % l;
            self.0[a..a + 2].copy_from_slice(&v.to_be_bytes());
        }
    }

    fn run_prog(prog: &[u16], steps: i64) -> M68k {
        let mut ram = Ram(vec![0; 0x10000]);
        ram.write16(0, 0);
        ram.write16(2, 0x8000);
        ram.write16(4, 0);
        ram.write16(6, 0x100);
        for (i, w) in prog.iter().enumerate() {
            ram.write16(0x100 + i as u32 * 2, *w);
        }
        let mut cpu = M68k::new();
        cpu.reset(&mut ram);
        cpu.run(&mut ram, steps);
        cpu
    }

    #[test]
    fn moveq_add_loop() {
        // moveq #0,d0 ; moveq #9,d1 ; loop: addq.l #2,d0 ; dbra d1,loop ; stop #$2700
        let cpu = run_prog(&[0x7000, 0x7209, 0x5480, 0x51C9, 0xFFFC, 0x4E72, 0x2700], 2000);
        assert_eq!(cpu.d[0], 20);
    }

    #[test]
    fn mulu_divu() {
        // move.w #300,d0 ; mulu #200,d0 ; divu #7,d0 ; stop
        let cpu = run_prog(&[0x303C, 300, 0xC0FC, 200, 0x80FC, 7, 0x4E72, 0x2700], 2000);
        assert_eq!(cpu.d[0] & 0xFFFF, 60000 / 7);
        assert_eq!(cpu.d[0] >> 16, 60000 % 7);
    }
}
