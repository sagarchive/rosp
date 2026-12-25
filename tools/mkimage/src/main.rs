//! Build a ROSP system disk: one header sector, then an uncompressed ZIP.
//!
//! Usage: `mkimage <output> <name>=<file>...`. Prints the SHA-256 of the ZIP,
//! which the kernel is built to expect.

use rosp_apk_format::{sign::sha256, zip::crc32};
use std::{env, fs, process::exit};

const SECTOR: usize = 512;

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
    let Some(output) = args.next() else {
        eprintln!("usage: mkimage <output> <name>=<file>...");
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
    let mut disk = b"ROSPIMG1".to_vec();
    disk.extend((zip.len() as u64).to_le_bytes());
    disk.resize(SECTOR, 0);
    disk.extend(&zip);
    disk.resize(disk.len().next_multiple_of(SECTOR), 0);
    if let Err(e) = fs::write(&output, disk) {
        eprintln!("mkimage: {output}: {e}");
        exit(1);
    }
    let hex: String = sha256(&zip).iter().map(|b| format!("{b:02x}")).collect();
    println!("{hex}");
}

#[cfg(test)]
mod tests {
    use super::*;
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
