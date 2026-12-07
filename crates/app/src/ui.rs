//! Minimal software-rendered menu toolkit: a page is a title, some info
//! lines, a scrollable list of rows and a help line.

#![allow(clippy::too_many_arguments)]

use crate::font;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Style {
    /// Selectable row.
    Normal,
    /// Non-selectable group heading.
    Section,
    /// Non-selectable explanatory text.
    Info,
}

pub struct Row<A> {
    pub text: String,
    pub value: String,
    pub value_color: u32,
    pub action: Option<A>,
    pub style: Style,
}

impl<A> Row<A> {
    pub fn button(text: impl Into<String>, action: A) -> Row<A> {
        Row { text: text.into(), value: String::new(), value_color: VALUE, action: Some(action), style: Style::Normal }
    }
    pub fn value(text: impl Into<String>, value: impl Into<String>, action: A) -> Row<A> {
        Row { text: text.into(), value: value.into(), value_color: VALUE, action: Some(action), style: Style::Normal }
    }
    /// Greyed-out setting that can't be changed in the current state.
    pub fn disabled(text: impl Into<String>, value: impl Into<String>) -> Row<A> {
        Row { text: text.into(), value: value.into(), value_color: DIM, action: None, style: Style::Normal }
    }
    pub fn section(text: impl Into<String>) -> Row<A> {
        Row { text: text.into(), value: String::new(), value_color: VALUE, action: None, style: Style::Section }
    }
    pub fn info(text: impl Into<String>) -> Row<A> {
        Row { text: text.into(), value: String::new(), value_color: VALUE, action: None, style: Style::Info }
    }
    pub fn color(mut self, c: u32) -> Row<A> {
        self.value_color = c;
        self
    }
    fn selectable(&self) -> bool {
        self.style == Style::Normal && self.action.is_some()
    }
}

pub struct Page<A> {
    pub title: String,
    pub lines: Vec<String>,
    pub rows: Vec<Row<A>>,
    pub hint: String,
    /// Modal message drawn over the page (e.g. "press a key").
    pub banner: Option<(String, String)>,
}

pub const TITLE: u32 = 0xFFD040;
pub const TEXT: u32 = 0xF0F0F0;
pub const DIM: u32 = 0x9098A8;
pub const VALUE: u32 = 0xA0C8FF;
pub const GOOD: u32 = 0x60FF70;
pub const WARN: u32 = 0xFFE060;

pub struct Layout {
    pub scale: usize,
    pub panel_x: usize,
    pub panel_w: usize,
    pub list_y: usize,
    pub row_h: usize,
    pub visible: usize,
    pub chars: usize,
}

pub fn layout<A>(page: &Page<A>, w: usize, h: usize) -> Layout {
    let scale = (h / 270).clamp(1, 4).min((w / 320).max(1));
    let pad = 10 * scale;
    let panel_w = w.saturating_sub(2 * pad).min(110 * 6 * scale);
    let panel_x = (w - panel_w) / 2;
    let title_h = 7 * (scale + 1) + 8 * scale;
    let line_h = 10 * scale;
    let list_y = pad + title_h + page.lines.len() * line_h + 4 * scale;
    let row_h = 12 * scale;
    let footer = 16 * scale;
    let visible = (h.saturating_sub(list_y + footer) / row_h).max(1);
    let chars = (panel_w.saturating_sub(4 * scale)) / (6 * scale);
    Layout { scale, panel_x, panel_w, list_y, row_h, visible, chars }
}

#[derive(Default, Clone, Copy)]
pub struct ListState {
    pub focus: usize,
    pub scroll: usize,
}

impl ListState {
    /// Put the focus on a selectable row and keep it on screen.
    pub fn fix<A>(&mut self, rows: &[Row<A>], visible: usize) {
        if rows.is_empty() {
            self.focus = 0;
            self.scroll = 0;
            return;
        }
        self.focus = self.focus.min(rows.len() - 1);
        if !rows[self.focus].selectable() {
            if let Some(i) = (self.focus..rows.len()).chain((0..self.focus).rev()).find(|&i| rows[i].selectable()) {
                self.focus = i;
            }
        }
        if self.focus < self.scroll {
            self.scroll = self.focus;
        }
        if self.focus >= self.scroll + visible {
            self.scroll = self.focus + 1 - visible;
        }
        // Show leading headings when the first selectable row is focused.
        if !rows[..self.focus].iter().any(|r| r.selectable()) && self.focus < visible {
            self.scroll = 0;
        }
        self.scroll = self.scroll.min(rows.len().saturating_sub(visible));
    }

    pub fn step<A>(&mut self, rows: &[Row<A>], delta: i32, visible: usize) {
        let n = rows.len();
        if n == 0 {
            return;
        }
        let mut i = self.focus;
        for _ in 0..n {
            i = if delta > 0 { (i + 1) % n } else { (i + n - 1) % n };
            if rows[i].selectable() {
                break;
            }
        }
        self.focus = i;
        self.fix(rows, visible);
    }

    /// Scroll by `delta` rows, keeping the focus inside the visible area.
    pub fn scroll_by<A>(&mut self, rows: &[Row<A>], delta: i32, visible: usize) {
        let max = rows.len().saturating_sub(visible) as i32;
        self.scroll = (self.scroll as i32 + delta).clamp(0, max.max(0)) as usize;
        let end = (self.scroll + visible).min(rows.len());
        if self.focus < self.scroll || self.focus >= end {
            if let Some(i) = (self.scroll..end).find(|&i| rows[i].selectable()) {
                self.focus = i;
            }
        }
    }
}

/// Index of the selectable row under (x, y), if any.
pub fn row_at<A>(page: &Page<A>, l: &Layout, st: &ListState, x: f32, y: f32) -> Option<usize> {
    let (x, y) = (x as usize, y as usize);
    if x < l.panel_x || x >= l.panel_x + l.panel_w || y < l.list_y {
        return None;
    }
    let i = st.scroll + (y - l.list_y) / l.row_h;
    if i < st.scroll + l.visible && i < page.rows.len() && page.rows[i].selectable() {
        Some(i)
    } else {
        None
    }
}

pub fn fill(buf: &mut [u32], w: usize, h: usize, x: usize, y: usize, rw: usize, rh: usize, color: u32) {
    for yy in y..(y + rh).min(h) {
        let row = &mut buf[yy * w..yy * w + w];
        row[x.min(w)..(x + rw).min(w)].fill(color);
    }
}

/// Darken a rectangle (cheap translucency).
pub fn shade(buf: &mut [u32], w: usize, h: usize, x: usize, y: usize, rw: usize, rh: usize, tint: u32) {
    for yy in y..(y + rh).min(h) {
        for p in &mut buf[yy * w + x.min(w)..yy * w + (x + rw).min(w)] {
            *p = ((*p >> 2) & 0x3F3F3F) + tint;
        }
    }
}

pub fn draw<A>(buf: &mut [u32], w: usize, h: usize, page: &Page<A>, st: &ListState, l: &Layout) {
    let s = l.scale;
    let x0 = l.panel_x;
    shade(buf, w, h, x0, 0, l.panel_w, h, 0x080A18);

    let mut y = 10 * s;
    font::draw_text(buf, w, h, x0 + 2 * s, y, s + 1, TITLE, &font::fit(&page.title, l.chars * s / (s + 1)));
    y += 7 * (s + 1) + 4 * s;
    fill(buf, w, h, x0 + 2 * s, y, l.panel_w.saturating_sub(4 * s), s.max(1), 0x405080);
    y += 4 * s;
    for line in &page.lines {
        font::draw_text(buf, w, h, x0 + 2 * s, y, s, DIM, &font::fit(line, l.chars));
        y += 10 * s;
    }

    let text_y = (l.row_h - 7 * s) / 2;
    for (i, row) in page.rows.iter().enumerate().skip(st.scroll).take(l.visible) {
        let ry = l.list_y + (i - st.scroll) * l.row_h;
        let focused = i == st.focus && row.selectable();
        if focused {
            fill(buf, w, h, x0, ry, l.panel_w, l.row_h, 0x2848A0);
            fill(buf, w, h, x0, ry, 2 * s, l.row_h, TITLE);
        }
        let (color, indent) = match row.style {
            Style::Normal if row.action.is_none() => (DIM, 4 * s),
            Style::Normal => (if focused { 0xFFFFFF } else { TEXT }, 4 * s),
            Style::Section => (TITLE, 2 * s),
            Style::Info => (DIM, 4 * s),
        };
        let value_chars = row.value.chars().count();
        let text_max = if value_chars > 0 { l.chars.saturating_sub(value_chars.min(l.chars / 2) + 2) } else { l.chars.saturating_sub(1) };
        font::draw_text(buf, w, h, x0 + indent, ry + text_y, s, color, &font::fit(&row.text, text_max));
        if value_chars > 0 {
            let v = font::fit(&row.value, l.chars / 2);
            let vw = font::text_width(&v, s);
            font::draw_text(buf, w, h, (x0 + l.panel_w).saturating_sub(vw + 4 * s), ry + text_y, s, row.value_color, &v);
        }
        if row.style == Style::Section {
            fill(buf, w, h, x0 + 2 * s, ry + l.row_h - s, l.panel_w.saturating_sub(4 * s), 1, 0x605020);
        }
    }

    // Scroll indicators.
    if st.scroll > 0 {
        font::draw_text(buf, w, h, x0 + l.panel_w - 8 * s, l.list_y - 9 * s, s, DIM, "^");
    }
    if st.scroll + l.visible < page.rows.len() {
        let yb = l.list_y + l.visible * l.row_h;
        font::draw_text(buf, w, h, x0 + l.panel_w - 8 * s, yb, s, DIM, "v");
    }

    font::draw_text(buf, w, h, x0 + 2 * s, h.saturating_sub(11 * s), s, DIM, &font::fit(&page.hint, l.chars));

    if let Some((title, sub)) = &page.banner {
        let bw = (font::text_width(title, s + 1).max(font::text_width(sub, s)) + 16 * s).min(w);
        let bh = 34 * s;
        let bx = (w - bw) / 2;
        let by = h.saturating_sub(bh) / 2;
        fill(buf, w, h, bx, by, bw, bh, 0x101830);
        fill(buf, w, h, bx, by, bw, s, TITLE);
        fill(buf, w, h, bx, by + bh - s, bw, s, TITLE);
        let tw = font::text_width(title, s + 1);
        font::draw_text(buf, w, h, bx + (bw - tw.min(bw)) / 2, by + 7 * s, s + 1, WARN, title);
        let sw = font::text_width(sub, s);
        font::draw_text(buf, w, h, bx + (bw - sw.min(bw)) / 2, by + 22 * s, s, DIM, sub);
    }
}
