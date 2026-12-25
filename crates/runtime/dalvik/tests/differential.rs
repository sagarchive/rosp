//! Runs `apps/coretest` and compares its output with the same class on a JVM.

use rosp_dalvik::{Host, Trap, Vm, VmConfig};
use rosp_dex_format::DexArchive;
use std::{cell::RefCell, rc::Rc, thread};

const DEX: &[u8] = include_bytes!("../../../../tests/fixtures/apps/coretest.dex");
const EXPECTED: &str = include_str!("../../../../tests/fixtures/apps/coretest.expected");
const HELLO: &[u8] = include_bytes!("../../../../tests/fixtures/classes.dex");

struct Capture(Rc<RefCell<Vec<u8>>>);

impl Host for Capture {
    fn write(&mut self, bytes: &[u8]) {
        self.0.borrow_mut().extend_from_slice(bytes);
    }
    fn millis(&mut self) -> u64 {
        0
    }
}

/// Run `main` and return its output, or the description of an uncaught trap.
fn run(dex: &'static [u8], class: &'static str) -> (String, Result<(), String>, usize) {
    // Java call depth uses native stack.
    let body = move || {
        let out = Rc::new(RefCell::new(Vec::new()));
        let mut vm = Vm::new(Box::new(Capture(out.clone())), VmConfig::default());
        for file in DexArchive::parse(dex).unwrap().files {
            vm.load(file).unwrap();
        }
        let result = vm.call_static(class, "main([Ljava/lang/String;)V", &[0]);
        let result = match result {
            Ok(_) | Err(Trap::Exit(0)) => Ok(()),
            Err(trap) => Err(vm.describe(&trap)),
        };
        let text = String::from_utf8(out.borrow().clone()).unwrap();
        (text, result, vm.heap.collections)
    };
    thread::Builder::new()
        .stack_size(16 << 20)
        .spawn(body)
        .unwrap()
        .join()
        .unwrap()
}

#[test]
fn hello_world() {
    let (out, result, _) = run(HELLO, "LHelloWorld;");
    assert_eq!((out.as_str(), result), ("Hello, ROSP!\n", Ok(())));
}

#[test]
fn matches_the_jvm() {
    let (out, result, collections) = run(DEX, "Lorg/rosp/coretest/Main;");
    let mut wrong = Vec::new();
    for (i, (got, want)) in out.lines().zip(EXPECTED.lines()).enumerate() {
        if got != want {
            wrong.push(format!("line {}: got {got:?}, JVM printed {want:?}", i + 1));
        }
    }
    assert_eq!(wrong, Vec::<String>::new(), "result: {result:?}");
    assert_eq!(result, Ok(()));
    assert_eq!(out.lines().count(), EXPECTED.lines().count());
    assert!(collections > 5, "the garbage test should force collections");
}

#[test]
fn benchmark_answers_match_the_jvm() {
    let dex = include_bytes!("../../../../tests/fixtures/apps/bench.dex");
    let (out, result, _) = run(dex, "Lorg/rosp/bench/Main;");
    let answers: Vec<_> = out.lines().filter(|l| l.starts_with("bench")).collect();
    let expected = include_str!("../../../../tests/fixtures/apps/bench.expected");
    assert_eq!((answers, result), (expected.lines().collect(), Ok(())));
}

/// Corrupt bytecode must raise a Java error or finish, never panic the host.
#[test]
fn corrupted_bytecode_never_panics() {
    let code =
        |file: &rosp_dex_format::DexFile| file.class_data.iter().flat_map(|c| c.methods()).count();
    let mut seed = 0x1234_5678u32;
    let mut rand = move || {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        seed as usize
    };
    let mut threw = 0;
    for _ in 0..300 {
        let mut file = DexArchive::parse(DEX).unwrap().files.remove(0);
        let target = rand() % code(&file);
        let methods = file
            .class_data
            .iter_mut()
            .flat_map(|c| c.direct_methods.iter_mut().chain(&mut c.virtual_methods));
        if let Some(code) = methods.skip(target).find_map(|m| m.code.as_mut()) {
            for _ in 0..4 {
                let at = rand() % code.insns.len();
                code.insns[at] = rand() as u16;
            }
        }
        let run = move || {
            let config = VmConfig {
                max_steps: 300_000,
                ..VmConfig::default()
            };
            let mut vm = Vm::new(Box::new(Capture(Rc::default())), config);
            vm.load(file).unwrap();
            let main = "main([Ljava/lang/String;)V";
            vm.call_static("Lorg/rosp/coretest/Main;", main, &[0])
                .is_err()
        };
        let thread = thread::Builder::new().stack_size(16 << 20);
        threw += thread.spawn(run).unwrap().join().expect("panicked") as u32;
    }
    assert!(
        threw > 50,
        "corruption should usually be noticed, got {threw}"
    );
}
