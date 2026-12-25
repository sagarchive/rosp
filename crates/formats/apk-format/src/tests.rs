use super::*;
use alloc::{string::ToString, vec};
use rosp_contracts::RospError;

const HELLO: &[u8] = include_bytes!("../../../../tests/fixtures/apps/hello.apk");
const COUNTER: &[u8] = include_bytes!("../../../../tests/fixtures/apps/counter.apk");

fn open(data: &[u8]) -> ApkFile<'_> {
    ApkFile::open(data).unwrap()
}

#[test]
fn reads_compiled_manifest_and_resources() {
    let apk = open(HELLO);
    let m = apk.manifest().unwrap().unwrap();
    assert_eq!(m.package, "org.rosp.hello");
    assert_eq!(m.label, "Hello"); // through @string/app_name
    assert_eq!((m.version_code, m.version_name.as_str()), (3, "1.2"));
    assert_eq!((m.min_sdk, m.target_sdk), (21, 23));
    assert_eq!(m.launcher.as_deref(), Some("org.rosp.hello.MainActivity"));
    assert!(m.permissions.is_empty());

    let m = open(COUNTER).manifest().unwrap().unwrap();
    assert_eq!(m.permissions, ["android.permission.INTERNET"]);
}

#[test]
fn inflates_layout_xml() {
    let apk = open(HELLO);
    let table = apk.resources().unwrap();
    let id = (0x7f000000..0x7f100000)
        .find(|&id| table.name(id) == Some("layout/main"))
        .unwrap();
    let root = apk.xml_resource(&table, id).unwrap().unwrap();
    assert_eq!(root.name, "LinearLayout");
    let text = root.children[0].attr(0x0101_014f).unwrap(); // android:text
    assert_eq!(table.deref(text).as_str(), Some("Hello from an XML layout"));
    let size = root.children[0].attr(0x0101_0095).unwrap(); // android:textSize
    assert_eq!(size.dimension_px(2.0), Some(48.0));
}

#[test]
fn loads_dex_from_apk() {
    let dex = open(HELLO).dex_files().unwrap();
    assert_eq!(dex.len(), 1);
    assert!(
        dex[0]
            .types
            .iter()
            .any(|t| t == "Lorg/rosp/hello/MainActivity;")
    );
}

#[test]
fn verifies_apksigner_output() {
    let hello = open(HELLO).verify().unwrap();
    let counter = open(COUNTER).verify().unwrap();
    assert_eq!((hello.scheme, counter.scheme), (2, 3)); // ECDSA, RSA
    assert_ne!(hello.cert_sha256, counter.cert_sha256);
}

/// No single changed byte may survive: it either breaks parsing or verification.
#[test]
fn any_modified_byte_is_rejected() {
    let mut survivors = vec![];
    for at in (0..HELLO.len()).step_by(7) {
        let mut data = HELLO.to_vec();
        data[at] ^= 0x01;
        if ApkFile::open(&data).and_then(|apk| apk.verify()).is_ok() {
            survivors.push(at);
        }
    }
    // Padding inside the signing block is outside the signature by design.
    let apk = open(HELLO);
    let block = apk.zip.central_dir - 24 - 4096..apk.zip.central_dir;
    survivors.retain(|at| !block.contains(at));
    assert!(survivors.is_empty(), "{survivors:?}");
}

#[test]
fn unsigned_apk_is_rejected() {
    let data = include_bytes!("../../../../tests/fixtures/test.apk");
    let apk = open(data);
    assert_eq!(apk.dex_files().unwrap().len(), 1);
    let err = apk.verify().unwrap_err();
    assert!(
        matches!(
            err,
            RospError::Invalid {
                field: "apk_signature",
                ..
            }
        ),
        "{err:?}"
    );
}

/// Swap in another app's signing block: a valid signature, but not over this file.
#[test]
fn transplanted_signature_is_rejected() {
    let (a, b) = (open(HELLO), open(COUNTER));
    let block = |apk: &ApkFile| {
        let end = apk.zip.central_dir;
        let size = bytes::u64_at(apk.data, end - 24).unwrap() as usize + 8;
        end - size..end
    };
    let (ra, rb) = (block(&a), block(&b));
    let mut data = HELLO[..ra.start].to_vec();
    data.extend(&COUNTER[rb.clone()]);
    data.extend(&HELLO[ra.end..]);
    let cd = (ra.start + rb.len()) as u32;
    let eocd = data.len() - 22;
    data[eocd + 16..eocd + 20].copy_from_slice(&cd.to_le_bytes());
    let apk = open(&data);
    assert!(apk.dex_files().is_ok());
    let err = apk.verify().unwrap_err().to_string();
    assert!(err.contains("changed after signing"), "{err}");
}

#[test]
fn corrupted_input_never_panics() {
    let mut seed = 0x9E37_79B9u32;
    for _ in 0..4000 {
        let mut data = HELLO.to_vec();
        for _ in 0..4 {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            let at = seed as usize % data.len();
            data[at] = (seed >> 24) as u8;
        }
        if let Ok(apk) = ApkFile::open(&data) {
            let _ = (apk.verify(), apk.manifest(), apk.dex_files());
        }
        // Resource parsers behind the CRC check, hit directly.
        for name in ["AndroidManifest.xml", "resources.arsc"] {
            let mut raw = open(HELLO).zip.read(name).unwrap().unwrap();
            let at = seed as usize % raw.len();
            raw[at] = (seed >> 16) as u8;
            let _ = (res::parse_xml(&raw), ResourceTable::parse(&raw));
        }
    }
}
