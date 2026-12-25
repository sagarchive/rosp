//! Software canvas and text rendering.

#![no_std]
#![forbid(unsafe_code)]

extern crate alloc;

use alloc::{collections::BTreeMap, string::String, vec::Vec};
use fontdue::{Font, FontSettings, Metrics};

/// 0xAARRGGBB, as Android packs colors.
pub type Color = u32;

const FONT: &[u8] = include_bytes!("../assets/Inter-Medium.otf");

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl Rect {
    pub const fn new(x: i32, y: i32, w: i32, h: i32) -> Self {
        Rect { x, y, w, h }
    }

    pub fn contains(&self, x: i32, y: i32) -> bool {
        x >= self.x && y >= self.y && x < self.x + self.w && y < self.y + self.h
    }

    pub fn inset(&self, by: i32) -> Self {
        Rect::new(self.x + by, self.y + by, self.w - 2 * by, self.h - 2 * by)
    }
}

/// An XRGB pixel buffer.
pub struct Canvas {
    pub width: i32,
    pub height: i32,
    pub pixels: Vec<u32>,
}

impl Canvas {
    pub fn new(width: i32, height: i32) -> Self {
        let (width, height) = (width.max(0), height.max(0));
        Canvas {
            width,
            height,
            pixels: alloc::vec![0; (width * height) as usize],
        }
    }

    /// Blend `color` over a pixel. `coverage` (0-255) scales its alpha.
    fn blend(&mut self, x: i32, y: i32, color: Color, coverage: u32) {
        if x < 0 || y < 0 || x >= self.width || y >= self.height {
            return;
        }
        let dst = &mut self.pixels[(y * self.width + x) as usize];
        let alpha = (color >> 24) * coverage / 255;
        let mix = |shift: u32| {
            let (s, d) = (color >> shift & 0xFF, *dst >> shift & 0xFF);
            ((s * alpha + d * (255 - alpha) + 127) / 255) << shift
        };
        *dst = 0xFF00_0000 | mix(16) | mix(8) | mix(0);
    }

    pub fn fill(&mut self, rect: Rect, color: Color) {
        self.fill_round(rect, 0, color);
    }

    /// Fill a rectangle with anti-aliased rounded corners.
    /// A frame of the given thickness, just inside `rect`.
    pub fn outline(&mut self, rect: Rect, by: i32, color: Color) {
        let Rect { x, y, w, h } = rect;
        self.fill(Rect::new(x, y, w, by), color);
        self.fill(Rect::new(x, y + h - by, w, by), color);
        self.fill(Rect::new(x, y + by, by, h - 2 * by), color);
        self.fill(Rect::new(x + w - by, y + by, by, h - 2 * by), color);
    }

    pub fn fill_round(&mut self, rect: Rect, radius: i32, color: Color) {
        let r = radius.min(rect.w / 2).min(rect.h / 2).max(0);
        let (x0, x1) = (rect.x.max(0), (rect.x + rect.w).min(self.width));
        for y in rect.y.max(0)..(rect.y + rect.h).min(self.height) {
            let dy = (rect.y + r - y).max(y - (rect.y + rect.h - 1 - r)).max(0);
            if dy == 0 && color >> 24 == 0xFF && x0 < x1 {
                let row = (y * self.width) as usize;
                self.pixels[row + x0 as usize..row + x1 as usize].fill(color);
                continue;
            }
            for x in x0..x1 {
                let dx = (rect.x + r - x).max(x - (rect.x + rect.w - 1 - r)).max(0);
                let coverage = if dx > 0 && dy > 0 {
                    let distance = libm::sqrtf((dx * dx + dy * dy) as f32);
                    ((r as f32 + 0.5 - distance).clamp(0.0, 1.0) * 255.0) as u32
                } else {
                    255
                };
                self.blend(x, y, color, coverage);
            }
        }
    }

    /// Copy `source` with its top-left corner at `(x, y)`.
    pub fn draw(&mut self, source: &Canvas, x: i32, y: i32) {
        let (from, to) = ((-x).max(0), source.width.min(self.width - x));
        if from >= to {
            return;
        }
        for sy in (-y).max(0)..source.height.min(self.height - y) {
            let src = (sy * source.width) as usize;
            let dst = ((sy + y) * self.width + x + from) as usize;
            self.pixels[dst..dst + (to - from) as usize]
                .copy_from_slice(&source.pixels[src + from as usize..src + to as usize]);
        }
    }
}

/// The system font, with a cache of rendered glyphs.
pub struct Text {
    font: Font,
    glyphs: BTreeMap<(char, u32), (Metrics, Vec<u8>)>,
}

impl Default for Text {
    fn default() -> Self {
        Self::new()
    }
}

impl Text {
    pub fn new() -> Self {
        let font = Font::from_bytes(FONT, FontSettings::default());
        Text {
            font: font.expect("the bundled font is valid"),
            glyphs: BTreeMap::new(),
        }
    }

    fn glyph(&mut self, c: char, size: u32) -> &(Metrics, Vec<u8>) {
        let font = &self.font;
        self.glyphs
            .entry((c, size))
            .or_insert_with(|| font.rasterize(c, size as f32))
    }

    pub fn line_height(&self, size: u32) -> i32 {
        (size * 5 / 4) as i32
    }

    pub fn width(&mut self, text: &str, size: u32) -> i32 {
        let width: f32 = text
            .chars()
            .map(|c| self.glyph(c, size).0.advance_width)
            .sum();
        libm::ceilf(width) as i32
    }

    /// Break text into lines at newlines, and at spaces to fit `max` pixels. A
    /// single word wider than `max` is split between characters.
    pub fn wrap(&mut self, text: &str, size: u32, max: i32) -> Vec<String> {
        let mut lines = Vec::new();
        for paragraph in text.split('\n') {
            let mut line = String::new();
            for word in paragraph.split_inclusive(' ') {
                let mut trial = line.clone();
                trial.push_str(word);
                if self.width(trial.trim_end(), size) <= max {
                    line = trial;
                    continue;
                }
                if !line.is_empty() {
                    lines.push(core::mem::take(&mut line));
                }
                for c in word.chars() {
                    line.push(c);
                    if self.width(line.trim_end(), size) > max && line.chars().count() > 1 {
                        line.pop();
                        lines.push(core::mem::take(&mut line));
                        line.push(c);
                    }
                }
            }
            lines.push(line);
        }
        lines
    }

    /// Draw one line whose line box has its top-left corner at `(x, y)`.
    pub fn draw(&mut self, on: &mut Canvas, text: &str, x: i32, y: i32, size: u32, color: Color) {
        let baseline = y + (size + size / 16) as i32;
        let mut pen = x as f32;
        for c in text.chars() {
            let (metrics, bitmap) = self.glyph(c, size);
            let left = libm::roundf(pen) as i32 + metrics.xmin;
            let top = baseline - metrics.height as i32 - metrics.ymin;
            for (i, coverage) in bitmap.iter().enumerate().filter(|(_, c)| **c > 0) {
                let (gx, gy) = ((i % metrics.width) as i32, (i / metrics.width) as i32);
                on.blend(left + gx, top + gy, color, *coverage as u32);
            }
            pen += metrics.advance_width;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drawing_is_clipped() {
        let mut canvas = Canvas::new(20, 20);
        canvas.fill_round(Rect::new(-30, -30, 100, 100), 12, 0xFF112233);
        canvas.fill(Rect::new(50, 50, 10, 10), 0xFFFFFFFF);
        Text::new().draw(&mut canvas, "clip me", -10, 15, 16, 0xFF000000);
        let small = Canvas::new(8, 8);
        for at in [-20, -4, 0, 16, 40] {
            canvas.draw(&small, at, at);
        }
        assert_eq!(canvas.pixels.len(), 400);
    }

    #[test]
    fn wraps_to_width() {
        let mut text = Text::new();
        let lines = text.wrap("one two three\nincomprehensibilities", 16, 70);
        assert!(lines.len() >= 4, "{lines:?}");
        for line in &lines {
            assert!(text.width(line.trim_end(), 16) <= 70, "{line:?}");
        }
        assert_eq!(lines.concat(), "one two threeincomprehensibilities");
    }

    #[test]
    fn alpha_blends() {
        let mut canvas = Canvas::new(1, 1);
        canvas.fill(Rect::new(0, 0, 1, 1), 0xFFFFFFFF);
        canvas.fill(Rect::new(0, 0, 1, 1), 0x80000000);
        assert_eq!(canvas.pixels[0], 0xFF7F7F7F);
    }
}
