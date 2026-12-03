//! VDP1: sprite/polygon/line command processor and double framebuffer.
//!
//! The command list is executed in one go when drawing starts; the "draw end"
//! interrupt is delayed by an estimated cost so games that poll for it keep
//! the expected ordering.

const FB_WORDS: usize = 0x20000;
const MAX_COMMANDS: u32 = 16384;

#[derive(Clone, Copy, Default)]
struct EraseParams {
    x_start: u32,
    x_bound: u32,
    y_start: u32,
    y_end: u32,
    fill: u16,
}

#[derive(Clone, Copy)]
struct Pt {
    x: i32,
    y: i32,
}

#[derive(Clone, Copy, Default)]
struct Gouraud {
    r: i32,
    g: i32,
    b: i32,
}

impl Gouraud {
    fn from_rgb555(v: u16) -> Self {
        Gouraud { r: (v & 0x1F) as i32, g: ((v >> 5) & 0x1F) as i32, b: ((v >> 10) & 0x1F) as i32 }
    }
    fn lerp(a: Gouraud, b: Gouraud, num: i32, den: i32) -> Gouraud {
        if den == 0 {
            return a;
        }
        Gouraud { r: a.r + (b.r - a.r) * num / den, g: a.g + (b.g - a.g) * num / den, b: a.b + (b.b - a.b) * num / den }
    }
}

/// Per-command drawing state.
#[derive(Clone, Copy)]
struct DrawCmd {
    pmod: u16,
    colr: u16,
    tex_addr: u32,
    tex_w: u32,
    tex_h: u32,
    textured: bool,
    hflip: bool,
    vflip: bool,
    gouraud: bool,
    g: [Gouraud; 4],
}

pub struct Vdp1 {
    pub vram: Vec<u8>,
    fb: [Vec<u16>; 2],
    draw_which: usize,

    tvmr: u16,
    fbcr: u16,
    ptmr: u16,
    ewdr: u16,
    ewlr: u16,
    ewrr: u16,
    edsr: u16,
    lopr: u16,
    copr: u16,

    manual_pending: bool,
    vb_erase_pending: bool,
    vb_check_pending: bool,
    vb_erase_active: bool,
    erase: EraseParams,
    erase_y: u32,

    sys_clip: (i32, i32),
    user_clip: (i32, i32, i32, i32),
    local: (i32, i32),

    /// Remaining SH-2 cycles until the draw end interrupt fires.
    pub draw_end_countdown: i64,
    pub draw_end_irq: bool,
    cost: u64,
}

#[inline(always)]
fn sx13(v: u16) -> i32 {
    ((v as i32) << 19) >> 19
}

#[inline(always)]
fn half_rgb(v: u16) -> u16 {
    (v & 0x8000) | ((v >> 1) & 0x3DEF)
}

#[inline(always)]
fn avg_rgb(a: u16, b: u16) -> u16 {
    0x8000 | ((((a & 0x7BDE) as u32 + (b & 0x7BDE) as u32) >> 1) as u16)
}

#[inline(always)]
fn apply_gouraud(v: u16, g: Gouraud) -> u16 {
    let r = ((v & 0x1F) as i32 + g.r - 16).clamp(0, 31) as u16;
    let gg = (((v >> 5) & 0x1F) as i32 + g.g - 16).clamp(0, 31) as u16;
    let b = (((v >> 10) & 0x1F) as i32 + g.b - 16).clamp(0, 31) as u16;
    (v & 0x8000) | r | (gg << 5) | (b << 10)
}

impl Default for Vdp1 {
    fn default() -> Self {
        Self::new()
    }
}

impl Vdp1 {
    pub fn new() -> Self {
        Vdp1 {
            vram: vec![0; 0x80000],
            fb: [vec![0; FB_WORDS], vec![0; FB_WORDS]],
            draw_which: 0,
            tvmr: 0,
            fbcr: 0,
            ptmr: 0,
            ewdr: 0,
            ewlr: 0,
            ewrr: 0,
            edsr: 0,
            lopr: 0,
            copr: 0,
            manual_pending: false,
            vb_erase_pending: false,
            vb_check_pending: false,
            vb_erase_active: false,
            erase: EraseParams::default(),
            erase_y: u32::MAX,
            sys_clip: (0, 0),
            user_clip: (0, 0, 0, 0),
            local: (0, 0),
            draw_end_countdown: -1,
            draw_end_irq: false,
            cost: 0,
        }
    }

    pub fn reset(&mut self) {
        self.tvmr = 0;
        self.fbcr = 0;
        self.ptmr = 0;
        self.edsr = 0;
        self.manual_pending = false;
        self.vb_erase_pending = false;
        self.vb_check_pending = false;
        self.vb_erase_active = false;
        self.erase_y = u32::MAX;
        self.draw_end_countdown = -1;
        self.draw_end_irq = false;
    }

    pub fn fb_8bpp(&self) -> bool {
        self.tvmr & 1 != 0
    }

    /// Register summary for debugging tools.
    /// Displayed framebuffer (512x256 words), for debugging tools.
    pub fn display_fb(&self) -> &[u16] {
        &self.fb[1 - self.draw_which]
    }

    /// One line per command of the current list, for debugging tools.
    pub fn debug_cmds(&self) -> String {
        let mut s = String::new();
        let mut addr = 0u32;
        let mut ret: Option<u32> = None;
        for _ in 0..MAX_COMMANDS {
            let w: Vec<u16> = (0..15).map(|i| self.vram_read16(addr + i * 2)).collect();
            s += &format!("{addr:05X}:");
            for v in &w {
                s += &format!(" {v:04X}");
            }
            s.push('\n');
            let ctrl = w[0];
            if ctrl & 0x8000 != 0 {
                break;
            }
            let link = (w[1] as u32) << 3;
            addr = match (ctrl >> 12) & 3 {
                0 => addr + 0x20,
                1 => link,
                2 => {
                    ret.get_or_insert(addr + 0x20);
                    link
                }
                _ => ret.take().unwrap_or(addr + 0x20),
            } & 0x7FFFF;
        }
        s
    }

    pub fn debug_regs(&self) -> String {
        let nz = |f: &Vec<u16>| f.iter().filter(|&&w| w != 0).count();
        format!(
            "TVMR={:X} FBCR={:X} PTMR={:X} EDSR={:X} fb_nonzero(draw={}, display={})",
            self.tvmr,
            self.fbcr,
            self.ptmr,
            self.edsr,
            nz(&self.fb[self.draw_which]),
            nz(&self.fb[1 - self.draw_which])
        )
    }

    // ------------------------------------------------------------------
    // Bus
    // ------------------------------------------------------------------

    pub fn vram_read16(&self, a: u32) -> u16 {
        let i = (a & 0x7FFFE) as usize;
        u16::from_be_bytes([self.vram[i], self.vram[i + 1]])
    }
    pub fn vram_write16(&mut self, a: u32, v: u16) {
        let i = (a & 0x7FFFE) as usize;
        self.vram[i..i + 2].copy_from_slice(&v.to_be_bytes());
    }
    pub fn vram_write8(&mut self, a: u32, v: u8) {
        self.vram[(a & 0x7FFFF) as usize] = v;
    }
    pub fn fb_read16(&self, a: u32) -> u16 {
        self.fb[self.draw_which][((a >> 1) as usize) & (FB_WORDS - 1)]
    }
    pub fn fb_write16(&mut self, a: u32, v: u16) {
        self.fb[self.draw_which][((a >> 1) as usize) & (FB_WORDS - 1)] = v;
    }
    pub fn fb_write8(&mut self, a: u32, v: u8) {
        let w = &mut self.fb[self.draw_which][((a >> 1) as usize) & (FB_WORDS - 1)];
        if a & 1 == 0 {
            *w = (*w & 0x00FF) | ((v as u16) << 8);
        } else {
            *w = (*w & 0xFF00) | v as u16;
        }
    }

    pub fn reg_read16(&self, a: u32) -> u16 {
        match a & 0x1E {
            0x10 => self.edsr,
            0x12 => self.lopr,
            0x14 => self.copr,
            0x16 => (1 << 12) | ((self.ptmr & 2) << 7) | ((self.fbcr & 0x1E) << 3) | self.tvmr,
            _ => 0,
        }
    }

    /// Returns true if a draw was started (for immediate plot requests).
    pub fn reg_write16(&mut self, a: u32, v: u16) {
        match a & 0x1E {
            0x00 => self.tvmr = v & 0xF,
            0x02 => {
                self.fbcr = v & 0x1F;
                if v & 2 != 0 {
                    self.manual_pending = true;
                }
            }
            0x04 => {
                self.ptmr = v & 3;
                if v & 1 != 0 {
                    self.draw();
                }
            }
            0x06 => self.ewdr = v,
            0x08 => self.ewlr = v & 0x7FFF,
            0x0A => self.ewrr = v,
            0x0C => {
                // Forced termination: drawing is instantaneous, so only cancel a pending IRQ.
            }
            _ => {}
        }
    }

    // ------------------------------------------------------------------
    // Timing hooks
    // ------------------------------------------------------------------

    /// Called when entering VBlank. TVMR.VBE is sampled at the next HBlank, so
    /// that the VBlank-IN interrupt handler can still request the erase.
    pub fn vblank_in(&mut self) {
        self.vb_check_pending = true;
    }

    /// Called at every HBlank-IN.
    pub fn hblank_in(&mut self) {
        if self.vb_check_pending {
            self.vb_check_pending = false;
            if self.tvmr & 8 != 0 || self.vb_erase_pending {
                self.vb_erase_pending = false;
                self.vb_erase_active = true;
            }
        }
    }

    /// Called at the first HBlank after VBlank-OUT.
    pub fn frame_start(&mut self) {
        if self.vb_erase_active {
            self.vb_erase_active = false;
            let e = self.erase;
            let disp = 1 - self.draw_which;
            for y in e.y_start..=e.y_end.min(511) {
                self.erase_line(disp, y, &e);
            }
        }
        let fct = self.fbcr & 1 != 0;
        let fcm = self.fbcr & 2 != 0;
        if !fcm || (self.manual_pending && fct) {
            self.draw_which ^= 1;
            self.edsr >>= 1;
            self.lopr = self.copr;
            self.erase = EraseParams {
                y_start: (self.ewlr & 0x1FF) as u32,
                x_start: (((self.ewlr >> 9) & 0x3F) as u32) << 3,
                y_end: (self.ewrr & 0x1FF) as u32,
                x_bound: (((self.ewrr >> 9) & 0x7F) as u32) << 3,
                fill: self.ewdr,
            };
            if self.ptmr & 2 != 0 {
                self.draw();
            }
        }
        self.erase_y = u32::MAX;
        if !fcm || (self.manual_pending && !fct) {
            if self.tvmr & 2 != 0 {
                self.vb_erase_pending = true;
            } else {
                self.erase_y = self.erase.y_start;
            }
        }
        self.manual_pending = false;
    }

    fn erase_line(&mut self, which: usize, y: u32, e: &EraseParams) {
        let base = ((y & 0xFF) as usize) << 9;
        let row = &mut self.fb[which][base..base + 512];
        let mut x = e.x_start;
        loop {
            row[(x & 0x1FF) as usize] = e.fill;
            row[((x + 1) & 0x1FF) as usize] = e.fill;
            x += 2;
            if x >= e.x_bound {
                break;
            }
        }
    }

    /// Copy displayed framebuffer line `line` (512 words) and advance the
    /// display-time erase.
    pub fn display_line(&mut self, line: u32, out: &mut [u16]) {
        let disp = 1 - self.draw_which;
        let base = ((line & 0xFF) as usize) << 9;
        let n = out.len().min(512);
        out[..n].copy_from_slice(&self.fb[disp][base..base + n]);
        if self.erase_y <= self.erase.y_end {
            let e = self.erase;
            self.erase_line(disp, self.erase_y, &e);
            self.erase_y += 1;
        }
    }

    /// Advance the draw-end interrupt countdown.
    pub fn tick(&mut self, cycles: u32) {
        if self.draw_end_countdown >= 0 {
            self.draw_end_countdown -= cycles as i64;
            if self.draw_end_countdown < 0 {
                self.draw_end_irq = true;
                self.edsr |= 2;
            }
        }
    }

    // ------------------------------------------------------------------
    // Command processing
    // ------------------------------------------------------------------

    fn draw(&mut self) {
        self.edsr &= !2;
        self.cost = 0;
        let mut addr: u32 = 0;
        let mut ret_addr: Option<u32> = None;
        for _ in 0..MAX_COMMANDS {
            let ctrl = self.vram_read16(addr);
            self.copr = (addr >> 2) as u16;
            if ctrl & 0x8000 != 0 {
                break;
            }
            let jp = (ctrl >> 12) & 7;
            if jp & 4 == 0 {
                self.execute(addr, ctrl);
            }
            self.cost += 16;
            let link = (self.vram_read16(addr + 2) as u32) << 3;
            addr = match jp & 3 {
                0 => addr + 0x20,
                1 => link,
                2 => {
                    if ret_addr.is_none() {
                        ret_addr = Some(addr + 0x20);
                    }
                    link
                }
                _ => match ret_addr.take() {
                    Some(r) => r,
                    None => addr + 0x20,
                },
            } & 0x7FFFF;
        }
        // Approximate VDP1 throughput: about one pixel per two SH-2 cycles.
        self.draw_end_countdown = (self.cost * 2).min(400_000) as i64;
    }

    fn execute(&mut self, a: u32, ctrl: u16) {
        let r = |o: u32| self.vram_read16(a + o);
        let cmd = ctrl & 0xF;
        match cmd {
            0x0..=0x7 => {
                let pmod = r(4);
                let colr = r(6);
                let srca = r(8);
                let size = r(10);
                let pts = [
                    Pt { x: sx13(r(0x0C)), y: sx13(r(0x0E)) },
                    Pt { x: sx13(r(0x10)), y: sx13(r(0x12)) },
                    Pt { x: sx13(r(0x14)), y: sx13(r(0x16)) },
                    Pt { x: sx13(r(0x18)), y: sx13(r(0x1A)) },
                ];
                let grda = (r(0x1C) as u32) << 3;
                let gouraud = pmod & 7 >= 4 && pmod & 7 != 5;
                let mut g = [Gouraud::default(); 4];
                if gouraud {
                    for (i, gg) in g.iter_mut().enumerate() {
                        *gg = Gouraud::from_rgb555(self.vram_read16(grda + i as u32 * 2));
                    }
                }
                let mut dc = DrawCmd {
                    pmod,
                    colr,
                    tex_addr: (srca as u32) << 3,
                    tex_w: (((size >> 8) & 0x3F) as u32) * 8,
                    tex_h: (size & 0xFF) as u32,
                    textured: cmd <= 3,
                    hflip: ctrl & 0x10 != 0,
                    vflip: ctrl & 0x20 != 0,
                    gouraud,
                    g,
                };
                let (lx, ly) = self.local;
                match cmd {
                    0 => {
                        let x0 = pts[0].x + lx;
                        let y0 = pts[0].y + ly;
                        let x1 = x0 + dc.tex_w as i32 - 1;
                        let y1 = y0 + dc.tex_h as i32 - 1;
                        if dc.tex_w == 0 || dc.tex_h == 0 {
                            return;
                        }
                        self.draw_quad(&dc, [Pt { x: x0, y: y0 }, Pt { x: x1, y: y0 }, Pt { x: x1, y: y1 }, Pt { x: x0, y: y1 }]);
                    }
                    1 => {
                        if dc.tex_w == 0 || dc.tex_h == 0 {
                            return;
                        }
                        let zp = (ctrl >> 8) & 0xF;
                        let (mut x0, mut y0, mut x1, mut y1);
                        if zp == 0 {
                            x0 = pts[0].x;
                            y0 = pts[0].y;
                            x1 = pts[2].x;
                            y1 = pts[2].y;
                        } else {
                            let (zx, zy) = (pts[0].x, pts[0].y);
                            let (w, h) = (pts[1].x, pts[1].y);
                            match zp & 3 {
                                1 => {
                                    x0 = zx;
                                    x1 = zx + w;
                                }
                                2 => {
                                    x0 = zx - w / 2;
                                    x1 = zx + (w + 1) / 2;
                                }
                                _ => {
                                    x0 = zx - w;
                                    x1 = zx;
                                }
                            }
                            match (zp >> 2) & 3 {
                                1 => {
                                    y0 = zy;
                                    y1 = zy + h;
                                }
                                2 => {
                                    y0 = zy - h / 2;
                                    y1 = zy + (h + 1) / 2;
                                }
                                _ => {
                                    y0 = zy - h;
                                    y1 = zy;
                                }
                            }
                        }
                        x0 += lx;
                        x1 += lx;
                        y0 += ly;
                        y1 += ly;
                        self.draw_quad(&dc, [Pt { x: x0, y: y0 }, Pt { x: x1, y: y0 }, Pt { x: x1, y: y1 }, Pt { x: x0, y: y1 }]);
                    }
                    2 | 3 | 4 => {
                        if cmd != 4 && (dc.tex_w == 0 || dc.tex_h == 0) {
                            return;
                        }
                        if cmd == 4 {
                            dc.textured = false;
                        }
                        let p = pts.map(|p| Pt { x: p.x + lx, y: p.y + ly });
                        self.draw_quad(&dc, p);
                    }
                    5 | 7 => {
                        dc.textured = false;
                        let p = pts.map(|p| Pt { x: p.x + lx, y: p.y + ly });
                        for i in 0..4 {
                            let j = (i + 1) & 3;
                            self.draw_line(&dc, p[i], p[j], dc.g[i], dc.g[j], None);
                        }
                    }
                    _ => {
                        dc.textured = false;
                        let p0 = Pt { x: pts[0].x + lx, y: pts[0].y + ly };
                        let p1 = Pt { x: pts[1].x + lx, y: pts[1].y + ly };
                        self.draw_line(&dc, p0, p1, dc.g[0], dc.g[1], None);
                    }
                }
            }
            0x8 | 0xB => {
                self.user_clip = ((r(0x0C) & 0x3FF) as i32, (r(0x0E) & 0x1FF) as i32, (r(0x14) & 0x3FF) as i32, (r(0x16) & 0x1FF) as i32);
            }
            0x9 => {
                self.sys_clip = ((r(0x14) & 0x3FF) as i32, (r(0x16) & 0x1FF) as i32);
            }
            0xA => {
                self.local = (sx13(r(0x0C)), sx13(r(0x0E)));
            }
            _ => {}
        }
    }

    fn draw_quad(&mut self, dc: &DrawCmd, p: [Pt; 4]) {
        // Quick reject against the system clip window.
        let minx = p.iter().map(|q| q.x).min().unwrap();
        let maxx = p.iter().map(|q| q.x).max().unwrap();
        let miny = p.iter().map(|q| q.y).min().unwrap();
        let maxy = p.iter().map(|q| q.y).max().unwrap();
        if maxx < 0 || maxy < 0 || minx > self.sys_clip.0 || miny > self.sys_clip.1 {
            return;
        }
        let (a, b, c, d) = (p[0], p[1], p[2], p[3]);
        let major = |p0: Pt, p1: Pt| (p1.x - p0.x).abs().max((p1.y - p0.y).abs());
        let steps = major(a, d).max(major(b, c)).min(2048);
        let th = dc.tex_h.max(1) as i32;
        for i in 0..=steps {
            let lerp = |p0: Pt, p1: Pt| -> Pt {
                if steps == 0 {
                    p0
                } else {
                    Pt { x: p0.x + ((p1.x - p0.x) * i * 2 + steps) .div_euclid(2 * steps), y: p0.y + ((p1.y - p0.y) * i * 2 + steps).div_euclid(2 * steps) }
                }
            };
            let l = lerp(a, d);
            let r = lerp(b, c);
            let mut v = if steps == 0 { 0 } else { (i * (th - 1) + steps / 2) / steps };
            if dc.vflip {
                v = th - 1 - v;
            }
            let gl = Gouraud::lerp(dc.g[0], dc.g[3], i, steps);
            let gr = Gouraud::lerp(dc.g[1], dc.g[2], i, steps);
            self.draw_line(dc, l, r, gl, gr, Some(v as u32));
        }
    }

    fn draw_line(&mut self, dc: &DrawCmd, p0: Pt, p1: Pt, g0: Gouraud, g1: Gouraud, tex_row: Option<u32>) {
        let dx = p1.x - p0.x;
        let dy = p1.y - p0.y;
        let adx = dx.abs();
        let ady = dy.abs();
        let n = adx.max(ady);
        if n > 4096 {
            return;
        }
        // Cheap reject of fully clipped lines.
        if (p0.x < 0 && p1.x < 0) || (p0.y < 0 && p1.y < 0) || (p0.x > self.sys_clip.0 && p1.x > self.sys_clip.0) || (p0.y > self.sys_clip.1 && p1.y > self.sys_clip.1) {
            return;
        }
        let sxs = dx.signum();
        let sys = dy.signum();
        let tw = dc.tex_w.max(1) as i32;
        let row_base = tex_row.map(|v| self.texel_row_addr(dc, v));
        let mut x = p0.x;
        let mut y = p0.y;
        let mut err = 0i32;
        for j in 0..=n {
            let mut u = if n == 0 { 0 } else { (j * (tw - 1) + n / 2) / n };
            if dc.hflip {
                u = tw - 1 - u;
            }
            let g = if dc.gouraud { Gouraud::lerp(g0, g1, j, n) } else { Gouraud::default() };
            let texel = match row_base {
                Some(base) if dc.textured => self.fetch_texel(dc, base, u as u32),
                _ => Some(dc.colr),
            };
            if let Some(t) = texel {
                self.plot(dc, x, y, t, g);
            }
            if j == n {
                break;
            }
            // Bresenham step along the major axis with gap filling.
            if adx >= ady {
                x += sxs;
                err += ady;
                if err * 2 >= adx {
                    err -= adx;
                    if let Some(t) = texel {
                        self.plot(dc, x, y, t, g);
                    }
                    y += sys;
                }
            } else {
                y += sys;
                err += adx;
                if err * 2 >= ady {
                    err -= ady;
                    if let Some(t) = texel {
                        self.plot(dc, x, y, t, g);
                    }
                    x += sxs;
                }
            }
        }
        self.cost += n as u64 + 1;
    }

    #[inline(always)]
    fn texel_row_addr(&self, dc: &DrawCmd, v: u32) -> u32 {
        let bpp_shift = match (dc.pmod >> 3) & 7 {
            0 | 1 => 0, // 4bpp: w/2 bytes
            5 => 2,
            _ => 1,
        };
        let row_bytes = if bpp_shift == 0 { dc.tex_w / 2 } else { dc.tex_w << (bpp_shift - 1) };
        dc.tex_addr + v * row_bytes
    }

    /// Returns None for transparent texels.
    #[inline(always)]
    fn fetch_texel(&self, dc: &DrawCmd, row: u32, u: u32) -> Option<u16> {
        let spd = dc.pmod & 0x40 != 0;
        let ecd_disabled = dc.pmod & 0x80 != 0;
        match (dc.pmod >> 3) & 7 {
            0 | 1 => {
                let b = self.vram[((row + (u >> 1)) & 0x7FFFF) as usize];
                let dot = if u & 1 == 0 { b >> 4 } else { b & 0xF } as u16;
                if !spd && dot == 0 {
                    return None;
                }
                if !ecd_disabled && dot == 0xF {
                    return None;
                }
                if (dc.pmod >> 3) & 7 == 0 {
                    Some((dc.colr & 0xFFF0) | dot)
                } else {
                    Some(self.vram_read16(((dc.colr as u32) << 3) + dot as u32 * 2))
                }
            }
            5 => {
                let v = self.vram_read16(row + u * 2);
                if !spd && v & 0x8000 == 0 && v == 0 {
                    return None;
                }
                if !ecd_disabled && v == 0x7FFF {
                    return None;
                }
                Some(v)
            }
            m => {
                let dot = self.vram[((row + u) & 0x7FFFF) as usize] as u16;
                if !spd && dot == 0 {
                    return None;
                }
                if !ecd_disabled && dot == 0xFF {
                    return None;
                }
                Some(match m {
                    2 => (dc.colr & 0xFFC0) | (dot & 0x3F),
                    3 => (dc.colr & 0xFF80) | (dot & 0x7F),
                    _ => (dc.colr & 0xFF00) | dot,
                })
            }
        }
    }

    #[inline(always)]
    fn plot(&mut self, dc: &DrawCmd, x: i32, y: i32, v: u16, g: Gouraud) {
        if x < 0 || y < 0 || x > self.sys_clip.0 || y > self.sys_clip.1 {
            return;
        }
        let pmod = dc.pmod;
        if pmod & 0x400 != 0 {
            let (x0, y0, x1, y1) = self.user_clip;
            let inside = x >= x0 && x <= x1 && y >= y0 && y <= y1;
            if inside == (pmod & 0x200 != 0) {
                return;
            }
        }
        if pmod & 0x100 != 0 && (x ^ y) & 1 != 0 {
            return;
        }
        let mut fy = y as u32;
        if self.fbcr & 8 != 0 {
            if (fy & 1) != ((self.fbcr >> 2) & 1) as u32 {
                return;
            }
            fy >>= 1;
        }
        let fb = &mut self.fb[self.draw_which];
        if self.tvmr & 1 != 0 {
            let xx = x as u32 & 0x3FF;
            let idx = (((fy & 0xFF) << 9) | (xx >> 1)) as usize;
            let w = &mut fb[idx];
            let b = v as u8;
            if xx & 1 == 0 {
                *w = (*w & 0x00FF) | ((b as u16) << 8);
            } else {
                *w = (*w & 0xFF00) | b as u16;
            }
            return;
        }
        let idx = (((fy & 0xFF) << 9) | (x as u32 & 0x1FF)) as usize;
        let dest = fb[idx];
        if pmod & 0x8000 != 0 {
            fb[idx] = dest | 0x8000;
            return;
        }
        let out = match pmod & 7 {
            0 => v,
            1 => {
                if dest & 0x8000 == 0 {
                    return;
                }
                half_rgb(dest)
            }
            2 => half_rgb(v),
            3 => {
                if dest & 0x8000 != 0 {
                    avg_rgb(v, dest)
                } else {
                    v
                }
            }
            4 => apply_gouraud(v, g),
            6 => half_rgb(apply_gouraud(v, g)),
            7 => {
                let c = apply_gouraud(v, g);
                if dest & 0x8000 != 0 {
                    avg_rgb(c, dest)
                } else {
                    c
                }
            }
            _ => v,
        };
        fb[idx] = out;
    }
}
