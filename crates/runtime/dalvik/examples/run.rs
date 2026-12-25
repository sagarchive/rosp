//! Run a DEX file's `main` on the host: `run <file.dex> <Lclass/Name;>`.

use rosp_dalvik::{Host, Vm, VmConfig};
use rosp_dex_format::DexArchive;
use std::{io::Write, thread, time::Instant};

struct Terminal(Instant);

impl Host for Terminal {
    fn write(&mut self, bytes: &[u8]) {
        let _ = std::io::stdout().write_all(bytes);
    }
    fn millis(&mut self) -> u64 {
        self.0.elapsed().as_millis() as u64
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let [_, file, class] = &args[..] else {
        eprintln!("usage: run <file.dex> <Lclass/Name;>");
        std::process::exit(2);
    };
    let data = std::fs::read(file).expect("readable file");
    let class = class.clone();
    // Java call depth uses native stack.
    let body = move || {
        let mut vm = Vm::new(Box::new(Terminal(Instant::now())), VmConfig::default());
        for dex in DexArchive::parse(&data).expect("valid DEX").files {
            vm.load(dex).expect("loadable DEX");
        }
        if let Err(trap) = vm.call_static(&class, "main([Ljava/lang/String;)V", &[0]) {
            eprintln!("{}", vm.describe(&trap));
        }
        eprintln!("{} steps, {} collections", vm.steps, vm.heap.collections);
    };
    let thread = thread::Builder::new().stack_size(16 << 20).spawn(body);
    let _ = thread.expect("thread").join();
}
