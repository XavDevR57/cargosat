//! Cartridge slot (A-bus CS0/CS1): extended RAM carts.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CartKind {
    None,
    /// 1 MB extended RAM (cart ID 0x5A).
    Ram1MB,
    /// 4 MB extended RAM (cart ID 0x5C).
    Ram4MB,
}

pub struct Cart {
    pub kind: CartKind,
    ram: Vec<u8>,
}

impl Cart {
    pub fn new(kind: CartKind) -> Self {
        let size = match kind {
            CartKind::None => 0,
            CartKind::Ram1MB => 0x100000,
            CartKind::Ram4MB => 0x400000,
        };
        Cart { kind, ram: vec![0; size] }
    }

    fn id(&self) -> u8 {
        match self.kind {
            CartKind::None => 0xFF,
            CartKind::Ram1MB => 0x5A,
            CartKind::Ram4MB => 0x5C,
        }
    }

    #[inline(always)]
    fn ram_index(&self, a: u32) -> Option<usize> {
        match self.kind {
            CartKind::None => None,
            CartKind::Ram1MB => {
                if (0x0240_0000..0x0280_0000).contains(&a) {
                    // Two 512 KB banks at 0x02400000 and 0x02600000, each mirrored.
                    let bank = ((a >> 21) & 1) as usize;
                    Some(bank * 0x80000 + (a & 0x7FFFF) as usize)
                } else {
                    None
                }
            }
            CartKind::Ram4MB => {
                if (0x0240_0000..0x0280_0000).contains(&a) {
                    Some((a & 0x3FFFFF) as usize)
                } else {
                    None
                }
            }
        }
    }

    pub fn read8(&self, a: u32) -> u8 {
        if a == 0x04FF_FFFF {
            return self.id();
        }
        match self.ram_index(a) {
            Some(i) => self.ram[i],
            None => 0xFF,
        }
    }

    pub fn read16(&self, a: u32) -> u16 {
        if a >= 0x04FF_FFFE && a < 0x0500_0000 {
            return 0xFF00 | self.id() as u16;
        }
        match self.ram_index(a) {
            Some(i) => u16::from_be_bytes([self.ram[i], self.ram[i + 1]]),
            None => 0xFFFF,
        }
    }

    pub fn write8(&mut self, a: u32, v: u8) {
        if let Some(i) = self.ram_index(a) {
            self.ram[i] = v;
        }
    }

    pub fn write16(&mut self, a: u32, v: u16) {
        if let Some(i) = self.ram_index(a) {
            self.ram[i..i + 2].copy_from_slice(&v.to_be_bytes());
        }
    }
}
