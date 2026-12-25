//! Random numbers for user space and for network ports.

use crate::virtio::rng::Rng;
use alloc::boxed::Box;
use rosp_apk_format::sign::sha256;

pub enum Random {
    Device(Box<Rng>),
    /// Expanded from what the bootloader collected.
    Seeded([u8; 32]),
}

impl Random {
    /// `None` if the seed is too short to be worth anything.
    pub fn seeded(seed: &[u8]) -> Option<Self> {
        (seed.len() >= 32).then(|| Random::Seeded(sha256(seed)))
    }

    pub fn fill(&mut self, out: &mut [u8]) -> bool {
        match self {
            Random::Device(device) => device.fill(out),
            Random::Seeded(state) => {
                // Each block and the next state hash the state with a different
                // number, so output reveals neither the state nor older output.
                let block = |n: u64| {
                    let mut input = [0; 40];
                    input[..32].copy_from_slice(&*state);
                    input[32..].copy_from_slice(&n.to_le_bytes());
                    sha256(&input)
                };
                for (n, chunk) in out.chunks_mut(32).enumerate() {
                    chunk.copy_from_slice(&block(n as u64 + 1)[..chunk.len()]);
                }
                *state = block(0);
                true
            }
        }
    }
}
