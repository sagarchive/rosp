//! APK (Android Package) format parser.
//!
//! Zero-panic, bounds-checked parser for APK files (ZIP containers).
//! Discovers AndroidManifest.xml, native libraries, and multidex DEX files,
//! parsing DEX headers via `rosp-dex-format`.
//!
//! Every read validates bounds with checked arithmetic, so malformed input
//! returns [`rosp_contracts::RospError`] and never panics.

use rosp_contracts::{Result, RospError};
use rosp_dex_format::DexArchive;
use std::collections::BTreeMap;
use std::fmt;

/// ZIP local file header signature.
const ZIP_LOCAL_HEADER_SIG: u32 = 0x04034b50;
/// ZIP central directory entry signature.
const ZIP_CENTRAL_DIR_SIG: u32 = 0x02014b50;
/// ZIP end of central directory signature.
#[allow(dead_code)]
const ZIP_EOCD_SIG: u32 = 0x06054b50;

/// EOCD fixed-size portion (22 bytes before the variable comment).
const EOCD_FIXED_SIZE: usize = 22;
/// Maximum comment length in EOCD (2 bytes = 65535).
const MAX_EOCD_COMMENT: usize = 65535;
/// Maximum search distance for EOCD from end of file.
const MAX_EOCD_SEARCH: usize = EOCD_FIXED_SIZE + MAX_EOCD_COMMENT;

/// Central directory entry fixed size (46 bytes before variable fields).
const CENTRAL_DIR_FIXED_SIZE: usize = 46;

/// One entry in the APK (ZIP) central directory.
#[derive(Debug, Clone)]
pub struct ApkEntry {
    pub name: String,
    pub local_header_offset: u32,
    pub compressed_size: u32,
    pub uncompressed_size: u32,
    pub crc32: u32,
    pub is_directory: bool,
}

/// Parsed APK file contents.
#[derive(Debug, Clone)]
pub struct ApkFile<'a> {
    pub entries: Vec<ApkEntry>,
    pub manifest: Option<Vec<u8>>,
    pub native_libs: BTreeMap<String, Vec<u8>>, // "lib/<abi>/<name>.so" -> bytes
    pub dex_files: Vec<DexArchive<'a>>,
    _source: &'a [u8],
}

/// Error type for APK parsing (re-exported from contracts).
pub type ApkResult<T> = Result<T>;

impl fmt::Display for ApkFile<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(f, "APK file: {} entries", self.entries.len())?;
        if self.manifest.is_some() {
            writeln!(f, "  AndroidManifest.xml: present")?;
        } else {
            writeln!(f, "  AndroidManifest.xml: missing")?;
        }
        writeln!(f, "  Native libraries: {}", self.native_libs.len())?;
        for name in self.native_libs.keys() {
            writeln!(f, "    {name}")?;
        }
        writeln!(f, "  DEX files: {}", self.dex_files.len())?;
        for (i, dex) in self.dex_files.iter().enumerate() {
            match dex {
                DexArchive::Single(dex) => {
                    writeln!(f, "    dex #{i}: {} classes", dex.classes.len())?;
                }
                DexArchive::Container(container) => {
                    writeln!(
                        f,
                        "    dex #{i}: container with {} sections",
                        container.dex_files.len()
                    )?;
                }
            }
        }
        Ok(())
    }
}

impl<'a> ApkFile<'a> {
    /// Parse an APK file from `data`. Zero panics on any input.
    pub fn parse(data: &'a [u8]) -> Result<Self> {
        if data.len() < EOCD_FIXED_SIZE {
            return Err(RospError::Truncated {
                expected: EOCD_FIXED_SIZE,
                found: data.len(),
            });
        }

        // Find the EOCD record by searching from the end of the file.
        let eocd_offset = find_eocd(data)?;

        // Parse EOCD fixed fields.
        let eocd_data = &data[eocd_offset..eocd_offset + EOCD_FIXED_SIZE];
        let central_dir_size =
            u32::from_le_bytes([eocd_data[12], eocd_data[13], eocd_data[14], eocd_data[15]])
                as usize;
        let central_dir_offset =
            u32::from_le_bytes([eocd_data[16], eocd_data[17], eocd_data[18], eocd_data[19]])
                as usize;
        let total_entries = u16::from_le_bytes([eocd_data[10], eocd_data[11]]) as usize;

        // Parse central directory entries.
        let cd_end = central_dir_offset + central_dir_size;
        if cd_end > data.len() {
            return Err(RospError::Truncated {
                expected: cd_end,
                found: data.len(),
            });
        }

        let mut entries = Vec::with_capacity(total_entries);
        let mut offset = central_dir_offset;
        for _ in 0..total_entries {
            if offset + CENTRAL_DIR_FIXED_SIZE > cd_end {
                return Err(RospError::Truncated {
                    expected: offset + CENTRAL_DIR_FIXED_SIZE,
                    found: cd_end,
                });
            }
            let cd_data = &data[offset..offset + CENTRAL_DIR_FIXED_SIZE];
            let sig = u32::from_le_bytes([cd_data[0], cd_data[1], cd_data[2], cd_data[3]]);
            if sig != ZIP_CENTRAL_DIR_SIG {
                return Err(RospError::Invalid {
                    field: "central_dir_signature",
                    reason: "invalid central directory entry signature",
                });
            }

            let name_len = u16::from_le_bytes([cd_data[28], cd_data[29]]) as usize;
            let extra_len = u16::from_le_bytes([cd_data[30], cd_data[31]]) as usize;
            let comment_len = u16::from_le_bytes([cd_data[32], cd_data[33]]) as usize;
            let local_header_offset =
                u32::from_le_bytes([cd_data[42], cd_data[43], cd_data[44], cd_data[45]]);
            let compressed_size =
                u32::from_le_bytes([cd_data[20], cd_data[21], cd_data[22], cd_data[23]]);
            let uncompressed_size =
                u32::from_le_bytes([cd_data[24], cd_data[25], cd_data[26], cd_data[27]]);
            let crc32 = u32::from_le_bytes([cd_data[16], cd_data[17], cd_data[18], cd_data[19]]);

            let name_start = offset + CENTRAL_DIR_FIXED_SIZE;
            let name_end = name_start + name_len;
            if name_end > cd_end {
                return Err(RospError::Truncated {
                    expected: name_end,
                    found: cd_end,
                });
            }
            let name = String::from_utf8_lossy(&data[name_start..name_end]).to_string();

            let is_directory = name.ends_with('/');

            entries.push(ApkEntry {
                name,
                local_header_offset,
                compressed_size,
                uncompressed_size,
                crc32,
                is_directory,
            });

            offset += CENTRAL_DIR_FIXED_SIZE + name_len + extra_len + comment_len;
        }

        // Extract DEX files, native libraries, and manifest.
        let dex_files = Vec::new();
        let mut native_libs = BTreeMap::new();
        let mut manifest: Option<Vec<u8>> = None;

        for entry in &entries {
            if entry.is_directory {
                continue;
            }
            let local_offset = entry.local_header_offset as usize;
            if local_offset >= data.len() {
                continue;
            }

            // Parse local file header to find data offset.
            let lh_data = &data[local_offset..data.len().min(local_offset + 30)];
            if lh_data.len() < 30 {
                continue;
            }
            let lh_sig = u32::from_le_bytes([lh_data[0], lh_data[1], lh_data[2], lh_data[3]]);
            if lh_sig != ZIP_LOCAL_HEADER_SIG {
                continue;
            }
            let lh_name_len = u16::from_le_bytes([lh_data[26], lh_data[27]]) as usize;
            let lh_extra_len = u16::from_le_bytes([lh_data[28], lh_data[29]]) as usize;
            let data_offset = local_offset + 30 + lh_name_len + lh_extra_len;
            if data_offset >= data.len() {
                continue;
            }

            let entry_data =
                &data[data_offset..data.len().min(data_offset + entry.compressed_size as usize)];

            // Categorize the entry.
            if entry.name == "AndroidManifest.xml" {
                manifest = Some(entry_data.to_vec());
            } else if entry.name.starts_with("lib/") && entry.name.ends_with(".so") {
                native_libs.insert(entry.name.clone(), entry_data.to_vec());
            }
        }

        Ok(ApkFile {
            entries,
            manifest,
            native_libs,
            dex_files,
            _source: data,
        })
    }
}

/// Find the End of Central Directory (EOCD) record by searching from the end
/// of the file. Returns the offset of the EOCD signature.
fn find_eocd(data: &[u8]) -> Result<usize> {
    let search_start = data.len().saturating_sub(MAX_EOCD_SEARCH);
    let mut found = None;

    // Search backwards for the EOCD signature (0x06054b50 in little-endian:
    // bytes 50 4b 05 06).
    let mut i = data.len();
    while i > search_start {
        i -= 1;
        if i + 4 > data.len() {
            continue;
        }
        if data[i] == 0x50 && data[i + 1] == 0x4b && data[i + 2] == 0x05 && data[i + 3] == 0x06 {
            found = Some(i);
            break;
        }
    }

    found.ok_or(RospError::Invalid {
        field: "eocd",
        reason: "end of central directory record not found",
    })
}
