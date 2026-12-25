//! Pixel formats a bootloader may leave the screen in.

/// Colors arrive as `0xRRGGBB` and are stored little-endian.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    Rgb565,
    Rgb888,
    Xrgb8888,
    Xbgr8888,
}

impl Format {
    /// From the `format` of a `simple-framebuffer` device tree node.
    pub fn named(name: &str) -> Option<Self> {
        Some(match name {
            "r5g6b5" => Format::Rgb565,
            "r8g8b8" => Format::Rgb888,
            "x8r8g8b8" | "a8r8g8b8" => Format::Xrgb8888,
            "x8b8g8r8" | "a8b8g8r8" => Format::Xbgr8888,
            _ => return None,
        })
    }

    pub fn bytes(self) -> usize {
        match self {
            Format::Rgb565 => 2,
            Format::Rgb888 => 3,
            Format::Xrgb8888 | Format::Xbgr8888 => 4,
        }
    }

    /// The stored value, in the low [`bytes`](Self::bytes) bytes.
    pub fn encode(self, rgb: u32) -> u32 {
        match self {
            Format::Rgb565 => rgb >> 8 & 0xF800 | rgb >> 5 & 0x7E0 | rgb >> 3 & 0x1F,
            Format::Rgb888 => rgb & 0xFF_FFFF,
            Format::Xrgb8888 => rgb | 0xFF00_0000,
            Format::Xbgr8888 => 0xFF00_0000 | (rgb & 0xFF) << 16 | rgb & 0xFF00 | rgb >> 16 & 0xFF,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_each_format() {
        let color = 0x12_84FF;
        for (name, bytes, value) in [
            ("r5g6b5", 2, 0b0001_0100_0011_1111),
            ("r8g8b8", 3, 0x12_84FF),
            ("x8r8g8b8", 4, 0xFF12_84FF),
            ("a8b8g8r8", 4, 0xFFFF_8412),
        ] {
            let format = Format::named(name).unwrap();
            assert_eq!((format.bytes(), format.encode(color)), (bytes, value));
        }
        assert_eq!(Format::named("yuv"), None);
    }
}
