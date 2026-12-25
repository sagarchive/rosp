//! Build a ROSP system disk: one header sector, then an uncompressed ZIP.
//!
//! Usage: `mkimage <kernel> <sealed kernel> <output> <name>=<file>...`. Writes a
//! copy of the kernel that will run only this image.

use rosp_apk_format::{sign::sha256, zip::crc32};
use std::{env, fs, process::exit};

const SECTOR: usize = 512;
const MARKER: &[u8] = b"ROSP-SEAL-SHA256";

/// ZIP with stored entries, in the order given and with no timestamps, so the
/// same inputs always give the same image.
fn zip(files: &[(String, Vec<u8>)]) -> Vec<u8> {
    let (mut out, mut directory) = (Vec::new(), Vec::new());
    for (name, data) in files {
        let mut common = Vec::new();
        for v in [20u16, 0, 0, 0, 0x21] {
            common.extend(v.to_le_bytes()); // version, flags, method, time, date
        }
        for v in [
            crc32(data),
            data.len() as u32,
            data.len() as u32,
            name.len() as u32,
        ] {
            common.extend(v.to_le_bytes()); // the last also sets extra length 0
        }
        directory.extend(b"PK\x01\x02\x14\x00");
        directory.extend(&common);
        directory.extend([0; 10]); // comment length, disk, attributes
        directory.extend((out.len() as u32).to_le_bytes());
        directory.extend(name.as_bytes());
        out.extend(b"PK\x03\x04");
        out.extend(&common);
        out.extend(name.as_bytes());
        out.extend(data);
    }
    let start = out.len() as u32;
    out.extend(&directory);
    out.extend(b"PK\x05\x06\0\0\0\0");
    out.extend((files.len() as u16).to_le_bytes());
    out.extend((files.len() as u16).to_le_bytes());
    out.extend((directory.len() as u32).to_le_bytes());
    out.extend(start.to_le_bytes());
    out.extend([0; 2]);
    out
}

fn main() {
    let mut args = env::args().skip(1);
    let (Some(kernel), Some(sealed), Some(output)) = (args.next(), args.next(), args.next()) else {
        eprintln!("usage: mkimage <kernel> <sealed kernel> <output> <name>=<file>...");
        exit(2);
    };
    let files: Vec<(String, Vec<u8>)> = args
        .map(|arg| {
            let read = arg
                .split_once('=')
                .map(|(name, path)| (name, fs::read(path)));
            match read {
                Some((name, Ok(data))) => (name.to_string(), data),
                _ => {
                    eprintln!("mkimage: cannot read {arg:?}");
                    exit(1);
                }
            }
        })
        .collect();
    let zip = zip(&files);
    let hash = sha256(&zip);
    let mut disk = b"ROSPIMG1".to_vec();
    disk.extend((zip.len() as u64).to_le_bytes());
    disk.resize(SECTOR, 0);
    disk.extend(&zip);
    disk.resize(disk.len().next_multiple_of(SECTOR), 0);
    let done = fs::read(&kernel)
        .map_err(|e| e.to_string())
        .and_then(|k| seal(k, &hash).ok_or("no seal in the kernel".into()))
        .and_then(|k| fs::write(&sealed, k).map_err(|e| e.to_string()))
        .and_then(|()| fs::write(&output, disk).map_err(|e| e.to_string()));
    if let Err(e) = done {
        eprintln!("mkimage: {e}");
        exit(1);
    }
    let hex: String = hash.iter().map(|b| format!("{b:02x}")).collect();
    println!("{hex}");
}

/// Write the image hash after the kernel's marker, which must occur once.
fn seal(mut kernel: Vec<u8>, hash: &[u8; 32]) -> Option<Vec<u8>> {
    let mut found = kernel
        .windows(MARKER.len())
        .enumerate()
        .filter(|(_, w)| *w == MARKER)
        .map(|(at, _)| at + MARKER.len());
    let (Some(at), None) = (found.next(), found.next()) else {
        return None;
    };
    kernel.get_mut(at..at + 32)?.copy_from_slice(hash);
    Some(kernel)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seals_exactly_one_marker() {
        let kernel = [&b"code"[..], MARKER, &[0; 32], b"rest"].concat();
        let sealed = seal(kernel.clone(), &[7; 32]).unwrap();
        assert_eq!(sealed, [&b"code"[..], MARKER, &[7; 32], b"rest"].concat());
        assert_eq!(seal([&kernel[..], &kernel].concat(), &[7; 32]), None);
        assert_eq!(seal(b"nothing".to_vec(), &[7; 32]), None);
    }

    use rosp_apk_format::zip::Zip;

    #[test]
    fn output_is_a_valid_zip() {
        let files = [
            ("a/b".to_string(), b"hello".to_vec()),
            ("c".to_string(), vec![]),
        ];
        let data = zip(&files);
        let zip = Zip::parse(&data).unwrap();
        for (entry, (name, data)) in zip.entries.iter().zip(&files) {
            assert_eq!(&entry.name, name);
            assert_eq!(&zip.read_entry(entry).unwrap(), data);
            assert_eq!(zip.stored(entry).unwrap(), data);
        }
    }
}
