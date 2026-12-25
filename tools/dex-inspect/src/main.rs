use rosp_contracts::RospError;
use rosp_dex_format::{DexArchive, DexFile, NO_INDEX};
use std::{env, fs, process::exit};

fn main() {
    if let Err(e) = run() {
        eprintln!("dex-inspect: {e}");
        exit(1);
    }
}

fn run() -> Result<(), RospError> {
    let path = env::args().nth(1).ok_or(RospError::Invalid {
        field: "arguments",
        reason: "usage: dex-inspect <file.dex>",
    })?;

    let data = fs::read(&path).map_err(|source| RospError::Io {
        source: source.to_string(),
    })?;
    let archive = DexArchive::parse(&data)?;

    for (i, dex) in archive.files.iter().enumerate() {
        println!(
            "DEX file: {path:?} (section {i}, {} bytes total)",
            data.len()
        );
        print_dex(dex)?;
    }
    Ok(())
}

fn print_dex(dex: &DexFile) -> Result<(), RospError> {
    println!("  magic = {:?}", String::from_utf8_lossy(&dex.header.magic));
    println!("  checksum = {:08x}", dex.header.checksum);
    println!("  file_size = {}", dex.header.file_size);
    println!("  header_size = {}", dex.header.header_size);
    println!("  endian_tag = {:08x}", dex.header.endian_tag);
    println!(
        "  link_size = {}, link_off = {}",
        dex.header.link_size, dex.header.link_off
    );
    println!("  map_off = {}", dex.header.map_off);
    println!("  strings = {}", dex.strings.len());
    println!("  types = {}", dex.types.len());
    println!("  protos = {}", dex.protos.len());
    println!("  fields = {}", dex.fields.len());
    println!("  methods = {}", dex.methods.len());
    println!("  classes = {}", dex.classes.len());
    println!(
        "  data_size = {}, data_off = {}",
        dex.header.data_size, dex.header.data_off
    );

    for (i, class) in dex.classes.iter().enumerate() {
        let name = dex
            .type_at(class.class_idx as usize)
            .unwrap_or("<bad index>");
        let super_name: &str = if class.superclass_idx == NO_INDEX {
            "none"
        } else {
            dex.type_at(class.superclass_idx as usize)
                .unwrap_or("<bad index>")
        };
        println!(
            "  class #{i}: {name} access_flags=0x{:08x} super={super_name}",
            class.access_flags
        );
        let data = &dex.class_data[i];
        for field in data.fields() {
            println!(
                "    field {} idx={} access_flags=0x{:x}",
                dex.field_name(field.field_idx as usize)?,
                field.field_idx,
                field.access_flags
            );
        }
        for method in data.methods() {
            println!(
                "    method {} idx={} access_flags=0x{:x} code={}",
                dex.method_name(method.method_idx as usize)?,
                method.method_idx,
                method.access_flags,
                method.code.is_some()
            );
            let Some(code) = &method.code else { continue };
            println!(
                "      registers={} ins={} outs={} insns={}",
                code.registers_size,
                code.ins_size,
                code.outs_size,
                code.insns.len()
            );
            for t in &code.tries {
                println!("        try: start={} insns={}", t.start_addr, t.insn_count);
                for h in &t.catches {
                    println!(
                        "          catch {} at {}",
                        dex.type_at(h.type_idx as usize)?,
                        h.address
                    );
                }
                if let Some(at) = t.catch_all {
                    println!("          catch all at {at}");
                }
            }
        }
    }
    Ok(())
}
