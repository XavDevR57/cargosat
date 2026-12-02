//! Saturn system bus: memory map shared by both SH-2s, the SCU DMA engine
//! and the SCU DSP data path.

use crate::cart::{Cart, CartKind};
use crate::cdblock::CdBlock;
use crate::scsp::Scsp;
use crate::scu::{self, DspBus, Scu};
use crate::sh2::Sh2Bus;
use crate::smpc::{Region, Smpc};
use crate::vdp1::Vdp1;
use crate::vdp2::Vdp2;

pub const BIOS_SIZE: usize = 0x80000;
pub const BACKUP_SIZE: usize = 0x8000;
const BACKUP_HEADER: &[u8; 16] = b"BackUpRam Format";
const BACKUP_BLOCK: usize = 0x40;

/// Empty, formatted internal backup RAM: the first block repeats the header.
pub fn formatted_backup() -> Box<[u8]> {
    let mut m = vec![0u8; BACKUP_SIZE];
    for (i, b) in m[..BACKUP_BLOCK].iter_mut().enumerate() {
        *b = BACKUP_HEADER[i & 0xF];
    }
    m.into_boxed_slice()
}

/// True when `m` starts with a valid header block followed by an empty block.
pub fn backup_is_formatted(m: &[u8]) -> bool {
    m.len() >= BACKUP_BLOCK * 2
        && m[..BACKUP_BLOCK].iter().enumerate().all(|(i, &b)| b == BACKUP_HEADER[i & 0xF])
        && m[BACKUP_BLOCK..BACKUP_BLOCK * 2].iter().all(|&b| b == 0)
}

pub struct Bus {
    pub bios: Box<[u8]>,
    pub wram_low: Box<[u8]>,
    pub wram_high: Box<[u8]>,
    pub backup: Box<[u8]>,
    pub backup_dirty: bool,
    pub scu: Scu,
    pub smpc: Smpc,
    pub vdp1: Vdp1,
    pub vdp2: Vdp2,
    pub cdb: CdBlock,
    pub scsp: Scsp,
    pub cart: Cart,
    /// Written SINIT (0x0100_0000) / MINIT (0x0180_0000): FRT input capture
    /// to raise on the slave / master respectively.
    pub minit: bool,
    pub sinit: bool,
    /// Slave SH-2 external interrupt (level, vector), cleared on acknowledge.
    pub slave_irl: u8,
    pub slave_vec: u8,
    wait: u32,
}

#[inline(always)]
fn rd16(m: &[u8], i: usize) -> u16 {
    u16::from_be_bytes([m[i], m[i + 1]])
}
#[inline(always)]
fn rd32(m: &[u8], i: usize) -> u32 {
    u32::from_be_bytes([m[i], m[i + 1], m[i + 2], m[i + 3]])
}
#[inline(always)]
fn wr16(m: &mut [u8], i: usize, v: u16) {
    m[i..i + 2].copy_from_slice(&v.to_be_bytes());
}
#[inline(always)]
fn wr32(m: &mut [u8], i: usize, v: u32) {
    m[i..i + 4].copy_from_slice(&v.to_be_bytes());
}

impl Bus {
    pub fn new(bios: Vec<u8>, region: Region) -> Self {
        let mut b = vec![0u8; BIOS_SIZE];
        let n = bios.len().min(BIOS_SIZE);
        b[..n].copy_from_slice(&bios[..n]);
        let mut vdp2 = Vdp2::new();
        vdp2.reset(region.is_pal());
        Bus {
            bios: b.into_boxed_slice(),
            wram_low: vec![0; 0x100000].into_boxed_slice(),
            wram_high: vec![0; 0x100000].into_boxed_slice(),
            backup: formatted_backup(),
            backup_dirty: false,
            scu: Scu::new(),
            smpc: Smpc::new(region),
            vdp1: Vdp1::new(),
            vdp2,
            cdb: CdBlock::new(),
            scsp: Scsp::new(),
            cart: Cart::new(CartKind::None),
            minit: false,
            sinit: false,
            slave_irl: 0,
            slave_vec: 0,
            wait: 0,
        }
    }

    // ------------------------------------------------------------------
    // 16-bit primitive accessors (most devices are 16-bit wide).
    // ------------------------------------------------------------------

    fn read16_slow(&mut self, a: u32) -> u16 {
        match a >> 20 {
            0x00 => rd16(&self.bios, (a & 0x7FFFE) as usize),
            0x01 => {
                if a < 0x0018_0000 {
                    0xFF00 | self.smpc.read(a | 1) as u16
                } else {
                    0xFF00 | self.backup[((a >> 1) & 0x7FFF) as usize] as u16
                }
            }
            0x02 => rd16(&self.wram_low, (a & 0xFFFFE) as usize),
            0x20..=0x4F => {
                self.wait += 8;
                self.cart.read16(a)
            }
            0x58 => {
                self.wait += 8;
                if a & 0x7FFF < 0x1000 || a & 0xF_8000 == 0x1_8000 {
                    self.cdb.read16((a & 0x3F) >> 2)
                } else {
                    0
                }
            }
            0x5A => {
                self.wait += 4;
                rd16(&self.scsp.core.ram, (a & 0x7FFFE) as usize)
            }
            0x5B => {
                self.wait += 4;
                self.scsp.core.reg_read16(a & 0xFFE)
            }
            0x5C => {
                self.wait += 2;
                if a < 0x05C8_0000 {
                    self.vdp1.vram_read16(a)
                } else {
                    self.vdp1.fb_read16(a & 0x3FFFE)
                }
            }
            0x5D => {
                self.wait += 2;
                self.vdp1.reg_read16(a)
            }
            0x5E => {
                self.wait += 2;
                self.vdp2.vram_read16(a)
            }
            0x5F => {
                self.wait += 2;
                if a < 0x05F8_0000 {
                    self.vdp2.cram_read16(a)
                } else if a < 0x05FC_0000 {
                    self.vdp2.reg_read16(a)
                } else if (0x05FE_0000..0x05FF_0000).contains(&a) {
                    let w = self.scu.read32(a & !3);
                    if a & 2 == 0 {
                        (w >> 16) as u16
                    } else {
                        w as u16
                    }
                } else {
                    0
                }
            }
            0x60..=0x7F => rd16(&self.wram_high, (a & 0xFFFFE) as usize),
            _ => 0,
        }
    }

    fn write16_slow(&mut self, a: u32, v: u16) {
        match a >> 20 {
            0x01 => {
                if a < 0x0018_0000 {
                    self.smpc.write(a | 1, v as u8);
                } else {
                    self.backup[((a >> 1) & 0x7FFF) as usize] = v as u8;
                    self.backup_dirty = true;
                }
            }
            0x02 => wr16(&mut self.wram_low, (a & 0xFFFFE) as usize, v),
            0x10..=0x17 => self.sinit = true,
            0x18..=0x1F => self.minit = true,
            0x20..=0x4F => {
                self.wait += 8;
                self.cart.write16(a, v);
            }
            0x58 => {
                self.wait += 8;
                if a & 0x7FFF < 0x1000 || a & 0xF_8000 == 0x1_8000 {
                    self.cdb.write16((a & 0x3F) >> 2, v, 0xFFFF);
                }
            }
            0x5A => {
                self.wait += 4;
                wr16(&mut self.scsp.core.ram, (a & 0x7FFFE) as usize, v);
            }
            0x5B => {
                self.wait += 4;
                self.scsp.core.reg_write16(a & 0xFFE, v, 0xFFFF);
            }
            0x5C => {
                self.wait += 2;
                if a < 0x05C8_0000 {
                    self.vdp1.vram_write16(a, v);
                } else {
                    self.vdp1.fb_write16(a & 0x3FFFE, v);
                }
            }
            0x5D => {
                self.wait += 2;
                self.vdp1.reg_write16(a, v);
            }
            0x5E => {
                self.wait += 2;
                self.vdp2.vram_write16(a, v);
            }
            0x5F => {
                self.wait += 2;
                if a < 0x05F8_0000 {
                    self.vdp2.cram_write16(a, v);
                } else if a < 0x05FC_0000 {
                    self.vdp2.reg_write16(a, v);
                } else if (0x05FE_0000..0x05FF_0000).contains(&a) {
                    let sh = if a & 2 == 0 { 16 } else { 0 };
                    self.scu.write32(a & !3, (v as u32) << sh, 0xFFFF << sh);
                    self.service_scu_dma();
                }
            }
            0x60..=0x7F => wr16(&mut self.wram_high, (a & 0xFFFFE) as usize, v),
            _ => {}
        }
    }

    fn read8_slow(&mut self, a: u32) -> u8 {
        match a >> 20 {
            0x00 => self.bios[(a & 0x7FFFF) as usize],
            0x01 => {
                if a & 1 == 0 {
                    0xFF
                } else if a < 0x0018_0000 {
                    self.smpc.read(a)
                } else {
                    self.backup[((a >> 1) & 0x7FFF) as usize]
                }
            }
            0x02 => self.wram_low[(a & 0xFFFFF) as usize],
            0x20..=0x4F => {
                self.wait += 8;
                self.cart.read8(a)
            }
            0x5A => self.scsp.core.ram[(a & 0x7FFFF) as usize],
            0x5B => self.scsp.core.reg_read8(a & 0xFFF),
            0x5E => self.vdp2.vram_read8(a),
            0x60..=0x7F => self.wram_high[(a & 0xFFFFF) as usize],
            _ => {
                let w = self.read16_slow(a & !1);
                if a & 1 == 0 {
                    (w >> 8) as u8
                } else {
                    w as u8
                }
            }
        }
    }

    fn write8_slow(&mut self, a: u32, v: u8) {
        match a >> 20 {
            0x01 => {
                if a & 1 != 0 {
                    if a < 0x0018_0000 {
                        self.smpc.write(a, v);
                    } else {
                        self.backup[((a >> 1) & 0x7FFF) as usize] = v;
                        self.backup_dirty = true;
                    }
                }
            }
            0x02 => self.wram_low[(a & 0xFFFFF) as usize] = v,
            // Byte writes to SINIT/MINIT do not trigger the input capture.
            0x10..=0x1F => {}
            0x20..=0x4F => self.cart.write8(a, v),
            0x5A => self.scsp.core.ram[(a & 0x7FFFF) as usize] = v,
            0x5B => self.scsp.core.reg_write8(a & 0xFFF, v),
            0x5C => {
                if a < 0x05C8_0000 {
                    self.vdp1.vram_write8(a, v);
                } else {
                    self.vdp1.fb_write8(a & 0x3FFFF, v);
                }
            }
            0x5E => self.vdp2.vram_write8(a, v),
            0x5F if a < 0x05F8_0000 => self.vdp2.cram_write8(a, v),
            0x5F if (0x05FE_0000..0x05FF_0000).contains(&a) => {
                let sh = (3 - (a & 3)) * 8;
                self.scu.write32(a & !3, (v as u32) << sh, 0xFF << sh);
                self.service_scu_dma();
            }
            0x58 | 0x5D | 0x5F => {
                // 16-bit-only registers: read-modify-write the containing word.
                let w = self.read16_slow(a & !1);
                let w = if a & 1 == 0 { (w & 0x00FF) | ((v as u16) << 8) } else { (w & 0xFF00) | v as u16 };
                self.write16_slow(a & !1, w);
            }
            0x60..=0x7F => self.wram_high[(a & 0xFFFFF) as usize] = v,
            _ => {}
        }
    }

    pub fn read32_bus(&mut self, a: u32) -> u32 {
        match a >> 20 {
            0x00 => rd32(&self.bios, (a & 0x7FFFC) as usize),
            0x02 => rd32(&self.wram_low, (a & 0xFFFFC) as usize),
            0x60..=0x7F => rd32(&self.wram_high, (a & 0xFFFFC) as usize),
            0x5F if (0x05FE_0000..0x05FF_0000).contains(&a) => {
                self.wait += 2;
                self.scu.read32(a)
            }
            _ => {
                let hi = self.read16_slow(a) as u32;
                let lo = self.read16_slow(a | 2) as u32;
                (hi << 16) | lo
            }
        }
    }

    pub fn write32_bus(&mut self, a: u32, v: u32) {
        match a >> 20 {
            0x02 => wr32(&mut self.wram_low, (a & 0xFFFFC) as usize, v),
            0x60..=0x7F => wr32(&mut self.wram_high, (a & 0xFFFFC) as usize, v),
            0x5F if (0x05FE_0000..0x05FF_0000).contains(&a) => {
                self.wait += 2;
                self.scu.write32(a, v, 0xFFFF_FFFF);
                self.service_scu_dma();
            }
            _ => {
                self.write16_slow(a, (v >> 16) as u16);
                self.write16_slow(a | 2, v as u16);
            }
        }
    }

    // ------------------------------------------------------------------
    // SCU DMA (executed instantly when started)
    // ------------------------------------------------------------------

    pub fn service_scu_dma(&mut self) {
        let mut guard = 0;
        while self.scu.dma_start_req != 0 && guard < 8 {
            guard += 1;
            for lvl in 0..3 {
                if self.scu.dma_start_req & (1 << lvl) != 0 {
                    self.scu.dma_start_req &= !(1 << lvl);
                    self.run_scu_dma(lvl);
                }
            }
        }
    }

    fn is_bbus(a: u32) -> bool {
        (0x05A0_0000..0x05FE_0000).contains(&(a & 0x07FF_FFFF))
    }

    fn dma_transfer(&mut self, mut src: u32, mut dst: u32, count: u32, read_add: u32, write_add: u32) -> (u32, u32) {
        let count = count.max(1);
        let mut done = 0u32;
        if Self::is_bbus(dst) {
            while done < count {
                let v = self.read32_bus(src & 0x07FF_FFFC);
                self.write16_slow(dst & 0x07FF_FFFE, (v >> 16) as u16);
                dst = dst.wrapping_add(write_add);
                self.write16_slow(dst & 0x07FF_FFFE, v as u16);
                dst = dst.wrapping_add(write_add);
                src = src.wrapping_add(read_add);
                done += 4;
            }
        } else {
            let wa = if write_add == 0 { 0 } else { 4 };
            while done < count {
                let v = self.read32_bus(src & 0x07FF_FFFC);
                self.write32_bus(dst & 0x07FF_FFFC, v);
                dst = dst.wrapping_add(wa);
                src = src.wrapping_add(read_add);
                done += 4;
            }
        }
        (src, dst)
    }

    fn run_scu_dma(&mut self, lvl: usize) {
        let d = self.scu.dma[lvl];
        let read_add = if d.read_add { 4 } else { 0 };
        let write_add = if d.write_add == 0 { 0 } else { 1u32 << d.write_add };
        self.scu.dma[lvl].active = true;
        if d.indirect {
            let mut table = d.write_addr;
            for _ in 0..4096 {
                let count = self.read32_bus(table & 0x07FF_FFFC);
                let dst = self.read32_bus((table + 4) & 0x07FF_FFFC);
                let src = self.read32_bus((table + 8) & 0x07FF_FFFC);
                let count = if count == 0 { if lvl == 0 { 0x10_0000 } else { 0x1000 } } else { count & 0xF_FFFF };
                self.dma_transfer(src & 0x07FF_FFFF, dst & 0x07FF_FFFF, count, read_add, write_add);
                table = table.wrapping_add(12);
                if src & 0x8000_0000 != 0 {
                    break;
                }
            }
            if d.write_update {
                self.scu.dma[lvl].write_addr = table & 0x07FF_FFFF;
            }
        } else {
            let count = if d.count == 0 { if lvl == 0 { 0x10_0000 } else { 0x1000 } } else { d.count };
            let (src, dst) = self.dma_transfer(d.read_addr, d.write_addr, count, read_add, write_add);
            if d.read_update {
                self.scu.dma[lvl].read_addr = src & 0x07FF_FFFF;
            }
            if d.write_update {
                self.scu.dma[lvl].write_addr = dst & 0x07FF_FFFF;
            }
        }
        self.scu.dma[lvl].active = false;
        let irq = match lvl {
            0 => scu::INT_L0_DMA,
            1 => scu::INT_L1_DMA,
            _ => scu::INT_L2_DMA,
        };
        self.scu.pulse_int(irq);
    }

    /// Run the SCU DSP for `cycles` SH-2 cycles if it is executing.
    pub fn run_dsp(&mut self, cycles: i32) {
        if !self.scu.dsp_running() {
            return;
        }
        if let Some(mut dsp) = self.scu.dsp.take() {
            dsp.run(self, cycles);
            let end = dsp.end_irq;
            dsp.end_irq = false;
            self.scu.dsp = Some(dsp);
            if end {
                self.scu.set_int(scu::INT_DSP_END, true);
            }
        }
    }
}

impl Sh2Bus for Bus {
    #[inline(always)]
    fn read8(&mut self, a: u32) -> u8 {
        if a >= 0x0600_0000 {
            return self.wram_high[(a & 0xFFFFF) as usize];
        }
        self.read8_slow(a)
    }
    #[inline(always)]
    fn read16(&mut self, a: u32) -> u16 {
        if a >= 0x0600_0000 {
            return rd16(&self.wram_high, (a & 0xFFFFE) as usize);
        }
        if a < 0x0010_0000 {
            return rd16(&self.bios, (a & 0x7FFFE) as usize);
        }
        self.read16_slow(a)
    }
    #[inline(always)]
    fn read32(&mut self, a: u32) -> u32 {
        if a >= 0x0600_0000 {
            return rd32(&self.wram_high, (a & 0xFFFFC) as usize);
        }
        self.read32_bus(a)
    }
    #[inline(always)]
    fn write8(&mut self, a: u32, v: u8) {
        if a >= 0x0600_0000 {
            self.wram_high[(a & 0xFFFFF) as usize] = v;
            return;
        }
        self.write8_slow(a, v)
    }
    #[inline(always)]
    fn write16(&mut self, a: u32, v: u16) {
        if a >= 0x0600_0000 {
            wr16(&mut self.wram_high, (a & 0xFFFFE) as usize, v);
            return;
        }
        self.write16_slow(a, v)
    }
    #[inline(always)]
    fn write32(&mut self, a: u32, v: u32) {
        if a >= 0x0600_0000 {
            wr32(&mut self.wram_high, (a & 0xFFFFC) as usize, v);
            return;
        }
        self.write32_bus(a, v)
    }
    fn irl(&self, master: bool) -> u8 {
        if master {
            self.scu.ilevel
        } else {
            self.slave_irl
        }
    }
    fn irq_ack(&mut self, master: bool) -> u8 {
        if master {
            self.scu.ack()
        } else {
            let v = self.slave_vec;
            self.slave_irl = 0;
            v
        }
    }
    #[inline(always)]
    fn take_wait(&mut self) -> u32 {
        std::mem::take(&mut self.wait)
    }
}

impl DspBus for Bus {
    fn dsp_read32(&mut self, a: u32) -> u32 {
        self.read32_bus(a & 0x07FF_FFFC)
    }
    fn dsp_write32(&mut self, a: u32, v: u32) {
        self.write32_bus(a & 0x07FF_FFFC, v)
    }
    fn dsp_write16(&mut self, a: u32, v: u16) {
        self.write16_slow(a & 0x07FF_FFFE, v)
    }
}
