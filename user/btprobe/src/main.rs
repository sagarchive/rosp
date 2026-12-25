//! Bluetooth LE test client. Talks HCI over TCP to a controller at
//! 10.0.2.2:18100, because QEMU has no Bluetooth device to drive.

#![no_std]
#![no_main]

extern crate alloc;

use alloc::vec::Vec;
use rosp_bluetooth::{Event, Host, Uuid};
use rosp_rt::{Socket, println};

rosp_rt::main!(main);

const LONG: Uuid = Uuid(*b"\x48\x6F\x64\xC6\x4B\x5F\x4B\x3B\x8A\xFF\xED\xE1\x34\xA8\x44\x6A");
const NOTE: Uuid = Uuid(*b"\x55\x29\x57\xFB\xCF\x1F\x4A\x31\x95\x35\xE7\x88\x47\xE1\xA7\x14");

/// Remove the first complete H4 packet from `buffer`.
fn packet(buffer: &mut Vec<u8>) -> Option<Vec<u8>> {
    let len = match *buffer.first()? {
        4 => 3 + *buffer.get(2)? as usize,
        2 => 5 + u16::from_le_bytes([*buffer.get(3)?, *buffer.get(4)?]) as usize,
        _ => {
            buffer.clear();
            return None;
        }
    };
    (buffer.len() >= len).then(|| buffer.drain(..len).collect())
}

fn main(_: &'static str) -> i32 {
    match run() {
        Ok(()) => 0,
        Err(e) => {
            println!("bluetooth: {e}");
            1
        }
    }
}

fn run() -> rosp_rt::Result<()> {
    let mut wire = Socket::connect(0x0A00_0202, 18100)?;
    let mut address = [0; 6];
    rosp_rt::random(&mut address)?;
    let (mut host, mut buffer) = (Host::new(address), Vec::new());
    let (mut found, mut beats) = (false, 0);
    let (mut battery, mut long, mut note) = (0, 0, 0);
    loop {
        while let Some(out) = host.transmit() {
            wire.send_all(&out)?;
        }
        let part = wire.receive()?;
        if part.is_empty() {
            return Err(rosp_rt::abi::Error::Gone);
        }
        buffer.extend(part);
        while let Some(packet) = packet(&mut buffer) {
            for event in host.receive(&packet) {
                match event {
                    Event::Ready { address } => {
                        println!("bluetooth: controller {address:?} ready, scanning");
                        host.scan(true);
                    }
                    Event::Advertisement {
                        address,
                        name,
                        services,
                        rssi,
                        ..
                    } if !found => {
                        println!("bluetooth: found {address:?} {name:?} {services:?} {rssi} dBm");
                        if name.as_deref() == Some("ROSP-HR") {
                            found = true;
                            host.scan(false);
                            host.connect(address);
                        }
                    }
                    Event::Connected { link, address, .. } => {
                        println!("bluetooth: connected to {address:?}");
                        host.discover(link);
                    }
                    Event::Discovered { link, services } => {
                        for s in &services {
                            println!("bluetooth: service {:?}", s.uuid);
                            for c in &s.characteristics {
                                println!("bluetooth:   {:?} handle {}", c.uuid, c.value);
                                match c.uuid {
                                    LONG => long = c.value,
                                    NOTE => note = c.value,
                                    u if u.as_short() == Some(0x2A19) => battery = c.value,
                                    u if u.as_short() == Some(0x2A37) => host.subscribe(link, c),
                                    _ => {}
                                }
                            }
                        }
                        host.read(link, battery);
                        host.read(link, long);
                        host.write(link, note, b"hello from ROSP");
                    }
                    Event::Value { handle, data, .. } if handle == battery => {
                        println!("bluetooth: battery {data:?}%");
                    }
                    Event::Value { data, .. } => {
                        let intact = data.iter().enumerate().all(|(i, b)| *b == i as u8);
                        println!(
                            "bluetooth: long value {} bytes, intact: {intact}",
                            data.len()
                        );
                    }
                    Event::Notification { link, data, .. } => {
                        beats += 1;
                        println!("bluetooth: heart rate {:?}", data.get(1));
                        if beats == 5 {
                            host.disconnect(link);
                        }
                    }
                    Event::Disconnected { reason, .. } => {
                        println!("bluetooth: disconnected, reason {reason:#x}");
                        return Ok(());
                    }
                    Event::Advertisement { .. } | Event::Written { .. } => {}
                    other => println!("bluetooth: unexpected {other:?}"),
                }
            }
        }
    }
}
