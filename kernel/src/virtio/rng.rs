//! virtio-rng.

use super::{Queue, Transport, output_part};
use rosp_kcore::frames::Frames;

pub struct Rng(Queue);

impl Rng {
    pub fn new(transport: Transport, frames: &mut Frames) -> Option<Self> {
        transport.negotiate(0)?;
        let queue = transport.queue(0, frames)?;
        transport.start();
        Some(Rng(queue))
    }

    /// Fill `out` with entropy from the host.
    pub fn fill(&mut self, out: &mut [u8]) -> bool {
        let mut done = 0;
        while done < out.len() {
            let mut chunk = alloc::vec![0; (out.len() - done).min(256)];
            match self.0.transact(&[output_part(&mut chunk)]) {
                Some(n) if n > 0 => {
                    let n = (n as usize).min(chunk.len());
                    out[done..done + n].copy_from_slice(&chunk[..n]);
                    done += n;
                }
                _ => return false,
            }
        }
        true
    }
}
