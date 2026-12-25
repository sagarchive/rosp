//! Hardware-independent kernel logic, testable on the host.

#![no_std]
#![forbid(unsafe_code)]

extern crate alloc;

pub mod elf;
pub mod fdt;
pub mod frames;
pub mod log;
pub mod pixel;
pub mod ram;
