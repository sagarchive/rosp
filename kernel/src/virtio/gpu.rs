//! virtio-gpu, 2D scanout only.

use super::{Queue, Transport, input_part, output_part};
use alloc::vec::Vec;
use rosp_kcore::frames::{Frames, PAGE};

const RESOURCE: u32 = 1;

pub struct Gpu {
    queue: Queue,
    pub width: u32,
    pub height: u32,
    /// Framebuffer pages, XRGB8888.
    pub pages: Vec<u64>,
}

fn command(kind: u32, words: &[u32]) -> Vec<u8> {
    let head = [kind, 0, 0, 0, 0, 0];
    head.iter()
        .chain(words)
        .flat_map(|w| w.to_le_bytes())
        .collect()
}

impl Gpu {
    pub fn new(transport: Transport, frames: &mut Frames) -> Option<Self> {
        transport.negotiate(0)?;
        let queue = transport.queue(0, frames)?;
        transport.start();
        let mut gpu = Gpu {
            queue,
            width: 0,
            height: 0,
            pages: Vec::new(),
        };
        let info = gpu.run(&command(0x100, &[]), 0x1101, 24 + 16 * 24)?;
        let word = |i: usize| u32::from_le_bytes([info[i], info[i + 1], info[i + 2], info[i + 3]]);
        (gpu.width, gpu.height) = (word(24 + 8), word(24 + 12));
        if !(64..=4096).contains(&gpu.width) || !(64..=4096).contains(&gpu.height) {
            return None;
        }
        let bytes = gpu.width as u64 * gpu.height as u64 * 4;
        for _ in 0..bytes.div_ceil(PAGE) {
            gpu.pages.push(crate::mm::zeroed(frames).ok()?);
        }
        let (w, h) = (gpu.width, gpu.height);
        // Format 2 is B8G8R8X8, which is 0xXXRRGGBB in a little-endian word.
        gpu.ok(&command(0x101, &[RESOURCE, 2, w, h]))?;
        let mut backing = alloc::vec![RESOURCE, gpu.pages.len() as u32];
        for page in &gpu.pages {
            backing.extend([*page as u32, (*page >> 32) as u32, PAGE as u32, 0]);
        }
        gpu.ok(&command(0x106, &backing))?;
        gpu.ok(&command(0x103, &[0, 0, w, h, 0, RESOURCE]))?;
        gpu.flush(0, h);
        Some(gpu)
    }

    fn run(&mut self, request: &[u8], expect: u32, size: usize) -> Option<Vec<u8>> {
        let mut reply = alloc::vec![0; size];
        let parts = [input_part(request), output_part(&mut reply)];
        self.queue.transact(&parts)?;
        (reply[..4] == expect.to_le_bytes()).then_some(reply)
    }

    fn ok(&mut self, request: &[u8]) -> Option<()> {
        self.run(request, 0x1100, 24).map(|_| ())
    }

    /// Show rows `y..y + height` of the framebuffer.
    pub fn flush(&mut self, y: u32, height: u32) {
        let y = y.min(self.height);
        let (w, h) = (self.width, height.min(self.height - y));
        if h == 0 {
            return;
        }
        let offset = y as u64 * w as u64 * 4;
        let transfer = [
            0,
            y,
            w,
            h,
            offset as u32,
            (offset >> 32) as u32,
            RESOURCE,
            0,
        ];
        let _ = self.ok(&command(0x105, &transfer));
        let _ = self.ok(&command(0x104, &[0, y, w, h, RESOURCE, 0]));
    }
}
