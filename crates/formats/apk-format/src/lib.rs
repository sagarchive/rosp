//! APK (Android Package) reader.
//!
//! Covers the ZIP container, DEX files, native libraries, binary resources,
//! the manifest, and APK Signature Scheme v2/v3. All reads are bounds-checked:
//! malformed input returns [`rosp_contracts::RospError`] and never panics.

#![no_std]

extern crate alloc;

mod bytes;
pub mod manifest;
pub mod res;
pub mod sign;
pub mod zip;

use alloc::{format, string::String, vec::Vec};
use manifest::Manifest;
use res::{Element, ResourceTable, Value};
use rosp_contracts::Result;
use rosp_dex_format::{DexArchive, DexFile};
use sign::Signature;
use zip::Zip;

/// An opened APK. Opening does not verify the signature; see
/// [`ApkFile::verify`].
#[derive(Debug, Clone)]
pub struct ApkFile<'a> {
    data: &'a [u8],
    pub zip: Zip<'a>,
}

impl<'a> ApkFile<'a> {
    pub fn open(data: &'a [u8]) -> Result<Self> {
        Ok(ApkFile {
            data,
            zip: Zip::parse(data)?,
        })
    }

    /// Verify the v3 or v2 signature over the whole file.
    pub fn verify(&self) -> Result<Signature> {
        sign::verify(self.data, &self.zip)
    }

    /// All DEX files in class-loading order: `classes.dex`, `classes2.dex`, ...
    pub fn dex_files(&self) -> Result<Vec<DexFile>> {
        let mut out = Vec::new();
        for n in 1.. {
            let name = match n {
                1 => String::from("classes.dex"),
                n => format!("classes{n}.dex"),
            };
            match self.zip.read(&name)? {
                Some(bytes) => out.extend(DexArchive::parse(&bytes)?.files),
                None => break,
            }
        }
        Ok(out)
    }

    /// Names of bundled native libraries, `lib/<abi>/<name>.so`.
    pub fn native_libs(&self) -> impl Iterator<Item = &str> {
        self.zip
            .entries
            .iter()
            .map(|e| e.name.as_str())
            .filter(|n| n.starts_with("lib/") && n.ends_with(".so"))
    }

    /// The resource table, empty if the APK has none.
    pub fn resources(&self) -> Result<ResourceTable> {
        match self.zip.read("resources.arsc")? {
            Some(bytes) => ResourceTable::parse(&bytes),
            None => Ok(ResourceTable::default()),
        }
    }

    /// The parsed manifest, or `None` if the APK has none.
    pub fn manifest(&self) -> Result<Option<Manifest>> {
        let Some(bytes) = self.zip.read("AndroidManifest.xml")? else {
            return Ok(None);
        };
        Manifest::from_xml(&res::parse_xml(&bytes)?, &self.resources()?).map(Some)
    }

    /// Load a compiled XML resource such as a layout by resource ID.
    pub fn xml_resource(&self, table: &ResourceTable, id: u32) -> Result<Option<Element>> {
        match table.resolve(id) {
            Some(Value::String(path)) => self
                .zip
                .read(path)?
                .map(|bytes| res::parse_xml(&bytes))
                .transpose(),
            _ => Ok(None),
        }
    }
}

#[cfg(test)]
mod tests;
