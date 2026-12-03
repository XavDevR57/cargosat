//! VDP2: background planes, rotation planes, priority/colour calculation and
//! final composition (line-based software renderer).

use crate::vdp1::Vdp1;

pub const MAX_W: usize = 704;
pub const MAX_H: usize = 512;

const L_SPR: usize = 0;
const L_RBG0: usize = 1;
const L_NBG0: usize = 2;
const NUM_LAYERS: usize = 6;

const F_CC: u8 = 1;
const F_SHADOW: u8 = 2;
const F_SELF_SHADOW: u8 = 4;
const F_SWIN: u8 = 8;

struct LayerLine {
    color: [u32; MAX_W],
    prio: [u8; MAX_W],
    flags: [u8; MAX_W],
    ratio: [u8; MAX_W],
    active: bool,
}

impl LayerLine {
    fn new() -> Box<Self> {
        Box::new(LayerLine { color: [0; MAX_W], prio: [0; MAX_W], flags: [0; MAX_W], ratio: [0; MAX_W], active: false })
    }
}

#[derive(Clone, Copy, Default)]
struct RotParam {
    xst_accum: i32,
    yst_accum: i32,
    ka_accum: u32,
    // Per-line computed values
    xsp: i32,
    ysp: i32,
    xp: i32,
    yp: i32,
    dx: i32,
    dy: i32,
    kx: i32,
    ky: i32,
    dkax: u32,
}

/// Tile/bitmap fetch configuration of one scroll screen.
#[derive(Clone, Copy)]
struct TileCfg {
    color_mode: u8, // 0:16 1:256 2:2048 3:RGB555 4:RGB888
    char_2x2: bool,
    pn_1word: bool,
    cnsm: bool,
    supp: u16,
    plane_w_pages: u32,
    plane_h_pages: u32,
    bitmap: bool,
    bm_w: u32,
    bm_h: u32,
    bm_base: u32,
    bm_pal: u32,
    bm_spr: bool,
    bm_scc: bool,
    cram_offs: u32,
    transparent_on: bool,
}

#[derive(Clone, Copy, Default)]
struct Dot {
    color: u32,
    msb: bool,
    opaque: bool,
    spr: bool,
    scc: bool,
}

pub struct Vdp2 {
    pub vram: Vec<u8>,
    pub cram: Vec<u8>,
    pub regs: [u16; 0x100],
    color_cache: Vec<u32>,

    pub line: u32,
    pub odd: bool,
    pub vblank: bool,
    pub hblank: bool,
    pub hcnt: u16,
    pal: bool,
    exlatch: bool,

    pub framebuffer: Vec<u32>,
    pub fb_width: usize,
    pub fb_height: usize,

    layers: Vec<Box<LayerLine>>,
    rot: [RotParam; 2],
    rot_sel: Box<[u8; MAX_W]>,
    rot_coeff: Box<[u32; MAX_W]>,
    win: [[bool; MAX_W]; 2],
    nbg_y_accum: [u32; 2],
    cur_lsa: [u32; 2],
    cur_scroll_x: [u32; 2],
    cur_scroll_y: [u32; 2],
    cur_zoom_x: [u32; 2],
    nbg23_y: [u32; 2],
    back_addr: u32,
    sprite_line: Box<[u16; MAX_W]>,

    /// How double-density interlaced fields are combined in `framebuffer`.
    pub deinterlace: Deinterlace,
    /// Lines of both fields as rendered, before deinterlacing.
    field_lines: Vec<u32>,
    /// Pixels that changed since the previous field of the same parity
    /// (`Deinterlace::Adaptive`).
    motion: Vec<bool>,
}

/// Presentation of double-density interlaced modes (448/480/512 lines).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Deinterlace {
    /// Full detail where the picture is still, interpolation where it moves.
    #[default]
    Adaptive,
    /// Average of the two fields: no combing, stable but softer image.
    Blend,
    /// Each field fills both lines: no combing, half the vertical detail.
    Bob,
    /// Interleave both fields, as a CRT shows them: moving objects get combed.
    Weave,
}

#[inline(always)]
fn rgb555(v: u16) -> u32 {
    let r = (v & 0x1F) as u32;
    let g = ((v >> 5) & 0x1F) as u32;
    let b = ((v >> 10) & 0x1F) as u32;
    ((r << 3 | r >> 2) << 16) | ((g << 3 | g >> 2) << 8) | (b << 3 | b >> 2)
}

#[inline(always)]
fn rgb888_bgr(v: u32) -> u32 {
    ((v & 0xFF) << 16) | (v & 0xFF00) | ((v >> 16) & 0xFF)
}

#[inline(always)]
fn sx(v: u32, bits: u32) -> i32 {
    ((v << (32 - bits)) as i32) >> (32 - bits)
}

impl Default for Vdp2 {
    fn default() -> Self {
        Self::new()
    }
}

impl Vdp2 {
    pub fn new() -> Self {
        Vdp2 {
            vram: vec![0; 0x80000],
            cram: vec![0; 0x1000],
            regs: [0; 0x100],
            color_cache: vec![0; 2048],
            line: 0,
            odd: false,
            vblank: false,
            hblank: false,
            hcnt: 0,
            pal: false,
            exlatch: false,
            framebuffer: vec![0; MAX_W * MAX_H],
            fb_width: 320,
            fb_height: 224,
            layers: (0..NUM_LAYERS).map(|_| LayerLine::new()).collect(),
            rot: [RotParam::default(); 2],
            rot_sel: Box::new([0; MAX_W]),
            rot_coeff: Box::new([0; MAX_W]),
            win: [[false; MAX_W]; 2],
            nbg_y_accum: [0; 2],
            cur_lsa: [0; 2],
            cur_scroll_x: [0; 2],
            cur_scroll_y: [0; 2],
            cur_zoom_x: [0x100; 2],
            nbg23_y: [0; 2],
            back_addr: 0,
            sprite_line: Box::new([0; MAX_W]),
            deinterlace: Deinterlace::default(),
            field_lines: vec![0; MAX_W * MAX_H],
            motion: vec![false; MAX_W * MAX_H],
        }
    }

    pub fn reset(&mut self, pal: bool) {
        self.regs = [0; 0x100];
        self.pal = pal;
        self.line = 0;
        self.odd = true;
        self.vblank = false;
        self.hblank = false;
    }

    /// Interlace field being displayed: TVSTAT.ODD=1 shows the even lines.
    #[inline(always)]
    fn field(&self) -> u32 {
        !self.odd as u32
    }

    #[inline(always)]
    fn reg(&self, byte_off: u32) -> u16 {
        self.regs[(byte_off >> 1) as usize]
    }

    // ------------------------------------------------------------------
    // Display geometry
    // ------------------------------------------------------------------

    pub fn display_on(&self) -> bool {
        self.reg(0x00) & 0x8000 != 0
    }

    pub fn hres(&self) -> usize {
        match self.reg(0x00) & 7 {
            0 | 4 => 320,
            1 | 5 => 352,
            2 | 6 => 640,
            _ => 704,
        }
    }

    /// True when the dot clock uses the 28.6 MHz (352/704) setting.
    pub fn clock_352(&self) -> bool {
        self.reg(0x00) & 1 != 0
    }

    pub fn vres(&self) -> u32 {
        match (self.reg(0x00) >> 4) & 3 {
            0 => 224,
            1 => 240,
            _ => {
                if self.pal {
                    256
                } else {
                    240
                }
            }
        }
    }

    pub fn interlace_mode(&self) -> u8 {
        ((self.reg(0x00) >> 6) & 3) as u8
    }

    pub fn double_density(&self) -> bool {
        self.interlace_mode() == 3
    }

    pub fn total_lines(&self) -> u32 {
        if self.pal {
            313
        } else {
            263
        }
    }

    pub fn set_pal(&mut self, pal: bool) {
        self.pal = pal;
    }

    // ------------------------------------------------------------------
    // Bus access
    // ------------------------------------------------------------------

    pub fn vram_read8(&self, a: u32) -> u8 {
        self.vram[(a & 0x7FFFF) as usize]
    }
    pub fn vram_read16(&self, a: u32) -> u16 {
        let i = (a & 0x7FFFE) as usize;
        u16::from_be_bytes([self.vram[i], self.vram[i + 1]])
    }
    pub fn vram_write8(&mut self, a: u32, v: u8) {
        self.vram[(a & 0x7FFFF) as usize] = v;
    }
    pub fn vram_write16(&mut self, a: u32, v: u16) {
        let i = (a & 0x7FFFE) as usize;
        self.vram[i..i + 2].copy_from_slice(&v.to_be_bytes());
    }

    fn cram_mode(&self) -> u32 {
        ((self.reg(0x0E) >> 12) & 3) as u32
    }

    fn cram_addr(&self, a: u32) -> usize {
        let a = a & 0xFFF;
        if self.cram_mode() == 0 {
            (a & 0x7FF) as usize
        } else {
            a as usize
        }
    }

    pub fn cram_read16(&self, a: u32) -> u16 {
        let i = self.cram_addr(a) & !1;
        u16::from_be_bytes([self.cram[i], self.cram[i + 1]])
    }

    pub fn cram_write16(&mut self, a: u32, v: u16) {
        let i = self.cram_addr(a) & !1;
        self.cram[i..i + 2].copy_from_slice(&v.to_be_bytes());
        self.update_color_cache_at(i);
    }

    pub fn cram_write8(&mut self, a: u32, v: u8) {
        let i = self.cram_addr(a);
        self.cram[i] = v;
        self.update_color_cache_at(i & !1);
    }

    fn update_color_cache_at(&mut self, byte: usize) {
        match self.cram_mode() {
            0 => {
                let idx = (byte >> 1) & 0x3FF;
                let w = u16::from_be_bytes([self.cram[idx * 2], self.cram[idx * 2 + 1]]);
                let c = rgb555(w) | ((w as u32 & 0x8000) << 16);
                self.color_cache[idx] = c;
                self.color_cache[idx + 0x400] = c;
            }
            1 => {
                let idx = (byte >> 1) & 0x7FF;
                let w = u16::from_be_bytes([self.cram[idx * 2], self.cram[idx * 2 + 1]]);
                self.color_cache[idx] = rgb555(w) | ((w as u32 & 0x8000) << 16);
            }
            _ => {
                let idx = (byte >> 2) & 0x3FF;
                let l = u32::from_be_bytes(self.cram[idx * 4..idx * 4 + 4].try_into().unwrap());
                let c = rgb888_bgr(l) | (l & 0x8000_0000);
                self.color_cache[idx] = c;
                self.color_cache[idx + 0x400] = c;
            }
        }
    }

    fn rebuild_color_cache(&mut self) {
        let step = if self.cram_mode() == 2 { 4 } else { 2 };
        let mut i = 0;
        while i < 0x1000 {
            self.update_color_cache_at(i);
            i += step;
        }
    }

    pub fn reg_read16(&mut self, a: u32) -> u16 {
        let a = a & 0x1FE;
        match a {
            0x04 => {
                let mut v = (self.exlatch as u16) << 9;
                v |= (self.vblank as u16) << 3;
                v |= (self.hblank as u16) << 2;
                v |= (self.odd as u16) << 1;
                v |= self.pal as u16;
                self.exlatch = false;
                v
            }
            0x06 => 0,
            0x08 => self.hcnt,
            0x0A => {
                if self.double_density() {
                    ((self.line << 1) | self.field()) as u16
                } else {
                    self.line as u16
                }
            }
            0x0E => self.reg(0x0E),
            _ => self.reg(a),
        }
    }

    pub fn reg_write16(&mut self, a: u32, v: u16) {
        let a = a & 0x1FE;
        let old_mode = self.cram_mode();
        self.regs[(a >> 1) as usize] = v;
        if a == 0x0E && self.cram_mode() != old_mode {
            self.rebuild_color_cache();
        }
    }

    // ------------------------------------------------------------------
    // Frame/line hooks
    // ------------------------------------------------------------------

    pub fn begin_frame(&mut self) {
        self.fb_width = self.hres();
        let lines = self.vres() as usize;
        self.fb_height = if self.double_density() { lines * 2 } else { lines };
        let bkta = ((self.reg(0xAC) as u32 & 7) << 16) | self.reg(0xAE) as u32;
        self.back_addr = bkta << 1;
        // The odd field of a double-density frame starts one line further down.
        let odd_dd = self.double_density() && self.field() == 1;
        if odd_dd && self.reg(0xAC) & 0x8000 != 0 {
            self.back_addr += 2;
        }
        let scrctl = self.reg(0x9A);
        for n in 0..2 {
            self.cur_lsa[n] = ((((self.reg(0xA0 + n as u32 * 4) as u32) & 7) << 16) | (self.reg(0xA2 + n as u32 * 4) as u32 & 0xFFFE)) << 1;
            self.nbg_y_accum[n] = if odd_dd { self.zoom_y(n) } else { 0 };
            let sc = (scrctl >> (n * 8)) as u32;
            if odd_dd && (sc >> 4) & 3 == 0 {
                self.cur_lsa[n] += line_scroll_entry_bytes(sc);
            }
            self.nbg23_y[n] = (self.reg(0x92 + n as u32 * 4) as u32 & 0x7FF) + odd_dd as u32;
        }
        for r in self.rot.iter_mut() {
            *r = RotParam::default();
        }
    }

    /// Render visible line `y` (0-based) into the framebuffer.
    pub fn render_line(&mut self, y: u32, vdp1: &mut Vdp1) {
        self.render_line_inner(y, vdp1);
        if self.double_density() && self.deinterlace != Deinterlace::Weave {
            self.deinterlace_line(y);
        }
    }

    /// Combine the line just drawn for this field with the other field's line.
    fn deinterlace_line(&mut self, y: u32) {
        let w = self.fb_width.min(MAX_W);
        let cur = (y * 2 + self.field()) as usize;
        let other = cur ^ 1;
        if other >= MAX_H {
            return;
        }
        let (c, o) = (cur * MAX_W, other * MAX_W);
        match self.deinterlace {
            Deinterlace::Weave => {}
            Deinterlace::Adaptive => {
                for x in 0..w {
                    let new = self.framebuffer[c + x];
                    self.motion[c + x] = new != self.field_lines[c + x];
                    self.field_lines[c + x] = new;
                }
                // Fill the other field's line above this one, and the one below
                // for the last line of the field.
                if cur >= 1 {
                    self.fill_other_line(cur - 1, cur, (y > 0).then(|| cur - 2), w);
                }
                if y + 1 >= self.vres() && cur + 1 < MAX_H {
                    self.fill_other_line(cur + 1, cur, None, w);
                }
            }
            Deinterlace::Bob => self.framebuffer.copy_within(c..c + w, o),
            Deinterlace::Blend => {
                self.field_lines[c..c + w].copy_from_slice(&self.framebuffer[c..c + w]);
                for x in 0..w {
                    let m = avg_rgb(self.field_lines[c + x], self.field_lines[o + x]);
                    self.framebuffer[c + x] = m;
                    self.framebuffer[o + x] = m;
                }
            }
        }
    }

    /// Line `row` of the previous field, between lines `near` and `far` of the
    /// current one: kept where nothing moves, interpolated where it does.
    fn fill_other_line(&mut self, row: usize, near: usize, far: Option<usize>, w: usize) {
        let (r, n) = (row * MAX_W, near * MAX_W);
        let f = far.map(|f| f * MAX_W);
        for x in 0..w {
            let moved = self.motion[r + x] || self.motion[n + x] || f.map(|f| self.motion[f + x]).unwrap_or(false);
            self.framebuffer[r + x] = if !moved {
                self.field_lines[r + x]
            } else if let Some(f) = f {
                avg_rgb(self.field_lines[n + x], self.field_lines[f + x])
            } else {
                self.field_lines[n + x]
            };
        }
    }

    fn render_line_inner(&mut self, y: u32, vdp1: &mut Vdp1) {
        let w = self.fb_width.min(MAX_W);
        let dd = self.double_density();
        let out_y = if dd { (y * 2 + self.field()) as usize } else { y as usize };
        if out_y >= MAX_H {
            return;
        }

        let back = self.back_color(y);
        if !self.display_on() {
            let c = if self.reg(0x00) & 0x100 != 0 { back } else { 0 };
            self.framebuffer[out_y * MAX_W..out_y * MAX_W + w].fill(c);
            return;
        }

        let logical_y = if dd { y * 2 + self.field() } else { y };
        self.update_line_scroll(y << dd as u32, dd);
        self.compute_windows(y, w);

        let bgon = self.reg(0x20);
        for l in self.layers.iter_mut() {
            l.active = false;
        }

        // Sprite layer
        vdp1.display_line(y, &mut self.sprite_line[..512]);
        self.draw_sprite(w, vdp1.fb_8bpp());

        // RBG0 takes priority over NBG0/NBG1 VRAM bandwidth; draw if enabled.
        if bgon & 0x10 != 0 {
            self.setup_rotation_line(y);
            self.draw_rbg0(w);
        }
        for n in 0..4 {
            if bgon & (1 << n) != 0 {
                if n < 2 {
                    // RBG1 overrides NBG0 when enabled (not supported: keep NBG0).
                    self.draw_nbg01(n, w, logical_y);
                } else {
                    self.draw_nbg23(n, w);
                }
            }
        }
        // A double-density field only shows every other line.
        let step = dd as u32;
        for n in 0..2 {
            let inc = self.zoom_y(n) << step;
            self.nbg_y_accum[n] = self.nbg_y_accum[n].wrapping_add(inc);
        }
        for n in 0..2 {
            self.nbg23_y[n] = self.nbg23_y[n].wrapping_add(1 << step);
        }

        self.compose(w, out_y, back);
    }

    fn back_color(&mut self, y: u32) -> u32 {
        let per_line = self.reg(0xAC) & 0x8000 != 0;
        let line = y << self.double_density() as u32;
        let addr = if per_line { self.back_addr.wrapping_add(line * 2) } else { self.back_addr };
        rgb555(self.vram_read16(addr))
    }

    fn zoom_y(&self, n: usize) -> u32 {
        let base = 0x7C + n as u32 * 0x10;
        let z = ((self.reg(base) as u32 & 7) << 8) | (self.reg(base + 2) as u32 >> 8);
        if z == 0 {
            0x100
        } else {
            z
        }
    }

    fn update_line_scroll(&mut self, ly: u32, dd: bool) {
        let scrctl = self.reg(0x9A);
        for n in 0..2 {
            let base = 0x70 + n as u32 * 0x10;
            let xs = ((self.reg(base) as u32 & 0x7FF) << 8) | (self.reg(base + 2) as u32 >> 8);
            let ys = ((self.reg(base + 4) as u32 & 0x7FF) << 8) | (self.reg(base + 6) as u32 >> 8);
            let zx = ((self.reg(base + 8) as u32 & 7) << 8) | (self.reg(base + 10) as u32 >> 8);
            let sc = (scrctl >> (n * 8)) as u32;
            let lss = (sc >> 4) & 3;
            if ly & ((1 << lss) - 1) == 0 {
                if sc & 2 != 0 {
                    let v = self.vram_read32(self.cur_lsa[n]);
                    self.cur_lsa[n] = self.cur_lsa[n].wrapping_add(4);
                    self.cur_scroll_x[n] = (((v >> 16) & 0x7FF) << 8 | ((v >> 8) & 0xFF)).wrapping_add(xs);
                }
                if sc & 4 != 0 {
                    let v = self.vram_read32(self.cur_lsa[n]);
                    self.cur_lsa[n] = self.cur_lsa[n].wrapping_add(4);
                    self.nbg_y_accum[n] = 0;
                    self.cur_scroll_y[n] = (((v >> 16) & 0x7FF) << 8 | ((v >> 8) & 0xFF)).wrapping_add(ys);
                }
                if sc & 8 != 0 {
                    let v = self.vram_read32(self.cur_lsa[n]);
                    self.cur_lsa[n] = self.cur_lsa[n].wrapping_add(4);
                    self.cur_zoom_x[n] = ((v >> 16) & 7) << 8 | ((v >> 8) & 0xFF);
                }
                if dd && lss == 0 {
                    self.cur_lsa[n] = self.cur_lsa[n].wrapping_add(line_scroll_entry_bytes(sc));
                }
            }
            if sc & 2 == 0 {
                self.cur_scroll_x[n] = xs;
            }
            if sc & 4 == 0 {
                self.cur_scroll_y[n] = ys;
            }
            if sc & 8 == 0 {
                self.cur_zoom_x[n] = zx;
            }
            if self.cur_zoom_x[n] == 0 {
                self.cur_zoom_x[n] = 0x100;
            }
        }
    }

    #[inline(always)]
    fn vram_read32(&self, a: u32) -> u32 {
        let i = (a & 0x7FFFC) as usize;
        u32::from_be_bytes(self.vram[i..i + 4].try_into().unwrap())
    }

    // ------------------------------------------------------------------
    // Windows
    // ------------------------------------------------------------------

    fn compute_windows(&mut self, y: u32, w: usize) {
        let hires = self.hres() >= 640;
        let dd = self.double_density();
        for n in 0..2 {
            let base = 0xC0 + n as u32 * 8;
            let mut sx = self.reg(base) as u32 & 0x3FF;
            let sy = self.reg(base + 2) as u32 & 0x1FF;
            let mut ex = self.reg(base + 4) as u32 & 0x3FF;
            let ey = self.reg(base + 6) as u32 & 0x1FF;
            let lw = 0xD8 + n as u32 * 4;
            let lwu = self.reg(lw);
            if lwu & 0x8000 != 0 {
                let addr = ((((lwu as u32) & 7) << 16) | (self.reg(lw + 2) as u32 & 0xFFFE)) << 1;
                let ly = if dd { y * 2 + self.field() } else { y };
                let e = self.vram_read32(addr.wrapping_add(ly * 4));
                sx = (e >> 16) & 0x3FF;
                ex = e & 0x3FF;
            }
            if !hires {
                sx >>= 1;
                ex >>= 1;
            }
            let yy = if dd { y * 2 + self.field() } else { y };
            let (sy, ey) = if dd { (sy, ey) } else { (sy & 0x1FF, ey & 0x1FF) };
            let yin = yy >= sy && yy <= ey;
            let row = &mut self.win[n];
            for (x, r) in row.iter_mut().enumerate().take(w) {
                let x = x as u32;
                *r = yin && x >= sx && x <= ex;
            }
        }
    }

    /// Returns true if the pixel at `x` must be hidden for the given window control byte.
    #[inline(always)]
    fn window_hidden(&self, ctl: u8, x: usize, swin: bool) -> bool {
        if ctl & 0x2A == 0 {
            return false;
        }
        let and = ctl & 0x80 != 0;
        let mut res = and;
        let mut any = false;
        if ctl & 0x02 != 0 {
            let inside = self.win[0][x];
            let v = if ctl & 0x01 != 0 { !inside } else { inside };
            res = if and { res && v } else { res || v };
            any = true;
        }
        if ctl & 0x08 != 0 {
            let inside = self.win[1][x];
            let v = if ctl & 0x04 != 0 { !inside } else { inside };
            res = if and { res && v } else { res || v };
            any = true;
        }
        if ctl & 0x20 != 0 {
            let v = if ctl & 0x10 != 0 { !swin } else { swin };
            res = if and { res && v } else { res || v };
            any = true;
        }
        any && res
    }

    fn layer_window_ctl(&self, layer: usize) -> u8 {
        match layer {
            L_SPR => (self.reg(0xD4) >> 8) as u8,
            L_RBG0 => self.reg(0xD4) as u8,
            2 => self.reg(0xD0) as u8,
            3 => (self.reg(0xD0) >> 8) as u8,
            4 => self.reg(0xD2) as u8,
            _ => (self.reg(0xD2) >> 8) as u8,
        }
    }

    // ------------------------------------------------------------------
    // Sprite layer
    // ------------------------------------------------------------------

    fn draw_sprite(&mut self, w: usize, fb8: bool) {
        let spctl = self.reg(0xE0);
        let stype = (spctl & 0xF) as u32;
        let swin_en = spctl & 0x10 != 0;
        let rgb_mode = spctl & 0x20 != 0;
        let cccs = (spctl >> 12) & 3;
        let ccn = ((spctl >> 8) & 7) as u8;
        let cao = ((self.reg(0xE6) >> 4) & 7) as usize * 256;
        let prio_regs = [self.reg(0xF0), self.reg(0xF2), self.reg(0xF4), self.reg(0xF6)];
        let ratio_regs = [self.reg(0x100), self.reg(0x102), self.reg(0x104), self.reg(0x106)];
        let spr_prio = |i: u32| -> u8 { ((prio_regs[(i >> 1) as usize] >> ((i & 1) * 8)) & 7) as u8 };
        let spr_ratio = |i: u32| -> u8 { ((ratio_regs[(i >> 1) as usize] >> ((i & 1) * 8)) & 0x1F) as u8 };
        let cc_layer = self.reg(0xEC) & 0x40 != 0;
        // SDCTL.TPSDSL: an MSB-only dot is a shadow instead of transparent.
        let msb_shadow = self.reg(0xE2) & 0x100 != 0;

        let hires = (w >= 640) as usize;
        let mut layer = std::mem::replace(&mut self.layers[L_SPR], LayerLine::new());
        layer.active = true;
        for x in 0..w {
            let mut src = self.sprite_line[(x >> hires) & 511] as u32;
            if fb8 {
                src = if hires != 0 { 0xFF00 | ((src >> (((x & 1) ^ 1) * 8)) & 0xFF) } else { 0xFF00 | (src >> 8) };
            }
            let mut flags = 0u8;
            let (color, pr, cc, tp, msb);
            if rgb_mode && src & 0x8000 != 0 {
                color = rgb555(src as u16);
                pr = 0;
                cc = 0;
                msb = true;
                tp = if stype & 8 != 0 {
                    src & 0xFF == 0
                } else {
                    swin_en && (2..=7).contains(&stype) && src & 0x7FFF == 0
                };
            } else {
                let mut s = src;
                if stype & 8 != 0 {
                    s &= 0xFF;
                }
                let mut t = s == 0;
                let (p, c, dc, nshad, sd) = match stype {
                    0x0 => ((s >> 14) & 3, (s >> 11) & 7, s & 0x7FF, (s & 0x7FF) == 0x7FE, false),
                    0x1 => ((s >> 13) & 7, (s >> 11) & 3, s & 0x7FF, (s & 0x7FF) == 0x7FE, false),
                    0x2 => ((s >> 14) & 1, (s >> 11) & 7, s & 0x7FF, (s & 0x7FF) == 0x7FE, s & 0x8000 != 0),
                    0x3 => ((s >> 13) & 3, (s >> 11) & 3, s & 0x7FF, (s & 0x7FF) == 0x7FE, s & 0x8000 != 0),
                    0x4 => ((s >> 13) & 3, (s >> 10) & 7, s & 0x3FF, (s & 0x3FF) == 0x3FE, s & 0x8000 != 0),
                    0x5 => ((s >> 12) & 7, (s >> 11) & 1, s & 0x7FF, (s & 0x7FF) == 0x7FE, s & 0x8000 != 0),
                    0x6 => ((s >> 12) & 7, (s >> 10) & 3, s & 0x3FF, (s & 0x3FF) == 0x3FE, s & 0x8000 != 0),
                    0x7 => ((s >> 12) & 7, (s >> 9) & 7, s & 0x1FF, (s & 0x1FF) == 0x1FE, s & 0x8000 != 0),
                    0x8 => ((s >> 7) & 1, 0, s & 0x7F, (s & 0x7F) == 0x7E, false),
                    0x9 => ((s >> 7) & 1, (s >> 6) & 1, s & 0x3F, (s & 0x3F) == 0x3E, false),
                    0xA => ((s >> 6) & 3, 0, s & 0x3F, (s & 0x3F) == 0x3E, false),
                    0xB => (0, (s >> 6) & 3, s & 0x3F, (s & 0x3F) == 0x3E, false),
                    0xC => ((s >> 7) & 1, 0, s & 0xFF, (s & 0xFF) == 0xFE, false),
                    0xD => ((s >> 7) & 1, (s >> 6) & 1, s & 0xFF, (s & 0xFF) == 0xFE, false),
                    0xE => ((s >> 6) & 3, 0, s & 0xFF, (s & 0xFF) == 0xFE, false),
                    _ => (0, (s >> 6) & 3, s & 0xFF, (s & 0xFF) == 0xFE, false),
                };
                let cval = self.color_cache[(cao + dc as usize) & 0x7FF];
                if swin_en && sd {
                    flags |= F_SWIN;
                }
                if nshad && !t {
                    flags |= F_SHADOW;
                } else if swin_en {
                    if (2..=7).contains(&stype) {
                        t = s & 0x7FFF == 0;
                    }
                } else if sd {
                    if s & 0x7FFF != 0 {
                        flags |= F_SELF_SHADOW;
                    } else if msb_shadow {
                        flags |= F_SHADOW;
                    } else {
                        t = true;
                    }
                }
                color = cval & 0xFF_FFFF;
                msb = cval & 0x8000_0000 != 0;
                pr = p;
                cc = c;
                tp = t;
            }
            let prio = spr_prio(pr);
            let cc_en = cc_layer
                && match cccs {
                    0 => prio <= ccn,
                    1 => prio == ccn,
                    2 => prio >= ccn,
                    _ => msb,
                };
            if cc_en {
                flags |= F_CC;
            }
            let shadow_only = flags & F_SHADOW != 0;
            layer.color[x] = color;
            layer.prio[x] = if tp && !shadow_only { 0 } else { prio };
            layer.flags[x] = flags;
            layer.ratio[x] = spr_ratio(cc);
        }
        // Sprite window bits are kept even when the pixel itself is hidden by a window.
        let ctl = self.layer_window_ctl(L_SPR);
        for x in 0..w {
            if layer.prio[x] != 0 && self.window_hidden(ctl, x, layer.flags[x] & F_SWIN != 0) {
                layer.prio[x] = 0;
                layer.flags[x] &= F_SWIN;
            }
        }
        self.layers[L_SPR] = layer;
    }

    // ------------------------------------------------------------------
    // Pattern name / dot fetch
    // ------------------------------------------------------------------

    fn nbg_cfg(&self, n: usize) -> TileCfg {
        let chctla = self.reg(0x28);
        let chctlb = self.reg(0x2A);
        let (color_mode, char_2x2, bitmap, bmsz) = match n {
            0 => (((chctla >> 4) & 7) as u8, chctla & 1 != 0, chctla & 2 != 0, (chctla >> 2) & 3),
            1 => (((chctla >> 12) & 3) as u8, chctla & 0x100 != 0, chctla & 0x200 != 0, (chctla >> 10) & 3),
            2 => (((chctlb >> 1) & 1) as u8, chctlb & 1 != 0, false, 0),
            _ => (((chctlb >> 5) & 1) as u8, chctlb & 0x10 != 0, false, 0),
        };
        let pncn = self.reg(0x30 + n as u32 * 2);
        let plsz = (self.reg(0x3A) >> (n * 2)) & 3;
        let mpof = ((self.reg(0x3C) >> (n * 4)) & 7) as u32;
        let bmpn = (self.reg(0x2C) >> ((n & 1) * 8)) as u32;
        let caos = ((self.reg(0xE4) >> (n * 4)) & 7) as u32;
        TileCfg {
            color_mode,
            char_2x2,
            pn_1word: pncn & 0x8000 != 0,
            cnsm: pncn & 0x4000 != 0,
            supp: pncn & 0x3FF,
            plane_w_pages: if plsz & 1 != 0 { 2 } else { 1 },
            plane_h_pages: if plsz & 2 != 0 { 2 } else { 1 },
            bitmap,
            bm_w: if bmsz & 2 != 0 { 1024 } else { 512 },
            bm_h: if bmsz & 1 != 0 { 512 } else { 256 },
            bm_base: mpof * 0x20000,
            bm_pal: (bmpn & 7) << 8,
            bm_spr: bmpn & 0x20 != 0,
            bm_scc: bmpn & 0x10 != 0,
            cram_offs: caos << 8,
            transparent_on: self.reg(0x20) & (0x100 << n) != 0,
        }
    }

    fn rbg_cfg(&self, param: usize) -> TileCfg {
        let chctlb = self.reg(0x2A);
        let pncr = self.reg(0x38);
        let plsz = (self.reg(0x3A) >> (8 + param * 4)) & 3;
        let mpof = ((self.reg(0x3E) >> (param * 4)) & 7) as u32;
        let bmpn = self.reg(0x2E) as u32;
        let caos = (self.reg(0xE6) & 7) as u32;
        TileCfg {
            color_mode: ((chctlb >> 12) & 7) as u8,
            char_2x2: chctlb & 0x100 != 0,
            pn_1word: pncr & 0x8000 != 0,
            cnsm: pncr & 0x4000 != 0,
            supp: pncr & 0x3FF,
            plane_w_pages: if plsz & 1 != 0 { 2 } else { 1 },
            plane_h_pages: if plsz & 2 != 0 { 2 } else { 1 },
            bitmap: param == 0 && chctlb & 0x200 != 0,
            bm_w: 512,
            bm_h: if chctlb & 0x400 != 0 { 512 } else { 256 },
            bm_base: mpof * 0x20000,
            bm_pal: (bmpn & 7) << 8,
            bm_spr: bmpn & 0x20 != 0,
            bm_scc: bmpn & 0x10 != 0,
            cram_offs: caos << 8,
            transparent_on: self.reg(0x20) & 0x1000 != 0,
        }
    }

    #[inline(always)]
    fn page_bytes(cfg: &TileCfg) -> u32 {
        let entries = if cfg.char_2x2 { 32 * 32 } else { 64 * 64 };
        entries * if cfg.pn_1word { 2 } else { 4 }
    }

    /// Fetch one dot of a cell-based screen at map coordinate (mx, my).
    /// `plane_addr` returns the base address of map plane `idx`.
    #[inline(always)]
    fn fetch_tile_dot(&self, cfg: &TileCfg, plane_base: u32, px: u32, py: u32) -> Dot {
        // px, py: coordinates within the plane.
        let page_w = 512;
        let page = (py / page_w) * cfg.plane_w_pages + (px / page_w);
        let cx = px & 511;
        let cy = py & 511;
        let csz = if cfg.char_2x2 { 16 } else { 8 };
        let chars_per_row = 512 / csz;
        let ci = (cy / csz) * chars_per_row + (cx / csz);
        let pn_addr = plane_base + page * Self::page_bytes(cfg) + ci * if cfg.pn_1word { 2 } else { 4 };

        let (charno, pal, hf, vf, spr, scc) = self.decode_pn(cfg, pn_addr);
        let mut dx = cx & (csz - 1);
        let mut dy = cy & (csz - 1);
        if hf {
            dx = csz - 1 - dx;
        }
        if vf {
            dy = csz - 1 - dy;
        }
        let cell_bytes: u32 = match cfg.color_mode {
            0 => 32,
            1 => 64,
            2 | 3 => 128,
            _ => 256,
        };
        let mut addr = charno * 0x20;
        if cfg.char_2x2 {
            let cell = (dy >> 3) * 2 + (dx >> 3);
            addr += cell * cell_bytes;
        }
        let mut d = self.fetch_dot(cfg.color_mode, addr, (dy & 7) * 8 + (dx & 7), pal, cfg.cram_offs);
        d.spr = spr;
        d.scc = scc;
        d
    }

    #[inline(always)]
    fn decode_pn(&self, cfg: &TileCfg, addr: u32) -> (u32, u32, bool, bool, bool, bool) {
        if !cfg.pn_1word {
            let pn = self.vram_read32(addr);
            let charno = pn & 0x7FFF;
            let pal = (pn >> 16) & 0x7F;
            let pal = match cfg.color_mode {
                0 => pal << 4,
                1 => (pal & 0x70) << 4,
                _ => 0,
            };
            return (charno, pal, pn & 0x4000_0000 != 0, pn & 0x8000_0000 != 0, pn & 0x2000_0000 != 0, pn & 0x1000_0000 != 0);
        }
        let pn = self.vram_read16(addr) as u32;
        let supp = cfg.supp as u32;
        let pal = if cfg.color_mode == 0 {
            (((supp >> 5) & 7) << 4 | (pn >> 12) & 0xF) << 4
        } else {
            ((pn >> 12) & 7) << 8
        };
        let (charno, hf, vf) = if !cfg.cnsm {
            let c10 = pn & 0x3FF;
            let charno = if cfg.char_2x2 { ((supp & 0x1C) << 10) | (c10 << 2) | (supp & 3) } else { ((supp & 0x1F) << 10) | c10 };
            (charno, pn & 0x400 != 0, pn & 0x800 != 0)
        } else {
            let c12 = pn & 0xFFF;
            let charno = if cfg.char_2x2 { ((supp & 0x10) << 10) | (c12 << 2) | (supp & 3) } else { ((supp & 0x1C) << 10) | c12 };
            (charno, false, false)
        };
        (charno & 0x7FFF, pal, hf, vf, supp & 0x200 != 0, supp & 0x100 != 0)
    }

    #[inline(always)]
    fn fetch_dot(&self, mode: u8, base: u32, idx: u32, pal: u32, cao: u32) -> Dot {
        match mode {
            0 => {
                let b = self.vram_read8(base + (idx >> 1));
                let v = if idx & 1 == 0 { b >> 4 } else { b & 0xF } as u32;
                let c = self.color_cache[((pal | v) + cao) as usize & 0x7FF];
                Dot { color: c & 0xFF_FFFF, msb: c >> 31 != 0, opaque: v != 0, spr: false, scc: false }
            }
            1 => {
                let v = self.vram_read8(base + idx) as u32;
                let c = self.color_cache[((pal | v) + cao) as usize & 0x7FF];
                Dot { color: c & 0xFF_FFFF, msb: c >> 31 != 0, opaque: v != 0, spr: false, scc: false }
            }
            2 => {
                let v = self.vram_read16(base + idx * 2) as u32 & 0x7FF;
                let c = self.color_cache[(v + cao) as usize & 0x7FF];
                Dot { color: c & 0xFF_FFFF, msb: c >> 31 != 0, opaque: v != 0, spr: false, scc: false }
            }
            3 => {
                let v = self.vram_read16(base + idx * 2);
                Dot { color: rgb555(v), msb: true, opaque: v & 0x8000 != 0, spr: false, scc: false }
            }
            _ => {
                let v = self.vram_read32(base + idx * 4);
                Dot { color: rgb888_bgr(v), msb: true, opaque: v & 0x8000_0000 != 0, spr: false, scc: false }
            }
        }
    }

    #[inline(always)]
    fn fetch_bitmap_dot(&self, cfg: &TileCfg, x: u32, y: u32) -> Dot {
        let x = x & (cfg.bm_w - 1);
        let y = y & (cfg.bm_h - 1);
        let mut d = self.fetch_dot(cfg.color_mode, cfg.bm_base, y * cfg.bm_w + x, cfg.bm_pal, cfg.cram_offs);
        d.spr = cfg.bm_spr;
        d.scc = cfg.bm_scc;
        d
    }

    fn layer_prio(&self, layer: usize) -> u8 {
        match layer {
            L_RBG0 => (self.reg(0xFC) & 7) as u8,
            2 => (self.reg(0xF8) & 7) as u8,
            3 => ((self.reg(0xF8) >> 8) & 7) as u8,
            4 => (self.reg(0xFA) & 7) as u8,
            _ => ((self.reg(0xFA) >> 8) & 7) as u8,
        }
    }

    fn layer_ratio(&self, layer: usize) -> u8 {
        match layer {
            L_RBG0 => (self.reg(0x10C) & 0x1F) as u8,
            2 => (self.reg(0x108) & 0x1F) as u8,
            3 => ((self.reg(0x108) >> 8) & 0x1F) as u8,
            4 => (self.reg(0x10A) & 0x1F) as u8,
            _ => ((self.reg(0x10A) >> 8) & 0x1F) as u8,
        }
    }

    /// Index used in the SFPRMD/SFCCMD/CCCTL bitfields.
    fn layer_bit(layer: usize) -> u32 {
        match layer {
            L_RBG0 => 4,
            n => (n - L_NBG0) as u32,
        }
    }

    fn write_bg_pixel(&self, out: &mut LayerLine, layer: usize, x: usize, d: Dot, cfg: &TileCfg) {
        let bit = Self::layer_bit(layer);
        let base_prio = self.layer_prio(layer);
        if (!d.opaque && !cfg.transparent_on) || base_prio == 0 {
            out.prio[x] = 0;
            return;
        }
        let prmd = (self.reg(0xEA) >> (bit * 2)) & 3;
        let prio = match prmd {
            1 => (base_prio & 6) | d.spr as u8,
            _ => base_prio,
        };
        let ccen = self.reg(0xEC) & (1 << bit) != 0;
        let ccmd = (self.reg(0xEE) >> (bit * 2)) & 3;
        let cc = ccen
            && match ccmd {
                0 => true,
                1 => d.scc,
                3 => d.msb,
                _ => true,
            };
        out.color[x] = d.color;
        out.prio[x] = prio;
        out.flags[x] = if cc { F_CC } else { 0 };
        out.ratio[x] = self.layer_ratio(layer);
    }

    // ------------------------------------------------------------------
    // NBG0-3
    // ------------------------------------------------------------------

    fn plane_bases(&self, n: usize, cfg: &TileCfg) -> [u32; 4] {
        let mpof = ((self.reg(0x3C) >> (n * 4)) & 7) as u32;
        let ab = self.reg(0x40 + n as u32 * 4);
        let cd = self.reg(0x42 + n as u32 * 4);
        let maps = [ab & 0x3F, (ab >> 8) & 0x3F, cd & 0x3F, (cd >> 8) & 0x3F];
        let pb = Self::page_bytes(cfg);
        let mask = match (cfg.plane_w_pages, cfg.plane_h_pages) {
            (1, 1) => !0u32,
            (2, 1) => !1u32,
            _ => !3u32,
        };
        let mut out = [0u32; 4];
        for i in 0..4 {
            let m = ((mpof << 6) | maps[i] as u32) & mask;
            out[i] = (m * pb) & 0x7FFFF;
        }
        out
    }

    fn draw_nbg01(&mut self, n: usize, w: usize, _ly: u32) {
        let layer_idx = L_NBG0 + n;
        let cfg = self.nbg_cfg(n);
        let mut out = std::mem::replace(&mut self.layers[layer_idx], LayerLine::new());
        out.active = true;
        let ctl = self.layer_window_ctl(layer_idx);
        let y = self.cur_scroll_y[n].wrapping_add(self.nbg_y_accum[n]) >> 8;
        let mut xacc = self.cur_scroll_x[n];
        let xinc = self.cur_zoom_x[n];
        let spr_flags = &self.layers[L_SPR].flags;
        let mut hidden = [false; MAX_W];
        for (x, h) in hidden.iter_mut().enumerate().take(w) {
            *h = self.window_hidden(ctl, x, spr_flags[x] & F_SWIN != 0);
        }
        if cfg.bitmap {
            for x in 0..w {
                let sxp = xacc >> 8;
                xacc = xacc.wrapping_add(xinc);
                if hidden[x] {
                    out.prio[x] = 0;
                    continue;
                }
                let d = self.fetch_bitmap_dot(&cfg, sxp, y);
                self.write_bg_pixel(&mut out, layer_idx, x, d, &cfg);
            }
        } else {
            let bases = self.plane_bases(n, &cfg);
            let pw = 512 * cfg.plane_w_pages;
            let ph = 512 * cfg.plane_h_pages;
            for x in 0..w {
                let sxp = xacc >> 8;
                xacc = xacc.wrapping_add(xinc);
                if hidden[x] {
                    out.prio[x] = 0;
                    continue;
                }
                let mx = sxp & (pw * 2 - 1);
                let my = y & (ph * 2 - 1);
                let plane = ((my >= ph) as usize) * 2 + (mx >= pw) as usize;
                let d = self.fetch_tile_dot(&cfg, bases[plane], mx & (pw - 1), my & (ph - 1));
                self.write_bg_pixel(&mut out, layer_idx, x, d, &cfg);
            }
        }
        self.layers[layer_idx] = out;
    }

    fn draw_nbg23(&mut self, n: usize, w: usize) {
        let layer_idx = L_NBG0 + n;
        let cfg = self.nbg_cfg(n);
        let mut out = std::mem::replace(&mut self.layers[layer_idx], LayerLine::new());
        out.active = true;
        let ctl = self.layer_window_ctl(layer_idx);
        let xs = self.reg(0x90 + (n as u32 - 2) * 4) as u32 & 0x7FF;
        let y = self.nbg23_y[n - 2];
        let bases = self.plane_bases(n, &cfg);
        let pw = 512 * cfg.plane_w_pages;
        let ph = 512 * cfg.plane_h_pages;
        for x in 0..w {
            if self.window_hidden(ctl, x, self.layers[L_SPR].flags[x] & F_SWIN != 0) {
                out.prio[x] = 0;
                continue;
            }
            let mx = (xs + x as u32) & (pw * 2 - 1);
            let my = y & (ph * 2 - 1);
            let plane = ((my >= ph) as usize) * 2 + (mx >= pw) as usize;
            let d = self.fetch_tile_dot(&cfg, bases[plane], mx & (pw - 1), my & (ph - 1));
            self.write_bg_pixel(&mut out, layer_idx, x, d, &cfg);
        }
        self.layers[layer_idx] = out;
    }

    // ------------------------------------------------------------------
    // RBG0 (rotation)
    // ------------------------------------------------------------------

    fn setup_rotation_line(&mut self, y: u32) {
        let rpta = (((self.reg(0xBC) as u32 & 7) << 16) | (self.reg(0xBE) as u32 & 0xFFFE)) & 0x7FFBE;
        let rprctl = self.reg(0xB2);
        let ktaof = self.reg(0xB6);
        let mut a = rpta << 1;
        for i in 0..2 {
            let r32 = |o: u32| -> u32 { self.vram_read32(a + o) };
            let r16 = |o: u32| -> u32 { self.vram_read16(a + o) as u32 };
            let xst = sx(r32(0x00) >> 6, 23);
            let yst = sx(r32(0x04) >> 6, 23);
            let zst = sx(r32(0x08) >> 6, 23);
            let dxst = sx(r32(0x0C) >> 6, 13);
            let dyst = sx(r32(0x10) >> 6, 13);
            let ddx = sx(r32(0x14) >> 6, 13);
            let ddy = sx(r32(0x18) >> 6, 13);
            let mut m = [0i32; 6];
            for (k, mm) in m.iter_mut().enumerate() {
                *mm = sx(r32(0x1C + k as u32 * 4) >> 6, 14);
            }
            let px = sx(r16(0x34), 14);
            let py = sx(r16(0x36), 14);
            let pz = sx(r16(0x38), 14);
            let cx = sx(r16(0x3C), 14);
            let cy = sx(r16(0x3E), 14);
            let cz = sx(r16(0x40), 14);
            let mx = sx(r32(0x44) >> 6, 24);
            let my = sx(r32(0x48) >> 6, 24);
            let kx = sx(r32(0x4C), 24);
            let ky = sx(r32(0x50), 24);
            let kast = r32(0x54) >> 6;
            let dkast = sx(r32(0x58) >> 6, 20) as u32;
            let dkax = sx(r32(0x5C) >> 6, 20) as u32;
            a += 0x80;

            let ctl = (rprctl >> (i * 8)) as u32;
            let rp = &mut self.rot[i];
            if y == 0 || ctl & 1 != 0 {
                rp.xst_accum = xst;
            } else {
                rp.xst_accum = rp.xst_accum.wrapping_add(dxst);
            }
            if y == 0 || ctl & 2 != 0 {
                rp.yst_accum = yst;
            } else {
                rp.yst_accum = rp.yst_accum.wrapping_add(dyst);
            }
            if y == 0 || ctl & 4 != 0 {
                let off = ((ktaof >> (i * 8)) & 7) as u32;
                rp.ka_accum = (off << 26).wrapping_add(kast);
            } else {
                rp.ka_accum = rp.ka_accum.wrapping_add(dkast);
            }
            let xa = rp.xst_accum as i64 - (px as i64) * 1024;
            let ya = rp.yst_accum as i64 - (py as i64) * 1024;
            let za = zst as i64 - (pz as i64) * 1024;
            rp.xsp = ((m[0] as i64 * xa + m[1] as i64 * ya + m[2] as i64 * za) >> 10) as i32;
            rp.ysp = ((m[3] as i64 * xa + m[4] as i64 * ya + m[5] as i64 * za) >> 10) as i32;
            rp.xp = m[0].wrapping_mul(px - cx).wrapping_add(m[1].wrapping_mul(py - cy)).wrapping_add(m[2].wrapping_mul(pz - cz)).wrapping_add(cx * 1024).wrapping_add(mx);
            rp.yp = m[3].wrapping_mul(px - cx).wrapping_add(m[4].wrapping_mul(py - cy)).wrapping_add(m[5].wrapping_mul(pz - cz)).wrapping_add(cy * 1024).wrapping_add(my);
            rp.dx = (m[0].wrapping_mul(ddx).wrapping_add(m[1].wrapping_mul(ddy))) >> 10;
            rp.dy = (m[3].wrapping_mul(ddx).wrapping_add(m[4].wrapping_mul(ddy))) >> 10;
            rp.kx = kx;
            rp.ky = ky;
            rp.dkax = dkax;
        }
    }

    fn read_coeff(&self, param: usize, offset: u32) -> u32 {
        let ktctl = (self.reg(0xB4) >> (param * 8)) as u32;
        let one_word = ktctl & 2 != 0;
        let crkte = self.reg(0x0E) & 0x8000 != 0;
        let mut off = offset >> 10;
        if !one_word {
            off <<= 1;
        }
        if crkte {
            let off = (off & 0x3FF) as usize;
            let w = |i: usize| -> u32 { u16::from_be_bytes([self.cram[0x800 + i * 2], self.cram[0x800 + i * 2 + 1]]) as u32 };
            if one_word {
                let t = w(off & 0x3FF);
                ((sx(t << 6, 21) as u32) & 0xFF_FFFF) | ((t & 0x8000) << 16)
            } else {
                (w(off & 0x3FF) << 16) | w((off + 1) & 0x3FF)
            }
        } else {
            let addr = (off & 0x3FFFF) << 1;
            if one_word {
                let t = self.vram_read16(addr) as u32;
                ((sx(t << 6, 21) as u32) & 0xFF_FFFF) | ((t & 0x8000) << 16)
            } else {
                ((self.vram_read16(addr) as u32) << 16) | self.vram_read16(addr + 2) as u32
            }
        }
    }

    fn draw_rbg0(&mut self, w: usize) {
        let rpmd = self.reg(0xB0) & 3;
        let ktctl = self.reg(0xB4);
        let mut out = std::mem::replace(&mut self.layers[L_RBG0], LayerLine::new());
        out.active = true;
        let ctl = self.layer_window_ctl(L_RBG0);
        let cfgs = [self.rbg_cfg(0), self.rbg_cfg(1)];
        let rp_win_ctl = self.reg(0xD6) as u8;

        // Parameter selection and coefficients
        for x in 0..w {
            let sel = match rpmd {
                0 => 0,
                1 => 1,
                2 => 0,
                _ => self.window_hidden(rp_win_ctl, x, false) as u8,
            };
            self.rot_sel[x] = sel;
        }
        for x in 0..w {
            let i = self.rot_sel[x] as usize;
            let use_coeff = (ktctl >> (i * 8)) & 1 != 0;
            if rpmd == 2 {
                let c0 = if ktctl & 1 != 0 { self.read_coeff(0, self.rot[0].ka_accum.wrapping_add((x as u32).wrapping_mul(self.rot[0].dkax))) } else { 0 };
                if (c0 as i32) < 0 {
                    self.rot_sel[x] = 1;
                    let c1 = if ktctl & 0x100 != 0 { self.read_coeff(1, self.rot[1].ka_accum.wrapping_add((x as u32).wrapping_mul(self.rot[1].dkax))) } else { 0 };
                    self.rot_coeff[x] = c1;
                } else {
                    self.rot_sel[x] = 0;
                    self.rot_coeff[x] = c0;
                }
            } else if use_coeff {
                let r = &self.rot[i];
                self.rot_coeff[x] = self.read_coeff(i, r.ka_accum.wrapping_add((x as u32).wrapping_mul(r.dkax)));
            }
        }

        let bases: [[u32; 16]; 2] = [self.rot_plane_bases(0, &cfgs[0]), self.rot_plane_bases(1, &cfgs[1])];
        for x in 0..w {
            if self.window_hidden(ctl, x, self.layers[L_SPR].flags[x] & F_SWIN != 0) {
                out.prio[x] = 0;
                continue;
            }
            let i = self.rot_sel[x] as usize;
            let r = self.rot[i];
            let cfg = &cfgs[i];
            let mut xp = r.xp as u32;
            let mut kx = r.kx;
            let mut ky = r.ky;
            let mut transparent = false;
            if (ktctl >> (i * 8)) & 1 != 0 {
                let coeff = self.rot_coeff[x];
                transparent = (coeff as i32) < 0;
                let s = sx(coeff, 24);
                match (ktctl >> (i * 8 + 2)) & 3 {
                    0 => {
                        kx = s;
                        ky = s;
                    }
                    1 => kx = s,
                    2 => ky = s,
                    _ => xp = (s << 2) as u32,
                }
            }
            if transparent {
                out.prio[x] = 0;
                continue;
            }
            let ix = (xp.wrapping_add(((kx as i64 * (r.xsp.wrapping_add(r.dx.wrapping_mul(x as i32))) as i64) >> 16) as u32) as i32) >> 10;
            let iy = ((r.yp as u32).wrapping_add(((ky as i64 * (r.ysp.wrapping_add(r.dy.wrapping_mul(x as i32))) as i64) >> 16) as u32) as i32) >> 10;
            let d = self.fetch_rot_dot(i, cfg, &bases[i], ix, iy);
            match d {
                Some(d) => self.write_bg_pixel(&mut out, L_RBG0, x, d, cfg),
                None => out.prio[x] = 0,
            }
        }
        self.layers[L_RBG0] = out;
    }

    fn rot_plane_bases(&self, param: usize, cfg: &TileCfg) -> [u32; 16] {
        let mpof = ((self.reg(0x3E) >> (param * 4)) & 7) as u32;
        let base_reg = 0x50 + param as u32 * 0x10;
        let pb = Self::page_bytes(cfg);
        let mask = match (cfg.plane_w_pages, cfg.plane_h_pages) {
            (1, 1) => !0u32,
            (2, 1) => !1u32,
            _ => !3u32,
        };
        let mut out = [0u32; 16];
        for (i, o) in out.iter_mut().enumerate() {
            let r = self.reg(base_reg + (i as u32 / 2) * 2);
            let m = if i & 1 == 0 { r & 0x3F } else { (r >> 8) & 0x3F } as u32;
            *o = ((((mpof << 6) | m) & mask) * pb) & 0x7FFFF;
        }
        out
    }

    fn fetch_rot_dot(&self, param: usize, cfg: &TileCfg, bases: &[u32; 16], ix: i32, iy: i32) -> Option<Dot> {
        let over = (self.reg(0x3A) >> (10 + param * 4)) & 3;
        if cfg.bitmap {
            let (w, h) = (cfg.bm_w as i32, cfg.bm_h as i32);
            if over >= 2 && (ix < 0 || iy < 0 || ix >= w || iy >= h) {
                return None;
            }
            return Some(self.fetch_bitmap_dot(cfg, ix as u32, iy as u32));
        }
        let pw = 512 * cfg.plane_w_pages as i32;
        let ph = 512 * cfg.plane_h_pages as i32;
        let map_w = pw * 4;
        let map_h = ph * 4;
        match over {
            2 => {
                if ix < 0 || iy < 0 || ix >= map_w || iy >= map_h {
                    return None;
                }
            }
            3 => {
                if !(0..512).contains(&ix) || !(0..512).contains(&iy) {
                    return None;
                }
            }
            1 => {
                if ix < 0 || iy < 0 || ix >= map_w || iy >= map_h {
                    // Fill with the over-pattern character.
                    let pn = self.reg(0xB8 + param as u32 * 2) as u32;
                    let csz = if cfg.char_2x2 { 16 } else { 8 };
                    let dx = (ix as u32) & (csz - 1);
                    let dy = (iy as u32) & (csz - 1);
                    let cell_bytes = match cfg.color_mode {
                        0 => 32,
                        1 => 64,
                        2 | 3 => 128,
                        _ => 256,
                    };
                    let mut addr = (pn & 0x7FFF) * 0x20;
                    if cfg.char_2x2 {
                        addr += ((dy >> 3) * 2 + (dx >> 3)) * cell_bytes;
                    }
                    return Some(self.fetch_dot(cfg.color_mode, addr, (dy & 7) * 8 + (dx & 7), 0, cfg.cram_offs));
                }
            }
            _ => {}
        }
        let mx = (ix as u32) & (map_w as u32 - 1);
        let my = (iy as u32) & (map_h as u32 - 1);
        let plane = (my / ph as u32) * 4 + mx / pw as u32;
        Some(self.fetch_tile_dot(cfg, bases[plane as usize], mx % pw as u32, my % ph as u32))
    }

    // ------------------------------------------------------------------
    // Composition
    // ------------------------------------------------------------------

    fn compose(&mut self, w: usize, out_y: usize, back: u32) {
        let ccctl = self.reg(0xEC);
        let add_mode = ccctl & 0x100 != 0;
        let ratio_second = ccctl & 0x200 != 0;
        let clofen = self.reg(0x110);
        let clofsl = self.reg(0x112);
        let sdctl = self.reg(0xE2);
        let back_ratio = ((self.reg(0x10E) >> 8) & 0x1F) as u8;
        let offs = |sel: bool| -> (i32, i32, i32) {
            let b = if sel { 0x11A } else { 0x114 };
            (sx(self.reg(b) as u32, 9), sx(self.reg(b + 2) as u32, 9), sx(self.reg(b + 4) as u32, 9))
        };
        let off_a = offs(false);
        let off_b = offs(true);
        let layer_offbit = |l: usize| -> u32 {
            match l {
                L_SPR => 6,
                L_RBG0 => 4,
                6 => 5,
                n => (n - L_NBG0) as u32,
            }
        };
        let active: [bool; NUM_LAYERS] = std::array::from_fn(|i| self.layers[i].active);

        let row = &mut self.framebuffer[out_y * MAX_W..out_y * MAX_W + w];
        for (x, px) in row.iter_mut().enumerate() {
            // (prio, layer) ; layer 6 = back screen
            let mut top: (u8, usize) = (0, 6);
            let mut second: (u8, usize) = (0, 6);
            for (l, &act) in active.iter().enumerate() {
                if !act {
                    continue;
                }
                let p = self.layers[l].prio[x];
                if p == 0 {
                    continue;
                }
                if l == L_SPR && self.layers[l].flags[x] & F_SHADOW != 0 {
                    continue;
                }
                if p > top.0 {
                    second = top;
                    top = (p, l);
                } else if p > second.0 {
                    second = (p, l);
                }
            }
            let get = |l: usize| -> (u32, u8, u8) {
                if l == 6 {
                    (back, 0, back_ratio)
                } else {
                    let ll = &self.layers[l];
                    (ll.color[x], ll.flags[x], ll.ratio[x])
                }
            };
            let (mut c, tflags, tratio) = get(top.1);
            if top.1 != 6 && tflags & F_CC != 0 {
                let (c2, _, r2) = get(second.1);
                c = if add_mode {
                    add_rgb(c, c2)
                } else {
                    let r = if ratio_second { r2 } else { tratio };
                    blend(c, c2, r)
                };
            }
            let mut shade = top.1 == L_SPR && tflags & F_SELF_SHADOW != 0;
            // Shadow sprites darken the topmost layer below them, if enabled in SDCTL.
            if active[L_SPR] && top.1 != L_SPR {
                let sl = &self.layers[L_SPR];
                if sl.flags[x] & F_SHADOW != 0 && sl.prio[x] >= top.0 {
                    let bit = if top.1 == 6 { 5 } else { Self::layer_bit(top.1) };
                    shade |= sdctl & (1 << bit) != 0;
                }
            }
            let ob = layer_offbit(top.1);
            if clofen & (1 << ob) != 0 {
                let o = if clofsl & (1 << ob) != 0 { off_b } else { off_a };
                c = offset_rgb(c, o);
            }
            // The shadow is applied after the color offset.
            if shade {
                c = half(c);
            }
            *px = c;
        }
    }
}

#[inline(always)]
fn blend(top: u32, second: u32, ratio: u8) -> u32 {
    let r = ratio as u32;
    let t = 32 - r;
    let ch = |s: u32| -> u32 { ((((top >> s) & 0xFF) * t + ((second >> s) & 0xFF) * r) >> 5) << s };
    ch(16) | ch(8) | ch(0)
}

#[inline(always)]
fn add_rgb(a: u32, b: u32) -> u32 {
    let ch = |s: u32| -> u32 { ((((a >> s) & 0xFF) + ((b >> s) & 0xFF)).min(255)) << s };
    ch(16) | ch(8) | ch(0)
}

#[inline(always)]
fn avg_rgb(a: u32, b: u32) -> u32 {
    (a & b) + (((a ^ b) & 0xFEFEFE) >> 1)
}

#[inline(always)]
fn half(c: u32) -> u32 {
    (c >> 1) & 0x7F7F7F
}

/// Size of one line-scroll table entry: 4 bytes per enabled X, Y and X-zoom field.
fn line_scroll_entry_bytes(sc: u32) -> u32 {
    4 * ((sc >> 1 & 1) + (sc >> 2 & 1) + (sc >> 3 & 1))
}

#[inline(always)]
fn offset_rgb(c: u32, o: (i32, i32, i32)) -> u32 {
    let ch = |s: u32, d: i32| -> u32 { ((((c >> s) & 0xFF) as i32 + d).clamp(0, 255) as u32) << s };
    ch(16, o.0) | ch(8, o.1) | ch(0, o.2)
}
