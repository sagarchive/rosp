//! Print an APK's identity, signature and code as JSON.

use rosp_apk_format::ApkFile;
use rosp_contracts::RospError;
use std::{env, fs, process::exit};

fn main() {
    if let Err(e) = run() {
        eprintln!("apk-inspect: {e}");
        exit(1);
    }
}

/// JSON string literal. Names inside an APK are attacker-controlled.
fn quote(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '"' | '\\' => out.extend(['\\', c]),
            c if c.is_control() => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out + "\""
}

fn list<S: AsRef<str>>(items: impl IntoIterator<Item = S>) -> String {
    let items: Vec<_> = items.into_iter().map(|s| quote(s.as_ref())).collect();
    format!("[{}]", items.join(", "))
}

fn run() -> Result<(), RospError> {
    let path = env::args().nth(1).ok_or(RospError::Invalid {
        field: "arguments",
        reason: "usage: apk-inspect <file.apk>",
    })?;
    let data = fs::read(&path).map_err(|e| RospError::Io {
        source: e.to_string(),
    })?;
    let apk = ApkFile::open(&data)?;

    println!("{{");
    println!("  \"file\": {},", quote(&path));
    println!("  \"entries\": {},", apk.zip.entries.len());
    match apk.verify() {
        Ok(sig) => {
            let certs = sig
                .cert_sha256
                .iter()
                .map(|c| c.iter().map(|b| format!("{b:02x}")).collect::<String>());
            println!(
                "  \"signature\": {{\"valid\": true, \"scheme\": {}, \"cert_sha256\": {}}},",
                sig.scheme,
                list(certs)
            );
        }
        Err(e) => println!(
            "  \"signature\": {{\"valid\": false, \"error\": {}}},",
            quote(&e.to_string())
        ),
    }
    // A manifest that is not compiled XML should not hide the rest of the APK.
    match apk.manifest() {
        Ok(Some(m)) => println!(
            "  \"manifest\": {{\"package\": {}, \"label\": {}, \"version_code\": {}, \"min_sdk\": {}, \"target_sdk\": {}, \"launcher\": {}, \"permissions\": {}}},",
            quote(&m.package),
            quote(&m.label),
            m.version_code,
            m.min_sdk,
            m.target_sdk,
            m.launcher.as_deref().map_or("null".into(), quote),
            list(&m.permissions)
        ),
        Ok(None) => println!("  \"manifest\": null,"),
        Err(e) => println!("  \"manifest\": {{\"error\": {}}},", quote(&e.to_string())),
    }
    println!("  \"native_libs\": {},", list(apk.native_libs()));
    let dex: Vec<_> = apk
        .dex_files()?
        .iter()
        .map(|dex| {
            let classes = dex
                .classes
                .iter()
                .filter_map(|c| dex.type_at(c.class_idx as usize).ok());
            format!(
                "{{\"methods\": {}, \"classes\": {}}}",
                dex.methods.len(),
                list(classes)
            )
        })
        .collect();
    println!("  \"dex\": [{}]", dex.join(", "));
    println!("}}");
    Ok(())
}
