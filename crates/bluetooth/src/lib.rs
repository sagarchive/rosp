//! Bluetooth Low Energy host: HCI, L2CAP, ATT and a GATT client.
//!
//! The stack does no I/O. Give [`Host::receive`] each H4 packet from the
//! controller, act on the [`Event`]s it returns, and send what
//! [`Host::transmit`] yields.
//!
//! Not implemented: Bluetooth Classic (A2DP, HFP, HID), LE Audio, pairing and
//! encryption, and the peripheral role. Pairing requests are refused.

#![no_std]
#![forbid(unsafe_code)]

extern crate alloc;

mod att;
mod host;

pub use att::{Characteristic, Service, Uuid};
pub use host::{Address, Event, Host, Role};

/// Little-endian field access that treats missing bytes as a parse failure.
pub(crate) trait Fields {
    fn u8_at(&self, at: usize) -> Option<u8>;
    fn u16_at(&self, at: usize) -> Option<u16>;
}

impl Fields for [u8] {
    fn u8_at(&self, at: usize) -> Option<u8> {
        self.get(at).copied()
    }

    fn u16_at(&self, at: usize) -> Option<u16> {
        Some(u16::from_le_bytes([self.u8_at(at)?, self.u8_at(at + 1)?]))
    }
}
