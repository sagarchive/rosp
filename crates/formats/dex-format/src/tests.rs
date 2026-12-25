use super::*;
use alloc::{string::ToString, vec};

const FIXTURE: &[u8] = include_bytes!("../../../../tests/fixtures/classes.dex");

fn seal(buf: &mut [u8], at: usize) {
    let sig = sha1_signature(&buf[at..], buf.len() - at).unwrap();
    buf[at + OFF_SIGNATURE..at + OFF_SIGNATURE + 20].copy_from_slice(&sig);
    let sum = adler32(&buf[at + 0x0C..]);
    buf[at + OFF_CHECKSUM..at + OFF_CHECKSUM + 4].copy_from_slice(&sum.to_le_bytes());
}

fn put32(buf: &mut [u8], off: usize, v: u32) {
    buf[off..off + 4].copy_from_slice(&v.to_le_bytes());
}

fn empty_dex() -> Vec<u8> {
    let mut buf = vec![0u8; HEADER_SIZE_V3X];
    buf[0..8].copy_from_slice(DEX_MAGIC_038);
    put32(&mut buf, OFF_FILE_SIZE, HEADER_SIZE_V3X as u32);
    put32(&mut buf, OFF_HEADER_SIZE, HEADER_SIZE_V3X as u32);
    put32(&mut buf, OFF_ENDIAN_TAG, 0x12345678);
    seal(&mut buf, 0);
    buf
}

#[test]
fn parses_empty_dex() {
    let archive = DexArchive::parse(&empty_dex()).unwrap();
    assert_eq!(archive.files.len(), 1);
    assert!(archive.files[0].classes.is_empty());
}

/// Names come from a real `dx` output, so table strides must match the format.
#[test]
fn resolves_real_dex_names() {
    let archive = DexArchive::parse(FIXTURE).unwrap();
    let dex = &archive.files[0];
    let methods: Vec<_> = dex
        .methods
        .iter()
        .enumerate()
        .map(|(i, m)| {
            let class = dex.type_at(m.class_idx as usize).unwrap();
            (class, dex.method_name(i).unwrap())
        })
        .collect();
    assert_eq!(
        methods,
        [
            ("LHelloWorld;", "<init>"),
            ("LHelloWorld;", "add"),
            ("LHelloWorld;", "getMessage"),
            ("LHelloWorld;", "main"),
            ("Ljava/io/PrintStream;", "println"),
            ("Ljava/lang/Object;", "<init>"),
        ]
    );
    assert_eq!(dex.field_name(0).unwrap(), "out");
    let data = &dex.class_data[0];
    let names = |list: &[EncodedMethod]| -> Vec<String> {
        list.iter()
            .map(|m| dex.method_name(m.method_idx as usize).unwrap().to_string())
            .collect()
    };
    assert_eq!(names(&data.direct_methods), ["<init>", "add", "main"]);
    assert_eq!(names(&data.virtual_methods), ["getMessage"]);
    let add = &dex.protos[dex.methods[1].proto_idx as usize];
    assert_eq!(add.parameters.len(), 2);
    assert_eq!(dex.type_at(add.parameters[0] as usize).unwrap(), "I");
}

#[test]
fn rejects_bad_magic() {
    let mut buf = empty_dex();
    buf[0] = b'X';
    let err = DexArchive::parse(&buf).unwrap_err();
    assert!(matches!(err, RospError::BadMagic { .. }), "{err:?}");
}

#[test]
fn rejects_truncated_header() {
    let err = DexArchive::parse(&empty_dex()[..0x40]).unwrap_err();
    assert!(matches!(err, RospError::Truncated { .. }), "{err:?}");
}

#[test]
fn rejects_bad_endian_tag() {
    let mut buf = empty_dex();
    put32(&mut buf, OFF_ENDIAN_TAG, 0xEDFE_EDFE);
    let err = DexArchive::parse(&buf).unwrap_err();
    assert!(
        matches!(
            err,
            RospError::Invalid {
                field: "endian_tag",
                ..
            }
        ),
        "{err:?}"
    );
}

#[test]
fn rejects_any_flipped_byte() {
    for i in 0x20..FIXTURE.len() {
        let mut buf = FIXTURE.to_vec();
        buf[i] ^= 0x10;
        assert!(DexArchive::parse(&buf).is_err(), "byte {i:#x}");
    }
}

/// Re-seals the checksums after corruption, so the structural checks are what
/// must hold. The assertion is that nothing panics or over-allocates.
#[test]
fn corrupted_but_resealed_never_panics() {
    let mut seed = 0x2545_F491u32;
    for _ in 0..20_000 {
        let mut buf = FIXTURE.to_vec();
        for _ in 0..3 {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            let at = 0x20 + (seed as usize >> 8) % (buf.len() - 0x20);
            buf[at] = seed as u8;
        }
        seal(&mut buf, 0);
        let _ = DexArchive::parse(&buf);
    }
}

#[test]
fn huge_table_count_is_rejected_before_allocating() {
    let mut buf = empty_dex();
    put32(&mut buf, OFF_METHOD_IDS_SIZE, u32::MAX);
    seal(&mut buf, 0);
    assert!(DexArchive::parse(&buf).is_err());
}

#[test]
fn out_of_bounds_id_rejected() {
    let mut buf = empty_dex();
    buf.resize(0x78, 0);
    put32(&mut buf, OFF_FILE_SIZE, 0x78);
    put32(&mut buf, OFF_TYPE_IDS_SIZE, 1);
    put32(&mut buf, OFF_TYPE_IDS_OFF, 0x74);
    seal(&mut buf, 0);
    let err = DexArchive::parse(&buf).unwrap_err();
    assert!(matches!(err, RospError::OutOfBounds { .. }), "{err:?}");
}

#[test]
fn parses_041_container_with_two_files() {
    let one = HEADER_SIZE_V041;
    let mut buf = vec![0u8; one * 2];
    for at in [0, one] {
        buf[at..at + 8].copy_from_slice(DEX_MAGIC_041);
        put32(&mut buf, at + OFF_FILE_SIZE, one as u32);
        put32(&mut buf, at + OFF_HEADER_SIZE, one as u32);
        put32(&mut buf, at + OFF_ENDIAN_TAG, 0x12345678);
        put32(&mut buf, at + OFF_CONTAINER_SIZE, 2 * one as u32);
        put32(&mut buf, at + OFF_HEADER_OFFSET, at as u32);
    }
    seal(&mut buf[..one], 0);
    seal(&mut buf, one);
    assert_eq!(DexArchive::parse(&buf).unwrap().files.len(), 2);
}

#[test]
fn uleb128_round_trip() {
    let cases: &[(u32, &[u8])] = &[
        (0, &[0x00]),
        (127, &[0x7F]),
        (128, &[0x80, 0x01]),
        (300, &[0xAC, 0x02]),
        (16_384, &[0x80, 0x80, 0x01]),
        (0xFFFF_FFFF, &[0xFF, 0xFF, 0xFF, 0xFF, 0x0F]),
    ];
    for (value, bytes) in cases {
        assert_eq!(
            Rdr::new(bytes).uleb128_at(0).unwrap(),
            (*value, bytes.len())
        );
    }
}

#[test]
fn sleb128_round_trip() {
    let cases: &[(i32, &[u8])] = &[
        (0, &[0x00]),
        (-1, &[0x7F]),
        (127, &[0xFF, 0x00]),
        (-128, &[0x80, 0x7F]),
        (-32768, &[0x80, 0x80, 0x7E]),
        (i32::MIN, &[0x80, 0x80, 0x80, 0x80, 0x78]),
    ];
    for (value, bytes) in cases {
        assert_eq!(
            Rdr::new(bytes).sleb128_at(0).unwrap(),
            (*value, bytes.len())
        );
    }
}

#[test]
fn mutf8() {
    assert_eq!(decode_mutf8(b"ab", 2).unwrap(), "ab");
    assert_eq!(decode_mutf8(&[0xC0, 0x80], 1).unwrap(), "\0");
    let crab = [0xED, 0xA0, 0xBE, 0xED, 0xB6, 0x80];
    assert_eq!(decode_mutf8(&crab, 2).unwrap(), "\u{1F980}");
    for bad in [&[0x00][..], &[0xC0], &[0xF0, 0x9F, 0xA6, 0x80]] {
        assert!(decode_mutf8(bad, 1).is_err(), "{bad:?}");
    }
}
