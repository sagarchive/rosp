use rosp_apk_format::ApkFile;
use rosp_contracts::RospError;
use rosp_dex_format::DexArchive;
use std::{env, fs, process::exit};

fn main() {
    if let Err(e) = run() {
        eprintln!("apk-inspect: {e}");
        exit(1);
    }
}

fn run() -> Result<(), RospError> {
    let path = env::args().nth(1).ok_or(RospError::Invalid {
        field: "arguments",
        reason: "usage: apk-inspect <file.apk>",
    })?;

    let data = fs::read(&path).map_err(|source| RospError::Io {
        source: source.to_string(),
    })?;
    let apk = ApkFile::parse(&data)?;

    // Output machine-readable JSON.
    print!("{{");
    print!("\"file\": {:?}, ", path);
    print!("\"entries\": {}, ", apk.entries.len());
    print!("\"manifest_present\": {}, ", apk.manifest.is_some());
    print!("\"native_libs\": [");
    for (i, (name, _)) in apk.native_libs.iter().enumerate() {
        if i > 0 {
            print!(", ");
        }
        print!("{:?}", name);
    }
    print!("], ");
    print!("\"dex_files\": [");
    for (i, dex) in apk.dex_files.iter().enumerate() {
        if i > 0 {
            print!(", ");
        }
        match dex {
            DexArchive::Single(d) => {
                print!("{{\"type\": \"single\", \"classes\": {}}}", d.classes.len());
            }
            DexArchive::Container(c) => {
                print!(
                    "{{\"type\": \"container\", \"sections\": {}}}",
                    c.dex_files.len()
                );
            }
        }
    }
    print!("], ");
    print!("\"classes\": [");
    for (di, dex) in apk.dex_files.iter().enumerate() {
        match dex {
            DexArchive::Single(d) => {
                for (ci, class) in d.classes.iter().enumerate() {
                    if di > 0 || ci > 0 {
                        print!(", ");
                    }
                    let type_name = d.type_at(class.class_idx as usize).unwrap_or("<bad>");
                    print!(
                        "{{\"dex\": {di}, \"class\": {:?}, \"super\": {:?}, \"methods\": {}}}",
                        type_name,
                        d.type_at(class.superclass_idx as usize).unwrap_or("<none>"),
                        d.class_data[ci].methods.len()
                    );
                }
            }
            DexArchive::Container(c) => {
                for (ci, d) in c.dex_files.iter().enumerate() {
                    for (ci2, class) in d.classes.iter().enumerate() {
                        if di > 0 || ci > 0 || ci2 > 0 {
                            print!(", ");
                        }
                        let type_name = d.type_at(class.class_idx as usize).unwrap_or("<bad>");
                        print!(
                            "{{\"dex\": {di}.{ci}, \"class\": {:?}, \"super\": {:?}, \"methods\": {}}}",
                            type_name,
                            d.type_at(class.superclass_idx as usize).unwrap_or("<none>"),
                            d.class_data[ci2].methods.len()
                        );
                    }
                }
            }
        }
    }
    print!("]");
    println!("}}");

    Ok(())
}
