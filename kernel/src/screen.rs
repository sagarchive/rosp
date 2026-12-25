//! A screen the bootloader already turned on.
//!
//! Every phone needs its own panel and display drivers to turn a screen on,
//! but once it is on, all of them are the same: memory that is shown.

use crate::mm::{phys, virt};
use crate::virtio::gpu::Gpu;
use alloc::boxed::Box;
use alloc::vec::Vec;
use core::cell::UnsafeCell;
use core::sync::atomic::{AtomicBool, Ordering};
use font8x8::legacy::BASIC_LEGACY;
use rosp_kcore::fdt::Framebuffer;
use rosp_kcore::frames::{Frames, PAGE};
use rosp_kcore::pixel::Format;

const INK: u32 = 0xE8_E8E8;
const PAPER: u32 = 0x10_1418;

#[derive(Clone, Copy)]
pub struct Screen {
    at: *mut u8,
    pub width: u32,
    pub height: u32,
    stride: usize,
    format: Format,
}

impl Screen {
    /// `None` if the description makes no sense.
    ///
    /// # Safety
    /// `description` must be true: this writes to the memory it names.
    pub unsafe fn new(description: &Framebuffer) -> Option<Self> {
        let format = Format::named(&description.format)?;
        let (width, height) = (description.width, description.height);
        let stride = description.stride as usize;
        let sane = |n: u32| (64..=8192).contains(&n);
        // Rows of whole words, so that uncached writes stay aligned.
        if !sane(width)
            || !sane(height)
            || stride < width as usize * format.bytes()
            || !stride.is_multiple_of(format.bytes())
            || !description.address.is_multiple_of(4)
        {
            return None;
        }
        Some(Screen {
            at: virt(description.address),
            width,
            height,
            stride,
            format,
        })
    }

    /// The memory it occupies, as `(address, size)`.
    pub fn memory(&self) -> (u64, u64) {
        (phys(self.at), self.height as u64 * self.stride as u64)
    }

    /// Write `0xRRGGBB` pixels. They must fit in the row.
    fn put(&self, x: u32, y: u32, pixels: &[u32]) {
        let bytes = self.format.bytes();
        assert!(y < self.height && x as usize + pixels.len() <= self.width as usize);
        let start = y as usize * self.stride + x as usize * bytes;
        for (i, pixel) in pixels.iter().enumerate() {
            let value = self.format.encode(*pixel);
            // SAFETY: inside the framebuffer, which `new` was promised is
            // ours, and aligned: see the checks there.
            unsafe {
                let at = self.at.add(start + i * bytes);
                match bytes {
                    2 => at.cast::<u16>().write_volatile(value as u16),
                    4 => at.cast::<u32>().write_volatile(value),
                    _ => {
                        for (n, byte) in value.to_le_bytes()[..bytes].iter().enumerate() {
                            at.add(n).write_volatile(*byte);
                        }
                    }
                }
            }
        }
    }
}

/// The screen as user space sees it: pages it draws on, copied to the real
/// thing when it asks.
pub struct Canvas {
    pub screen: Screen,
    pub pages: Vec<u64>,
}

impl Canvas {
    pub fn new(screen: Screen, frames: &mut Frames) -> Option<Self> {
        let bytes = screen.width as u64 * screen.height as u64 * 4;
        let pages = (0..bytes.div_ceil(PAGE))
            .map(|_| crate::mm::zeroed(frames).ok())
            .collect::<Option<_>>()?;
        Some(Canvas { screen, pages })
    }

    pub fn flush(&self, y: u32, height: u32) {
        // From here on the picture belongs to user space.
        PRINTING.store(false, Ordering::Relaxed);
        let (width, words) = (self.screen.width as usize, PAGE as usize / 4);
        for row in y.min(self.screen.height)..y.saturating_add(height).min(self.screen.height) {
            let mut x = 0;
            while x < width {
                let at = row as usize * width + x;
                let run = (words - at % words).min(width - x);
                let page = virt(self.pages[at / words]).cast::<u32>();
                // SAFETY: within one page this canvas owns. User space can
                // write to it meanwhile, but not while the kernel runs.
                let pixels = unsafe { core::slice::from_raw_parts(page.add(at % words), run) };
                self.screen.put(x as u32, row, pixels);
                x += run;
            }
        }
        crate::arch::barrier();
    }
}

/// What the system server draws on.
pub enum Display {
    Gpu(Box<Gpu>),
    Canvas(Canvas),
}

impl Display {
    pub fn size(&self) -> (u32, u32) {
        match self {
            Display::Gpu(gpu) => (gpu.width, gpu.height),
            Display::Canvas(canvas) => (canvas.screen.width, canvas.screen.height),
        }
    }

    /// Framebuffer pages, XRGB8888 with no padding between rows.
    pub fn pages(&self) -> &[u64] {
        match self {
            Display::Gpu(gpu) => &gpu.pages,
            Display::Canvas(canvas) => &canvas.pages,
        }
    }

    /// Show rows `y..y + height`.
    pub fn flush(&mut self, y: u32, height: u32) {
        match self {
            Display::Gpu(gpu) => gpu.flush(y, height),
            Display::Canvas(canvas) => canvas.flush(y, height),
        }
    }
}

/// Text output, until there is a user interface.
struct Terminal(UnsafeCell<Option<(Screen, u32, u32)>>);

// SAFETY: one core, and the kernel runs with interrupts masked.
unsafe impl Sync for Terminal {}

static TERMINAL: Terminal = Terminal(UnsafeCell::new(None));
static PRINTING: AtomicBool = AtomicBool::new(false);

/// Clear the screen and use it for the log.
pub fn start(screen: Screen) {
    let row = alloc::vec![PAPER; screen.width as usize];
    for y in 0..screen.height {
        screen.put(0, y, &row);
    }
    // SAFETY: `print` is not running: it does not call this.
    unsafe { *TERMINAL.0.get() = Some((screen, 0, 0)) };
    PRINTING.store(true, Ordering::Relaxed);
}

/// Take the screen back to show why the kernel stopped. False if there is none.
pub fn panicking() -> bool {
    // SAFETY: as in `print`.
    let Some((_, column, row)) = (unsafe { &mut *TERMINAL.0.get() }) else {
        return false;
    };
    // Start at the top if the user interface was showing.
    if !PRINTING.swap(true, Ordering::Relaxed) {
        (*column, *row) = (0, 0);
    }
    true
}

pub fn print(bytes: &[u8]) {
    if !PRINTING.load(Ordering::Relaxed) {
        return;
    }
    // SAFETY: one core, and nothing called from here prints.
    let Some((screen, column, row)) = (unsafe { &mut *TERMINAL.0.get() }) else {
        return;
    };
    // About 45 characters to a line, on any screen.
    let scale = (screen.width / 360).clamp(1, 20);
    let (w, h) = (8 * scale, 10 * scale);
    let (columns, rows) = (screen.width / w, screen.height / h);
    let blank = &[PAPER; 8 * 20][..w as usize];
    for byte in bytes {
        if *byte == b'\n' || *column == columns {
            (*column, *row) = (0, (*row + 1) % rows);
            // Clear the next line. At the bottom, go on from the top.
            for y in *row * h..(*row + 1) * h {
                for x in 0..columns {
                    screen.put(x * w, y, blank);
                }
            }
        }
        if *byte == b'\n' {
            continue;
        }
        let glyph = BASIC_LEGACY
            .get(*byte as usize)
            .unwrap_or(&BASIC_LEGACY[b'?' as usize]);
        for y in 0..8 * scale {
            let line = glyph[(y / scale) as usize];
            for x in 0..8 * scale {
                let ink = line >> (x / scale) & 1 != 0;
                let color = if ink { INK } else { PAPER };
                screen.put(*column * w + x, *row * h + y, &[color]);
            }
        }
        *column += 1;
    }
    crate::arch::barrier();
}
