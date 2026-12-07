//! Cartridge slot (A-bus CS0/CS1): extended RAM and backup memory carts.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CartKind {
    None,
    /// 1 MB extended RAM (cart ID 0x5A).
    Ram1MB,
    /// 4 MB extended RAM (cart ID 0x5C).
    Ram4MB,
    /// Backup memory (save) cartridge.
    Backup(BackupSize),
}

/// Capacity of a backup memory cartridge.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BackupSize {
    Mbit4,
    Mbit8,
    Mbit16,
    Mbit32,
}

impl BackupSize {
    pub const ALL: [BackupSize; 4] = [BackupSize::Mbit4, BackupSize::Mbit8, BackupSize::Mbit16, BackupSize::Mbit32];

    pub fn mbit(self) -> u32 {
        match self {
            BackupSize::Mbit4 => 4,
            BackupSize::Mbit8 => 8,
            BackupSize::Mbit16 => 16,
            BackupSize::Mbit32 => 32,
        }
    }

    pub fn from_mbit(mbit: u32) -> Option<BackupSize> {
        BackupSize::ALL.into_iter().find(|s| s.mbit() == mbit)
    }

    pub fn bytes(self) -> usize {
        self.mbit() as usize * 0x20000
    }

    fn id(self) -> u8 {
        match self {
            BackupSize::Mbit4 => 0x21,
            BackupSize::Mbit8 => 0x22,
            BackupSize::Mbit16 => 0x23,
            BackupSize::Mbit32 => 0x24,
        }
    }

    /// Block size of the backup RAM file system.
    fn block(self) -> usize {
        if self == BackupSize::Mbit32 {
            1024
        } else {
            512
        }
    }

    /// Empty, formatted memory: the first block repeats the header.
    pub fn formatted(self) -> Vec<u8> {
        const HEADER: &[u8; 16] = b"BackUpRam Format";
        let mut m = vec![0u8; self.bytes()];
        for (i, b) in m[..self.block()].iter_mut().enumerate() {
            *b = HEADER[i & 0xF];
        }
        m
    }

    /// True when `m` has this capacity and a valid header block.
    pub fn is_formatted(self, m: &[u8]) -> bool {
        m.len() == self.bytes() && m[..self.block()].iter().enumerate().all(|(i, &b)| b == b"BackUpRam Format"[i & 0xF])
    }
}

/// Extended RAM cartridge required by a game, from its product number
/// (list from Mednafen's game database).
pub fn ram_cart_for_product(product: &str) -> Option<CartKind> {
    const RAM_1MB: &[&str] = &[
        "T-1521G", "T-9904G", "T-1217G", "GS-9107", "T-20109G", "T-14411G", "T-7032H-50", "T-1215G", "T-3111G",
        "T-22205G", "T-20114G", "T-3105G", "T-99901G", "T-3119G", "T-3116G", "T-3104G", "610636008", "T-16509G",
        "T-16510G", "T-3108G", "T-3121G", "T-1515G",
    ];
    const RAM_4MB: &[&str] = &["T-1245G", "T-1248G", "T-1238G", "T-1230G", "T-1246G", "T-1229G", "T-1226G"];
    let p = product.trim();
    if RAM_4MB.contains(&p) {
        Some(CartKind::Ram4MB)
    } else if RAM_1MB.contains(&p) {
        Some(CartKind::Ram1MB)
    } else {
        None
    }
}

pub struct Cart {
    pub kind: CartKind,
    ram: Vec<u8>,
    /// Backup memory changed since the last `take_dirty`.
    dirty: bool,
}

impl Cart {
    pub fn new(kind: CartKind) -> Self {
        let ram = match kind {
            CartKind::None => Vec::new(),
            CartKind::Ram1MB => vec![0; 0x100000],
            CartKind::Ram4MB => vec![0; 0x400000],
            CartKind::Backup(size) => size.formatted(),
        };
        Cart { kind, ram, dirty: false }
    }

    fn id(&self) -> u8 {
        match self.kind {
            CartKind::None => 0xFF,
            CartKind::Ram1MB => 0x5A,
            CartKind::Ram4MB => 0x5C,
            CartKind::Backup(size) => size.id(),
        }
    }

    /// Backup memory contents (empty for other cartridges).
    pub fn backup(&self) -> &[u8] {
        match self.kind {
            CartKind::Backup(_) => &self.ram,
            _ => &[],
        }
    }

    /// Load saved backup memory; an image of another size or unformatted is
    /// replaced by an empty formatted one.
    pub fn load_backup(&mut self, data: &[u8]) {
        if let CartKind::Backup(size) = self.kind {
            self.ram = if size.is_formatted(data) { data.to_vec() } else { size.formatted() };
            self.dirty = false;
        }
    }

    pub fn take_dirty(&mut self) -> bool {
        std::mem::take(&mut self.dirty)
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
            CartKind::Backup(_) => None,
        }
    }

    /// Backup memory sits on the odd bytes of CS1 (0x04000000), mirrored.
    #[inline(always)]
    fn backup_index(&self, a: u32) -> Option<usize> {
        match self.kind {
            CartKind::Backup(_) if (0x0400_0000..0x0500_0000).contains(&a) => {
                Some((a as usize >> 1) & (self.ram.len() - 1))
            }
            _ => None,
        }
    }

    pub fn read8(&self, a: u32) -> u8 {
        if a == 0x04FF_FFFF {
            return self.id();
        }
        if let Some(i) = self.backup_index(a) {
            return if a & 1 != 0 { self.ram[i] } else { 0xFF };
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
        if let Some(i) = self.backup_index(a) {
            return 0xFF00 | self.ram[i] as u16;
        }
        match self.ram_index(a) {
            Some(i) => u16::from_be_bytes([self.ram[i], self.ram[i + 1]]),
            None => 0xFFFF,
        }
    }

    pub fn write8(&mut self, a: u32, v: u8) {
        if let Some(i) = self.backup_index(a) {
            if a & 1 != 0 && self.ram[i] != v {
                self.ram[i] = v;
                self.dirty = true;
            }
        } else if let Some(i) = self.ram_index(a) {
            self.ram[i] = v;
        }
    }

    pub fn write16(&mut self, a: u32, v: u16) {
        if self.backup_index(a).is_some() {
            self.write8(a | 1, v as u8);
        } else if let Some(i) = self.ram_index(a) {
            self.ram[i..i + 2].copy_from_slice(&v.to_be_bytes());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backup_cart_id_and_odd_bytes() {
        let mut c = Cart::new(CartKind::Backup(BackupSize::Mbit32));
        assert_eq!(c.read8(0x04FF_FFFF), 0x24);
        assert_eq!(c.read16(0x0400_0000), 0xFF42);
        assert_eq!(c.read8(0x0400_0001), b'B');
        assert_eq!(c.read8(0x0400_0000), 0xFF);
        c.write16(0x0400_4000, 0x1234);
        assert_eq!(c.backup()[0x2000], 0x34);
        assert!(c.take_dirty());
        c.write8(0x0400_4002, 0x56);
        assert_eq!(c.backup()[0x2001], 0);
        assert!(!c.take_dirty());
    }

    #[test]
    fn backup_cart_load_checks_size_and_format() {
        let mut c = Cart::new(CartKind::Backup(BackupSize::Mbit4));
        let mut img = BackupSize::Mbit4.formatted();
        img[0x400] = 0x80;
        c.load_backup(&img);
        assert_eq!(c.backup()[0x400], 0x80);
        c.load_backup(&BackupSize::Mbit8.formatted());
        assert_eq!(c.backup().len(), BackupSize::Mbit4.bytes());
        assert_eq!(c.backup()[0x400], 0);
    }

    #[test]
    fn ram_cart_database() {
        assert_eq!(ram_cart_for_product("T-1226G"), Some(CartKind::Ram4MB));
        assert_eq!(ram_cart_for_product("T-3108G  "), Some(CartKind::Ram1MB));
        assert_eq!(ram_cart_for_product("MK-81009"), None);
    }
}
