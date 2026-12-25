//! Pack a kernel and a file into an Android boot image (header version 0).
//!
//! Usage: `mkbootimg <kernel> <ramdisk> <command line> <output>`.

use std::{env, fs, process::exit};

const PAGE: usize = 2048;

fn boot_image(kernel: &[u8], ramdisk: &[u8], command: &str) -> Option<Vec<u8>> {
    let size = |data: &[u8]| u32::try_from(data.len()).ok();
    // Where to load the parts. Bootloaders for phones with RAM elsewhere
    // choose for themselves.
    let (at_kernel, at_ramdisk, at_tags) = (0x8008_0000, 0x8200_0000, 0x81e0_0000);
    let mut out = b"ANDROID!".to_vec();
    for v in [size(kernel)?, at_kernel, size(ramdisk)?, at_ramdisk] {
        out.extend(v.to_le_bytes());
    }
    // No second stage; header version 0; no Android version.
    for v in [0, 0, at_tags, PAGE as u32, 0, 0] {
        out.extend(v.to_le_bytes());
    }
    out.extend(b"rosp");
    out.resize(64, 0);
    if command.len() >= 512 {
        return None;
    }
    out.extend(command.as_bytes());
    for part in [kernel, ramdisk] {
        out.resize(out.len().next_multiple_of(PAGE), 0);
        out.extend(part);
    }
    out.resize(out.len().next_multiple_of(PAGE), 0);
    Some(out)
}

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    let [kernel, ramdisk, command, output] = &args[..] else {
        eprintln!("usage: mkbootimg <kernel> <ramdisk> <command line> <output>");
        exit(2);
    };
    let read = |path: &String| fs::read(path).map_err(|e| format!("{path}: {e}"));
    let done = read(kernel)
        .and_then(|k| Ok((k, read(ramdisk)?)))
        .and_then(|(k, r)| boot_image(&k, &r, command).ok_or("parts too large".into()))
        .and_then(|image| fs::write(output, image).map_err(|e| format!("{output}: {e}")));
    if let Err(e) = done {
        eprintln!("mkbootimg: {e}");
        exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lays_out_header_and_parts() {
        let image = boot_image(&[1; 3000], &[2; 10], "quiet").unwrap();
        assert_eq!(image.len(), PAGE * 4);
        let word = |at: usize| u32::from_le_bytes(image[at..at + 4].try_into().unwrap());
        assert_eq!((word(8), word(16), word(24)), (3000, 10, 0));
        assert_eq!((word(32), word(36)), (0x81e0_0000, 2048));
        assert_eq!(&image[64..70], b"quiet\0");
        assert_eq!((image[2047], image[2048], image[2048 + 3000]), (0, 1, 0));
        assert_eq!((image[PAGE * 3], image[PAGE * 3 + 10]), (2, 0));
        assert!(boot_image(&[], &[], &"x".repeat(512)).is_none());
    }
}
