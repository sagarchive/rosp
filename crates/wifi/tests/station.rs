//! Station behaviour against a simulated access point. That the protocol is
//! right, not just self-consistent, is checked by the published vectors in
//! `crypto.rs` and by aircrack-ng in `tests/radio/wifi.sh`.

mod common;

use common::*;
use rosp_wifi::frame::{Header, beacon, kind};
use rosp_wifi::{Error, Event, Security, Station};

fn connected() -> Air {
    let mut air = Air::new(AccessPoint::new(PASSPHRASE));
    air.connect();
    assert_eq!(air.events, [Event::Connected]);
    assert!(air.ap.connected && air.station.is_connected());
    air.events.clear();
    air
}

#[test]
fn joins_and_exchanges_data() {
    let mut air = connected();
    let frame = air.station.protect(&Air::ethernet(b"ping")).unwrap();
    assert!(
        !frame.windows(4).any(|w| w == b"ping"),
        "encrypted on the air"
    );
    air.to_ap(frame);
    assert_eq!(air.ap.inbox, [b"ping"]);

    for group in [false, true] {
        let frame = air.ap.data(b"pong", group);
        air.to_station(frame);
        let Some(Event::Data(ethernet)) = air.events.pop() else {
            panic!("no data");
        };
        assert_eq!(&ethernet[12..], b"\x08\0pong");
    }
}

#[test]
fn wrong_passphrase_never_connects() {
    let mut air = Air::new(AccessPoint::new("something else"));
    air.connect();
    assert!(air.events.is_empty() && !air.station.is_connected());
    assert_eq!(
        air.station.protect(&Air::ethernet(b"x")),
        Err(Error::NotConnected)
    );
}

/// When message 4 is lost the access point repeats message 3. The station must
/// answer, but resetting its packet number would be the KRACK flaw. The access
/// point asserts that no number repeats.
#[test]
fn repeated_message_3_is_answered_without_reinstalling_the_key() {
    let mut air = connected();
    for i in 0..3 {
        let frame = air.station.protect(&Air::ethernet(b"data")).unwrap();
        air.to_ap(frame);
        assert_eq!(air.ap.last_pn, i + 1);
        air.ap.connected = false;
        let repeat = air.ap.message_3();
        air.to_station(repeat.clone());
        assert!(air.ap.connected, "message 4 was sent again");
        air.ap.connected = false;
        air.to_station(repeat); // an attacker's copy of an old one
        assert!(!air.ap.connected);
    }
    assert!(air.events.is_empty());
}

#[test]
fn replayed_and_altered_data_is_dropped() {
    let mut air = connected();
    let frame = air.ap.data(b"once", false);
    air.to_station(frame.clone());
    assert_eq!(air.events.len(), 1);
    air.to_station(frame.clone());
    let mut altered = air.ap.data(b"twice", false);
    let last = altered.len() - 1;
    altered[last] ^= 1;
    air.to_station(altered);
    assert_eq!(air.events.len(), 1);
    // Unencrypted data is refused once connected.
    let clear = [
        &Header::new(kind::DATA, 2, STA, AP, AP, 0).raw[..],
        b"\xAA\xAA\x03\0\0\0\x08\0hi",
    ]
    .concat();
    air.to_station(clear);
    assert_eq!(air.events.len(), 1);
}

/// The beacon is not authenticated; the handshake exposes one that lied.
#[test]
fn forged_beacon_is_detected() {
    let mut air = Air::new(AccessPoint::new(PASSPHRASE));
    let honest = air.ap.rsn.clone();
    // The forgery hides that the network also offers SAE.
    air.ap.rsn = honest.clone();
    let frame = air.ap.beacon();
    let network = beacon(&frame).unwrap();
    let mut real = honest;
    real[14] = 2;
    real.splice(20..20, [0, 0x0F, 0xAC, 8]);
    real[1] += 4;
    air.ap.rsn = real;
    let auth = air.station.join(&network, PASSPHRASE, [1; 32]).unwrap();
    for frame in air.to_ap(auth) {
        air.to_station(frame);
    }
    assert_eq!(
        air.events,
        [Event::HandshakeFailed("security differs from the beacon")]
    );
    assert!(!air.station.is_connected());
}

#[test]
fn refuses_insecure_networks() {
    let mut ap = AccessPoint::new(PASSPHRASE);
    let mut station = Station::new(STA);
    let mut check = |ap: &AccessPoint, want| {
        let network = beacon(&ap.beacon()).unwrap();
        assert_eq!(network.security, want);
        assert_eq!(
            station.join(&network, PASSPHRASE, [0; 32]),
            Err(Error::Security)
        );
    };
    ap.rsn = vec![]; // privacy bit without RSN: WEP
    check(&ap, Security::Unsupported);
    ap.rsn = rosp_wifi::frame::RSN.to_vec();
    ap.rsn[13] = 2; // TKIP
    check(&ap, Security::Unsupported);
    ap.rsn = rosp_wifi::frame::RSN.to_vec();
    let network = beacon(&ap.beacon()).unwrap();
    assert_eq!((network.name().as_str(), network.channel), ("rosp-test", 6));
    assert_eq!(
        station.join(&network, "short", [0; 32]),
        Err(Error::Passphrase)
    );
}

#[test]
fn deauthentication_ends_the_session() {
    let mut air = connected();
    let bye = [
        &Header::new(kind::DEAUTHENTICATE, 0, STA, AP, AP, 0).raw[..],
        &[3, 0],
    ]
    .concat();
    air.to_station(bye);
    assert_eq!(air.events, [Event::Disconnected(3)]);
    assert!(!air.station.is_connected());
}

#[test]
fn garbage_never_panics() {
    let air = connected();
    let mut joining = Station::new(STA);
    let network = beacon(&air.capture[0]).unwrap();
    joining.join(&network, PASSPHRASE, [0x53; 32]).unwrap();
    let mut seed = 0xBEEF_u32;
    let mut rand = || {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        seed as usize
    };
    for _ in 0..20_000 {
        let mut frame = air.capture[rand() % air.capture.len()].clone();
        for _ in 0..1 + rand() % 3 {
            let at = rand() % frame.len();
            frame[at] = rand() as u8;
        }
        frame.truncate(rand() % (frame.len() * 4));
        let mut station = joining.clone();
        for f in [&air.capture[2], &air.capture[4], &frame, &frame] {
            station.receive(f);
        }
    }
}

/// Write a session as a capture file, for `tests/radio/wifi.sh`.
#[test]
fn write_capture() {
    let mut air = connected();
    for i in 0..5u8 {
        let mut packet = vec![
            0x45, 0, 0, 40, 0, i, 0, 0, 64, 17, 0, 0, 10, 0, 0, 2, 10, 0, 0, 1,
        ];
        packet.extend(format!("station payload {i}...").bytes().take(20));
        let frame = air.station.protect(&Air::ethernet(&packet)).unwrap();
        air.to_ap(frame);
    }
    let mut pcap = Vec::new();
    for v in [0xA1B2_C3D4u32, 0x0004_0002, 0, 0, 65535, 105] {
        pcap.extend(v.to_le_bytes());
    }
    for (i, frame) in air.capture.iter().enumerate() {
        for v in [
            1_700_000_000,
            i as u32 * 1000,
            frame.len() as u32,
            frame.len() as u32,
        ] {
            pcap.extend(v.to_le_bytes());
        }
        pcap.extend(frame);
    }
    let path = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("wpa2.pcap");
    std::fs::write(path, pcap).unwrap();
}
