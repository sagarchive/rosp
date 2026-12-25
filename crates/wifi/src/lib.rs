//! IEEE 802.11 station with WPA2-Personal.
//!
//! [`Station`] does no I/O: give it each frame the radio receives and send the
//! frames it returns. Join a network with [`Station::join`]; once
//! [`Station::is_connected`], exchange Ethernet frames with
//! [`Station::protect`] and the [`Event::Data`] events.
//!
//! WPA2-PSK with CCMP only. Open, WEP and TKIP networks are refused rather
//! than joined insecurely. Not implemented: WPA3-SAE, 802.1X, protected
//! management frames, roaming, group key renewal, aggregation, and drivers for
//! any real chip.

#![no_std]
#![forbid(unsafe_code)]

extern crate alloc;

pub mod crypto;
pub mod frame;
mod station;

pub use frame::{Mac, Network, Security};
pub use station::{Error, Event, Station};
