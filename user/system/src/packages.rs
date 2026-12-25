//! Package manager for the APKs in the system image.

use alloc::{format, string::String, vec::Vec};
use rosp_apk_format::{ApkFile, manifest::Manifest};
use rosp_rt::{abi::FIRST_APP_UID, load, println, store};

const INTERNET: &str = "android.permission.INTERNET";

pub struct Package {
    /// Path in the system image.
    pub file: String,
    pub manifest: Manifest,
    pub uid: u32,
    /// The user turned network access off.
    pub blocked: bool,
}

impl Package {
    pub fn wants_network(&self) -> bool {
        self.manifest.permissions.iter().any(|p| p == INTERNET)
    }

    pub fn network_allowed(&self) -> bool {
        self.wants_network() && !self.blocked
    }

    pub fn set_blocked(&mut self, blocked: bool) {
        self.blocked = blocked;
        if let Err(e) = store(&key("block", &self.manifest.package), &[blocked as u8]) {
            println!("[system] cannot save network setting: {e}");
        }
    }
}

fn key(kind: &str, package: &str) -> String {
    format!("{kind}/{package}")
}

/// Verify every bundled APK and give each a stable UID.
pub fn install() -> Vec<Package> {
    let mut packages: Vec<Package> = Vec::new();
    let files = rosp_rt::files();
    for file in files
        .iter()
        .filter(|f| f.starts_with("apps/") && f.ends_with(".apk"))
    {
        match inspect(file) {
            Ok(package) if packages.iter().any(|p| p.uid == package.uid) => {
                println!("[system] {file}: package is already installed");
            }
            Ok(package) => {
                println!(
                    "[system] installed {} {} as uid {}",
                    package.manifest.package, package.manifest.version_name, package.uid
                );
                packages.push(package);
            }
            Err(e) => println!("[system] rejected {file}: {e}"),
        }
    }
    packages
}

fn inspect(file: &str) -> Result<Package, String> {
    let text = |e: &dyn core::fmt::Display| format!("{e}");
    let data = rosp_rt::read_file(file).map_err(|e| text(&e))?;
    let apk = ApkFile::open(&data).map_err(|e| text(&e))?;
    let signature = apk.verify().map_err(|e| text(&e))?;
    let manifest = apk.manifest().map_err(|e| text(&e))?.ok_or("no manifest")?;
    if manifest.launcher.is_none() {
        return Err("no launcher activity".into());
    }
    let uid = assign(&manifest.package, &signature.cert_sha256.concat())?;
    let blocked = load(&key("block", &manifest.package)).is_ok_and(|v| v == [1]);
    Ok(Package {
        file: file.into(),
        manifest,
        uid,
        blocked,
    })
}

/// UID for a package, remembered with its signer. A different signer cannot
/// take over an existing package and its data.
fn assign(package: &str, signer: &[u8]) -> Result<u32, String> {
    let record = key("package", package);
    if let Ok(saved) = load(&record)
        && let Some((uid, known)) = saved.split_at_checked(4)
    {
        if known != signer {
            return Err("signed by someone other than the installed version".into());
        }
        return Ok(u32::from_le_bytes([uid[0], uid[1], uid[2], uid[3]]));
    }
    let next = load("next-uid").ok().and_then(|v| v.try_into().ok());
    let uid = next.map_or(FIRST_APP_UID, u32::from_le_bytes);
    // Advance first: a crash in between wastes a UID instead of reusing one.
    let saved = store("next-uid", &(uid + 1).to_le_bytes())
        .and_then(|()| store(&record, &[&uid.to_le_bytes(), signer].concat()));
    saved.map_err(|e| format!("cannot record package: {e}"))?;
    Ok(uid)
}
