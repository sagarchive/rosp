//! Make Android boot images.
//!
//!     mkbootimg <kernel> <ramdisk> <command line> <output>
//!     mkbootimg repack <stock image> <kernel> <ramdisk> <output> [arguments]
//!
//! The first form makes a plain image (header version 0). The second takes the
//! boot or recovery image a phone came with and replaces only the kernel and
//! the ramdisk. Everything its bootloader expects stays as it was: format, load
//! addresses, command line and hardware description.

use rosp_apk_format::zip::crc32;
use std::{env, fs, process::exit};

const PAGE: usize = 2048;
const TREE: [u8; 4] = [0xD0, 0x0D, 0xFE, 0xED];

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

/// Wrap data as gzip, without compressing it.
fn gzip(data: &[u8]) -> Vec<u8> {
    let mut out = vec![0x1F, 0x8B, 8, 0, 0, 0, 0, 0, 0, 0xFF];
    let mut chunks = data.chunks(0xFFFF).peekable();
    while let Some(chunk) = chunks.next() {
        out.push(chunks.peek().is_none() as u8);
        out.extend((chunk.len() as u16).to_le_bytes());
        out.extend((!(chunk.len() as u16)).to_le_bytes());
        out.extend(chunk);
    }
    out.extend(crc32(data).to_le_bytes());
    out.extend((data.len() as u32).to_le_bytes());
    out
}

/// Device trees that follow a kernel in the same part, up to its end.
fn appended_trees(kernel: &[u8]) -> &[u8] {
    let fits = |at: &usize| {
        let mut at = *at;
        while at < kernel.len() {
            let Some(size) = kernel.get(at + 4..at + 8) else {
                return false;
            };
            let size = u32::from_be_bytes([size[0], size[1], size[2], size[3]]) as usize;
            if kernel[at..at + 4] != TREE || size < 40 {
                return false;
            }
            at += size;
        }
        at == kernel.len()
    };
    let starts = kernel.windows(4).enumerate().filter(|(_, w)| *w == TREE);
    let first = starts.map(|(at, _)| at).find(fits);
    first.map_or(&[], |at| &kernel[at..])
}

fn repack(stock: &[u8], kernel: &[u8], ramdisk: &[u8], arguments: &str) -> Result<Vec<u8>, String> {
    let word = |at: usize| -> Result<usize, String> {
        let bytes = stock.get(at..at + 4).ok_or("stock image is cut short")?;
        Ok(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as usize)
    };
    if !stock.starts_with(b"ANDROID!") {
        return Err("the stock image is not an Android boot image".into());
    }
    let version = word(40)?;
    let modern = matches!(version, 3 | 4);
    let page = if modern { 4096 } else { word(36)? };
    if !page.is_power_of_two() || !(2048..=65536).contains(&page) {
        return Err(format!("unlikely page size {page}"));
    }
    // Where each part's size is, in the order the parts follow each other.
    let sizes: &[usize] = match version {
        0 => &[8, 16, 24],
        1 => &[8, 16, 24, 1632],
        2 => &[8, 16, 24, 1632, 1648],
        3 => &[8, 12],
        4 => &[8, 12, 1580],
        // Before versions existed, some makers put a table of trees here.
        _ => &[8, 16, 24, 40],
    };
    let mut parts = Vec::new();
    let mut at = page;
    for size in sizes {
        let size = word(*size)?;
        let end = at.checked_add(size).ok_or("stock image is cut short")?;
        parts.push(
            stock
                .get(at..end)
                .ok_or("stock image is cut short")?
                .to_vec(),
        );
        at = end.next_multiple_of(page);
    }

    // Leave the kernel compressed if it was, and followed by the same trees.
    let trees = appended_trees(&parts[0]).to_vec();
    parts[0] = match parts[0].starts_with(&[0x1F, 0x8B]) {
        true => gzip(kernel),
        false => kernel.to_vec(),
    };
    parts[0].extend(trees);
    parts[1] = ramdisk.to_vec();
    if version == 4 {
        parts[2].clear(); // the signature was for the old contents
    }

    let mut out = stock[..page].to_vec();
    let (command, room) = if modern { (44, 1536) } else { (64, 512) };
    if !arguments.is_empty() {
        let field = &mut out[command..command + room];
        let used = field.iter().position(|b| *b == 0).unwrap_or(room);
        let text = format!(" {arguments}");
        if used + text.len() >= room {
            return Err("the command line has no room".into());
        }
        field[used..used + text.len()].copy_from_slice(text.as_bytes());
    }
    for (i, (part, size)) in parts.iter().zip(sizes).enumerate() {
        out.resize(out.len().next_multiple_of(page), 0);
        let length = u32::try_from(part.len()).map_err(|_| "part too large")?;
        out[*size..size + 4].copy_from_slice(&length.to_le_bytes());
        if matches!(version, 1 | 2) && i == 3 && !part.is_empty() {
            let at = out.len() as u64;
            out[1636..1644].copy_from_slice(&at.to_le_bytes());
        }
        out.extend(part);
    }
    out.resize(out.len().next_multiple_of(page), 0);
    if !modern {
        out[576..608].fill(0); // hash of the old contents
    }
    Ok(out)
}

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let read = |path: &str| fs::read(path).map_err(|e| format!("{path}: {e}"));
    let make = |stock: &str, kernel: &str, ramdisk: &str, arguments: &str| {
        repack(&read(stock)?, &read(kernel)?, &read(ramdisk)?, arguments)
    };
    let (image, output) = match args[..] {
        ["repack", stock, kernel, ramdisk, output] => (make(stock, kernel, ramdisk, ""), output),
        ["repack", stock, kernel, ramdisk, output, arguments] => {
            (make(stock, kernel, ramdisk, arguments), output)
        }
        [kernel, ramdisk, command, output] => {
            let image = read(kernel)
                .and_then(|k| Ok((k, read(ramdisk)?)))
                .and_then(|(k, r)| boot_image(&k, &r, command).ok_or("parts too large".into()));
            (image, output)
        }
        _ => {
            eprintln!(
                "usage: mkbootimg <kernel> <ramdisk> <command line> <output>\n       \
                 mkbootimg repack <stock image> <kernel> <ramdisk> <output> [arguments]"
            );
            exit(2);
        }
    };
    let done = image.and_then(|i| fs::write(output, i).map_err(|e| format!("{output}: {e}")));
    if let Err(e) = done {
        eprintln!("mkbootimg: {e}");
        exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn word(image: &[u8], at: usize) -> usize {
        u32::from_le_bytes(image[at..at + 4].try_into().unwrap()) as usize
    }

    #[test]
    fn lays_out_header_and_parts() {
        let image = boot_image(&[1; 3000], &[2; 10], "quiet").unwrap();
        assert_eq!(image.len(), PAGE * 4);
        let word = |at| word(&image, at);
        assert_eq!((word(8), word(16), word(24)), (3000, 10, 0));
        assert_eq!((word(32), word(36)), (0x81e0_0000, 2048));
        assert_eq!(&image[64..70], b"quiet\0");
        assert_eq!((image[2047], image[2048], image[2048 + 3000]), (0, 1, 0));
        assert_eq!((image[PAGE * 3], image[PAGE * 3 + 10]), (2, 0));
        assert!(boot_image(&[], &[], &"x".repeat(512)).is_none());
    }

    fn tree(size: u32) -> Vec<u8> {
        let mut out = TREE.to_vec();
        out.extend(size.to_be_bytes());
        out.resize(size as usize, 7);
        out
    }

    /// A stock image with the given parts, and where their sizes go.
    fn stock(version: u32, page: usize, parts: &[(usize, &[u8])]) -> Vec<u8> {
        let mut out = b"ANDROID!".to_vec();
        out.resize(page, 0);
        out[36..40].copy_from_slice(&(page as u32).to_le_bytes());
        out[40..44].copy_from_slice(&version.to_le_bytes());
        for (size, part) in parts {
            out[*size..size + 4].copy_from_slice(&(part.len() as u32).to_le_bytes());
            out.extend(*part);
            out.resize(out.len().next_multiple_of(page), 0);
        }
        out
    }

    #[test]
    fn repacks_version_2_and_keeps_the_rest() {
        let (overlay, trees) = (vec![5; 100], tree(3000));
        let old_kernel = [&[0x1F, 0x8B][..], &[1; 5000]].concat();
        let mut image = stock(
            2,
            2048,
            &[
                (8, &old_kernel),
                (16, &[2; 9000]),
                (24, &[]),
                (1632, &overlay),
                (1648, &trees),
            ],
        );
        image[64..73].copy_from_slice(b"bootopt=1");
        image[12..16].copy_from_slice(&0x4008_0000u32.to_le_bytes());
        let new = repack(&image, b"kernel", &[3; 10], "rosp.safe").unwrap();
        assert_eq!(&new[64..84], b"bootopt=1 rosp.safe\0");
        assert_eq!(word(&new, 12), 0x4008_0000, "load address");
        assert_eq!(word(&new, 8), gzip(b"kernel").len());
        assert_eq!((word(&new, 16), new[4096]), (10, 3));
        assert_eq!((word(&new, 1636), &new[6144..6244]), (6144, &overlay[..]));
        assert_eq!(&new[8192..8192 + 3000], trees);
        assert_eq!(new.len(), 8192 + 4096);
    }

    #[test]
    fn keeps_trees_that_follow_the_kernel() {
        // The magic number also occurs by chance inside the old kernel.
        let old = [&[0x1F, 0x8B][..], &TREE, &[1; 50], &tree(60), &tree(80)].concat();
        let image = stock(0, 4096, &[(8, &old), (16, &[2; 10])]);
        let new = repack(&image, b"new", b"disk", "").unwrap();
        let expected = [gzip(b"new"), tree(60), tree(80)].concat();
        assert_eq!(&new[4096..4096 + word(&new, 8)], expected);
        assert_eq!(&new[8192..8196], b"disk");
    }

    #[test]
    fn repacks_version_4() {
        let mut image = stock(
            4,
            4096,
            &[(8, &[1; 5000]), (12, &[2; 10]), (1580, &[9; 4096])],
        );
        image[36..40].fill(0);
        let new = repack(&image, b"raw", b"disk", "x").unwrap();
        assert_eq!((word(&new, 8), word(&new, 12), word(&new, 1580)), (3, 4, 0));
        assert_eq!(
            (&new[4096..4099], &new[8192..8196]),
            (&b"raw"[..], &b"disk"[..])
        );
        assert_eq!(&new[44..47], b" x\0");
    }

    #[test]
    fn refuses_what_it_does_not_understand() {
        assert!(repack(b"not an image", b"", b"", "").is_err());
        let image = stock(2, 2048, &[(8, &[1; 5000]), (16, &[2; 9000])]);
        for n in 0..image.len() - 2048 {
            let _ = repack(&image[..n], b"k", b"r", "");
        }
        assert!(repack(&image[..4000], b"k", b"r", "").is_err());
        assert!(repack(&image, b"k", b"r", &"x".repeat(512)).is_err());
    }
}
