use rosp_contracts::RospError;
use rosp_dex_format::{DexArchive, DexFile};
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

    match archive {
        DexArchive::Single(dex) => print_dex(&dex, &data, &path)?,
        DexArchive::Container(container) => {
            println!("DEX file: {path:?} (041 container)");
            println!(
                "  container_size = {}, header_offset = {}",
                container.container_header.container_size, container.container_header.header_offset
            );
            for (i, dex) in container.dex_files.iter().enumerate() {
                println!("  --- section {i} ---");
                print_dex(dex, &data, &path)?;
            }
        }
    }

    Ok(())
}

fn print_dex(dex: &DexFile, _data: &[u8], path: &str) -> Result<(), RospError> {
    println!("DEX file: {path:?}");
    println!("  magic = {:?}", String::from_utf8_lossy(&dex.header.magic));
    println!("  checksum = {:08x}", dex.header.checksum);
    println!(
        "  file_size = {} (buffer = {})",
        dex.header.file_size,
        _data.len()
    );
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
        let super_name: &str = if class.superclass_idx == u32::MAX {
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
        for field in &data.fields {
            println!(
                "    field idx={} access_flags=0x{:x}",
                field.field_idx, field.access_flags
            );
        }
        for method in &data.methods {
            let mname = dex
                .method_name(method.method_idx as usize)
                .unwrap_or("<bad index>");
            println!(
                "    method {mname} idx={} access_flags=0x{:x} code={}",
                method.method_idx,
                method.access_flags,
                method.code.is_some()
            );
            if let Some(code) = &method.code {
                println!(
                    "      registers={} ins={} outs={} tries={} insns={} catch_handlers={} catch_all={}",
                    code.registers_size,
                    code.ins_size,
                    code.outs_size,
                    code.tries_size,
                    code.insns_size,
                    code.catch_handlers.len(),
                    code.catch_all_addr
                );
                for t in &code.tries {
                    println!(
                        "        try: start={} insns={} handler_off={}",
                        t.start_addr, t.insn_count, t.handler_off
                    );
                }
                for h in &code.catch_handlers {
                    println!(
                        "        catch: type_idx={} address={}",
                        h.type_idx, h.address
                    );
                }
            }
        }
    }

    Ok(())
}
