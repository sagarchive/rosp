//! Protocol tests against hand-written packets. Interoperability with another
//! implementation is covered by `tests/radio/bluetooth.py`.

use rosp_bluetooth::{Event, Host, Role, Uuid};

fn hex(s: &str) -> Vec<u8> {
    s.split_whitespace()
        .map(|b| u8::from_str_radix(b, 16).unwrap())
        .collect()
}

/// A host connected on link 0x40, with the MTU exchange done.
fn connected() -> Host {
    let mut host = Host::new([1, 2, 3, 4, 5, 6]);
    assert_eq!(host.transmit().unwrap(), hex("01 03 0C 00"));
    assert_eq!(host.transmit(), None, "one command at a time");
    host.receive(&hex("04 0E 04 05 03 0C 00"));
    while host.transmit().is_some() {}
    host.receive(&hex("04 0E 07 05 02 20 00 FB 00 08"));
    let events = host.receive(&hex("04 0E 04 05 05 20 00"));
    assert!(
        matches!(&events[..], [Event::Ready { address }] if address.bytes == [0xC1, 2, 3, 4, 5, 6])
    );
    let events = host.receive(&hex(
        "04 3E 13 01 00 40 00 00 01 66 55 44 33 22 C1 18 00 00 00 F4 01 00",
    ));
    let [
        Event::Connected {
            link,
            address,
            role,
        },
    ] = &events[..]
    else {
        panic!("{events:?}");
    };
    assert_eq!((*link, *role, address.random), (0x40, Role::Central, true));
    assert_eq!(
        host.transmit().unwrap(),
        hex("02 40 00 07 00 03 00 04 00 02 F7 00")
    );
    host.receive(&hex("02 40 20 07 00 03 00 04 00 03 F7 00"));
    host
}

#[test]
fn parses_an_advertisement() {
    let events = Host::new([1, 2, 3, 4, 5, 6]).receive(&hex(
        "04 3E 17 02 01 00 01 66 55 44 33 22 C1 0B 02 01 06 03 03 0D 18 03 09 48 52 C8",
    ));
    let [
        Event::Advertisement {
            name,
            services,
            rssi,
            connectable,
            ..
        },
    ] = &events[..]
    else {
        panic!("{events:?}");
    };
    assert_eq!(name.as_deref(), Some("HR"));
    assert_eq!(
        (services[0], *rssi, *connectable),
        (Uuid::short(0x180D), -56, true)
    );
}

#[test]
fn uses_extended_commands_when_available() {
    let mut host = Host::new([1, 2, 3, 4, 5, 6]);
    host.receive(&hex("04 0E 0C 05 03 20 00 00 10 00 00 00 00 00 00"));
    host.scan(true);
    let mut sent = Vec::new();
    while let Some(packet) = host.transmit() {
        sent.push(u16::from_le_bytes([packet[1], packet[2]]));
        host.receive(&hex("04 0E 04 01 00 00 00")); // grant a credit
    }
    assert!(sent.ends_with(&[0x2041, 0x2042]), "{sent:x?}");
    let events = host.receive(&hex(
        "04 3E 1F 0D 01 01 00 01 66 55 44 33 22 C1 01 01 00 00 CE 00 00 00 00 00 00 00 00 00 05 04 09 41 42 43",
    ));
    let [Event::Advertisement { name, rssi, .. }] = &events[..] else {
        panic!("{events:?}");
    };
    assert_eq!((name.as_deref(), *rssi), (Some("ABC"), -50));
}

#[test]
fn reassembles_fragments_and_answers_indications() {
    let mut host = connected();
    assert!(
        host.receive(&hex("02 40 20 06 00 07 00 04 00 1D 03"))
            .is_empty()
    );
    let events = host.receive(&hex("02 40 10 05 00 00 AA BB CC DD"));
    let data = vec![0xAA, 0xBB, 0xCC, 0xDD];
    assert_eq!(
        events,
        [Event::Notification {
            link: 0x40,
            handle: 3,
            data
        }]
    );
    assert_eq!(
        host.transmit().unwrap(),
        hex("02 40 00 05 00 01 00 04 00 1E")
    );
}

#[test]
fn hostile_service_list_terminates() {
    let mut host = connected();
    host.discover(0x40);
    host.transmit().unwrap();
    // Services whose handles go backwards would restart discovery forever.
    let events = host.receive(&hex(
        "02 40 20 12 00 0E 00 04 00 11 06 05 00 09 00 0F 18 01 00 02 00 0F 18",
    ));
    assert!(events.is_empty());
    assert_eq!(
        host.transmit().unwrap()[9],
        0x08,
        "moves on to characteristics"
    );
}

#[test]
fn pairing_and_signalling_are_refused() {
    let mut host = connected();
    host.receive(&hex("02 40 20 0B 00 07 00 06 00 01 03 00 01 10 07 07"));
    assert_eq!(
        host.transmit().unwrap(),
        hex("02 40 00 06 00 02 00 06 00 05 05")
    );
    host.receive(&hex(
        "02 40 20 10 00 0C 00 05 00 12 09 08 00 18 00 28 00 00 00 2A 00",
    ));
    assert_eq!(
        host.transmit().unwrap(),
        hex("02 40 00 0A 00 06 00 05 00 01 09 02 00 00 00")
    );
}

#[test]
fn garbage_never_panics() {
    let mut seed = 0xACE1_u32;
    let mut rand = || {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        seed
    };
    for _ in 0..500 {
        let mut host = connected();
        host.discover(0x40);
        for _ in 0..100 {
            let mut packet = match rand() % 3 {
                0 => vec![4, [0x0E, 0x0F, 0x05, 0x13, 0x3E][rand() as usize % 5], 0],
                _ => vec![2, 0x40, 0x20, 0, 0, 0, 0, 4 + (rand() % 3) as u8, 0],
            };
            let n = rand() as usize % 40;
            packet.extend((0..n).map(|_| rand() as u8));
            // Lengths that match, so parsing gets past the headers.
            if packet[0] == 4 {
                packet[2] = n as u8;
            } else {
                (packet[3], packet[5]) = (n as u8 + 4, n as u8);
            }
            host.receive(&packet);
            while host.transmit().is_some() {}
        }
    }
}
