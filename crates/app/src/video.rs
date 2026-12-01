//! Nearest-neighbour blit of the emulated image into the window, keeping a
//! 4:3 picture with black borders. Integer-only inner loop.

pub struct Scaler {
    key: (usize, usize, usize, usize),
    xmap: Vec<u32>,
    ymap: Vec<u32>,
    pub dst_x: usize,
    pub dst_y: usize,
    pub dst_w: usize,
    pub dst_h: usize,
}

impl Scaler {
    pub fn new() -> Scaler {
        Scaler { key: (0, 0, 0, 0), xmap: Vec::new(), ymap: Vec::new(), dst_x: 0, dst_y: 0, dst_w: 0, dst_h: 0 }
    }

    fn setup(&mut self, sw: usize, sh: usize, ww: usize, wh: usize) {
        if self.key == (sw, sh, ww, wh) {
            return;
        }
        self.key = (sw, sh, ww, wh);
        // 4:3 display aspect, whatever the source resolution.
        let (mut dw, mut dh) = (ww, ww * 3 / 4);
        if dh > wh {
            dh = wh;
            dw = wh * 4 / 3;
        }
        self.dst_w = dw.max(1);
        self.dst_h = dh.max(1);
        self.dst_x = (ww - self.dst_w) / 2;
        self.dst_y = (wh - self.dst_h) / 2;
        self.xmap = (0..self.dst_w).map(|x| (x * sw / self.dst_w) as u32).collect();
        self.ymap = (0..self.dst_h).map(|y| (y * sh / self.dst_h) as u32).collect();
    }

    pub fn blit(&mut self, src: &[u32], sw: usize, sh: usize, stride: usize, dst: &mut [u32], ww: usize, wh: usize) {
        self.setup(sw, sh, ww, wh);
        if self.dst_y > 0 {
            dst[..self.dst_y * ww].fill(0);
            dst[(self.dst_y + self.dst_h) * ww..].fill(0);
        }
        let mut prev_sy = u32::MAX;
        for (y, &sy) in self.ymap.iter().enumerate() {
            let row = (self.dst_y + y) * ww;
            if sy == prev_sy {
                // Same source line as the previous row: copy it.
                let (a, b) = dst.split_at_mut(row);
                b[..ww].copy_from_slice(&a[row - ww..row]);
                continue;
            }
            prev_sy = sy;
            let line = &mut dst[row..row + ww];
            line[..self.dst_x].fill(0);
            line[self.dst_x + self.dst_w..].fill(0);
            let s = &src[sy as usize * stride..sy as usize * stride + sw];
            for (d, &sx) in line[self.dst_x..self.dst_x + self.dst_w].iter_mut().zip(&self.xmap) {
                *d = s[sx as usize];
            }
        }
    }
}
