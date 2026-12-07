//! Floating translucent buttons in the top-right corner during play: volume
//! and fullscreen. They show up on mouse or touch activity and fade out.

use std::time::{Duration, Instant};

use crate::font;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum HudButton {
    VolumeDown,
    Mute,
    VolumeUp,
    Fullscreen,
}

/// What the icons show.
#[derive(Clone, Copy)]
pub struct HudState {
    pub volume: u32,
    pub fullscreen: bool,
}

const SHOW_TIME: Duration = Duration::from_secs(3);
const FADE_TIME: Duration = Duration::from_millis(600);

pub struct Hud {
    last_activity: Option<Instant>,
    pub hover: Option<HudButton>,
    /// The fullscreen button is only offered where windows can go fullscreen.
    pub fullscreen_button: bool,
}

struct Placed {
    button: HudButton,
    x: f32,
    y: f32,
    size: f32,
}

impl Hud {
    pub fn new(fullscreen_button: bool) -> Hud {
        Hud { last_activity: None, hover: None, fullscreen_button }
    }

    /// Mouse moved, screen touched, or a game started: show the buttons.
    pub fn wake(&mut self) {
        self.last_activity = Some(Instant::now());
    }

    pub fn hide(&mut self) {
        self.last_activity = None;
        self.hover = None;
    }

    /// Opacity in 0..=1; fully opaque while hovered.
    pub fn alpha(&self) -> f32 {
        if self.hover.is_some() {
            return 1.0;
        }
        let Some(t) = self.last_activity else { return 0.0 };
        let e = t.elapsed();
        if e < SHOW_TIME {
            1.0
        } else if e < SHOW_TIME + FADE_TIME {
            1.0 - (e - SHOW_TIME).as_secs_f32() / FADE_TIME.as_secs_f32()
        } else {
            0.0
        }
    }

    pub fn visible(&self) -> bool {
        self.alpha() > 0.0
    }

    /// Buttons from left to right; `top` keeps clear of the touch overlay.
    fn layout(&self, w: usize, h: usize, top: f32) -> Vec<Placed> {
        let size = (h.min(w) as f32 * 0.07).clamp(28.0, 64.0);
        let gap = (size * 0.18).round();
        let mut order = vec![HudButton::VolumeDown, HudButton::Mute, HudButton::VolumeUp];
        if self.fullscreen_button {
            order.push(HudButton::Fullscreen);
        }
        let n = order.len() as f32;
        // A wider gap separates the fullscreen button from the volume group.
        let extra = if self.fullscreen_button { gap } else { 0.0 };
        let total = n * size + (n - 1.0) * gap + extra;
        let mut x = w as f32 - gap - total;
        let y = top + gap;
        order
            .into_iter()
            .map(|button| {
                if button == HudButton::Fullscreen {
                    x += extra;
                }
                let p = Placed { button, x, y, size };
                x += size + gap;
                p
            })
            .collect()
    }

    pub fn hit(&self, w: usize, h: usize, top: f32, x: f32, y: f32) -> Option<HudButton> {
        self.layout(w, h, top)
            .into_iter()
            .find(|p| x >= p.x && x < p.x + p.size && y >= p.y && y < p.y + p.size)
            .map(|p| p.button)
    }

    pub fn draw(&self, buf: &mut [u32], w: usize, h: usize, top: f32, st: HudState) {
        let alpha = self.alpha();
        if alpha <= 0.0 {
            return;
        }
        let placed = self.layout(w, h, top);
        for p in &placed {
            let hovered = self.hover == Some(p.button);
            let bg = if hovered { 0.62 } else { 0.42 } * alpha;
            let fg = if hovered { 1.0 } else { 0.8 } * alpha;
            draw_button(buf, w, h, p, bg, fg, st);
        }
        // Volume level, left of the volume group.
        if let Some(first) = placed.first() {
            let scale = ((first.size / 22.0) as usize).max(1);
            let text = if st.volume == 0 { "Muted".to_string() } else { format!("{}%", st.volume) };
            let tw = font::text_width(&text, scale);
            let tx = (first.x as usize).saturating_sub(tw + scale * 4);
            let ty = (first.y + first.size / 2.0 - 3.5 * scale as f32).max(0.0) as usize;
            let pad = 2 * scale;
            let (bx, by) = (tx.saturating_sub(pad), ty.saturating_sub(pad));
            for y in by..(ty + 7 * scale + pad).min(h) {
                for x in bx..(tx + tw + pad).min(w) {
                    blend(&mut buf[y * w + x], 0x000000, 0.42 * alpha);
                }
            }
            font::draw_text_alpha(buf, w, h, tx, ty, scale, 0xFFFFFF, 0.9 * alpha, &text);
        }
    }
}

fn draw_button(buf: &mut [u32], w: usize, h: usize, p: &Placed, bg: f32, fg: f32, st: HudState) {
    let x0 = p.x.max(0.0) as usize;
    let y0 = p.y.max(0.0) as usize;
    let x1 = ((p.x + p.size) as usize).min(w);
    let y1 = ((p.y + p.size) as usize).min(h);
    let inv = 1.0 / p.size;
    for y in y0..y1 {
        for x in x0..x1 {
            // 2x2 supersampling for smooth edges.
            let (mut shape, mut icon_cov) = (0u32, 0u32);
            for (sx, sy) in [(0.25, 0.25), (0.75, 0.25), (0.25, 0.75), (0.75, 0.75)] {
                let u = (x as f32 + sx - p.x) * inv;
                let v = (y as f32 + sy - p.y) * inv;
                if rounded_square(u, v) {
                    shape += 1;
                    if icon(p.button, u, v, st) {
                        icon_cov += 1;
                    }
                }
            }
            if shape == 0 {
                continue;
            }
            let px = &mut buf[y * w + x];
            blend(px, 0x101418, bg * shape as f32 / 4.0);
            if icon_cov > 0 {
                blend(px, 0xFFFFFF, fg * icon_cov as f32 / 4.0);
            }
        }
    }
}

fn rounded_square(u: f32, v: f32) -> bool {
    const R: f32 = 0.24;
    if !(0.0..1.0).contains(&u) || !(0.0..1.0).contains(&v) {
        return false;
    }
    let cx = u.clamp(R, 1.0 - R);
    let cy = v.clamp(R, 1.0 - R);
    (u - cx) * (u - cx) + (v - cy) * (v - cy) <= R * R
}

fn rect(u: f32, v: f32, x0: f32, y0: f32, x1: f32, y1: f32) -> bool {
    u >= x0 && u < x1 && v >= y0 && v < y1
}

/// Icon shapes in unit coordinates (0..1 across the button).
fn icon(b: HudButton, u: f32, v: f32, st: HudState) -> bool {
    match b {
        HudButton::VolumeDown => rect(u, v, 0.27, 0.46, 0.73, 0.54),
        HudButton::VolumeUp => rect(u, v, 0.27, 0.46, 0.73, 0.54) || rect(u, v, 0.46, 0.27, 0.54, 0.73),
        HudButton::Mute => {
            // Speaker body and cone.
            let body = rect(u, v, 0.20, 0.41, 0.33, 0.59);
            let cone = (0.33..0.50).contains(&u) && (v - 0.5).abs() <= 0.09 + (u - 0.33) / 0.17 * 0.16;
            if body || cone {
                return true;
            }
            let (dx, dy) = (u - 0.50, v - 0.5);
            if st.volume == 0 {
                // Cross.
                let (cx, cy) = (u - 0.70, v - 0.5);
                cx.abs() <= 0.12 && cy.abs() <= 0.12 && ((cx - cy).abs() < 0.05 || (cx + cy).abs() < 0.05)
            } else {
                // Sound waves, two above half volume.
                let r = (dx * dx + dy * dy).sqrt();
                let in_arc = dx > 0.0 && dy.abs() < dx * 1.1;
                in_arc && ((0.11..0.17).contains(&r) || (st.volume > 50 && (0.23..0.29).contains(&r)))
            }
        }
        HudButton::Fullscreen => {
            // Fold the four corners onto the top-left one.
            let (a, b) = (u.min(1.0 - u), v.min(1.0 - v));
            if st.fullscreen {
                // Corners pointing inward: leave fullscreen.
                rect(a, b, 0.22, 0.36, 0.42, 0.42) || rect(a, b, 0.36, 0.22, 0.42, 0.42)
            } else {
                rect(a, b, 0.22, 0.22, 0.42, 0.28) || rect(a, b, 0.22, 0.22, 0.28, 0.42)
            }
        }
    }
}

#[inline]
fn blend(p: &mut u32, c: u32, a: f32) {
    let a = (a.clamp(0.0, 1.0) * 256.0) as u32;
    let mix = |s: u32| -> u32 {
        let d = (*p >> s) & 0xFF;
        let c = (c >> s) & 0xFF;
        ((d * (256 - a) + c * a) >> 8) << s
    };
    *p = mix(16) | mix(8) | mix(0);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn buttons_sit_in_the_top_right_corner() {
        let hud = Hud::new(true);
        let l = hud.layout(960, 720, 0.0);
        assert_eq!(l.len(), 4);
        let last = l.last().unwrap();
        assert_eq!(last.button, HudButton::Fullscreen);
        assert!(last.x + last.size <= 960.0 && last.x + last.size > 900.0);
        assert!(last.y < 30.0);
        let c = |p: &Placed| (p.x + p.size / 2.0, p.y + p.size / 2.0);
        for p in &l {
            let (x, y) = c(p);
            assert_eq!(hud.hit(960, 720, 0.0, x, y), Some(p.button));
        }
        assert_eq!(hud.hit(960, 720, 0.0, 480.0, 360.0), None);
    }

    #[test]
    fn hidden_until_woken() {
        let mut hud = Hud::new(false);
        assert!(!hud.visible());
        hud.wake();
        assert_eq!(hud.alpha(), 1.0);
        hud.hide();
        assert!(!hud.visible());
    }
}
