//! Untrusted program used by the boot test. The argument selects one check;
//! the system server knows how each should end.

#![no_std]
#![no_main]

extern crate alloc;

use alloc::vec::Vec;
use rosp_rt::{
    Socket,
    abi::{Call, Error, layout, window},
    millis, println, raw, request,
};

rosp_rt::main!(main);

macro_rules! check {
    ($what:literal, $got:expr, $want:pat) => {
        match $got {
            $want => {}
            other => {
                println!("selftest: {}: got {:?}", $what, other);
                return 1;
            }
        }
    };
}

fn main(arg: &'static str) -> i32 {
    match arg {
        "isolation" => isolation(),
        "fuzz" => fuzz(),
        "network" => network(),
        "revoked" => revoked(),
        "exit" => 0,
        "spin" => loop {
            core::hint::spin_loop();
        },
        "hog" => hog(),
        "deep" => deep(1) as i32,
        // Each of these must end in a fault.
        "read-kernel" => peek(KERNEL as usize),
        "read-null" => peek(0),
        "write-text" => {
            let at = main as *const () as *mut u32;
            // SAFETY: not safe; this store must fault.
            unsafe { at.write_volatile(0) };
            0
        }
        "run-data" => {
            let code = alloc::vec![0xD65F_03C0_u32]; // ret
            // SAFETY: not safe; this jump must fault.
            let run: extern "C" fn() = unsafe { core::mem::transmute(code.as_ptr()) };
            run();
            0
        }
        "float" => {
            // SAFETY: not safe; floating point is disabled and must fault.
            unsafe { core::arch::asm!(".inst 0x1e602000") }; // fcmp d0, d0
            0
        }
        _ => 2,
    }
}

/// Where the kernel image is mapped. Its first page is always readable for the
/// kernel, so only the protection from user space can stop these tests.
const KERNEL: u64 = 0xFFFF_8000_0000_0000;

fn peek(at: usize) -> i32 {
    // SAFETY: not safe; this load must fault.
    unsafe { (at as *const u8).read_volatile() as i32 }
}

/// Use more stack than there is.
#[inline(never)]
#[allow(unconditional_recursion)]
fn deep(n: u64) -> u64 {
    let pad = core::hint::black_box([n; 512]);
    deep(n + 1) + pad[(n % 512) as usize]
}

/// Ask for memory until refused, then use what was granted.
fn hog() -> i32 {
    let mut total = 0u64;
    // SAFETY: `Grow` takes no pointers.
    while unsafe { raw(Call::Grow as u64, [16 << 20, 0, 0, 0, 0, 0]) }.is_ok() {
        total += 16 << 20;
        if total > layout::HEAP_MAX {
            println!("selftest: heap limit not enforced");
            return 1;
        }
    }
    0
}

fn call(call: Call, a: &[u64]) -> Result<u64, Error> {
    let mut all = [0; 6];
    all[..a.len()].copy_from_slice(a);
    // SAFETY: deliberately not: the kernel must reject what is invalid.
    unsafe { raw(call as u64, all) }
}

fn isolation() -> i32 {
    let kernel = KERNEL;
    let name = "window";
    let (at, len) = (name.as_ptr() as u64, name.len() as u64);

    check!(
        "log from kernel memory",
        call(Call::Log, &[kernel, 64]),
        Err(Error::BadAddress)
    );
    check!(
        "log from null",
        call(Call::Log, &[0, 8]),
        Err(Error::BadAddress)
    );
    check!(
        "log wrapping",
        call(Call::Log, &[u64::MAX - 4, 64]),
        Err(Error::BadAddress)
    );
    // Writing through the kernel into our own read-only code.
    let code = main as *const () as u64;
    check!(
        "random into code",
        call(Call::Random, &[code, 16]),
        Err(Error::BadAddress)
    );
    check!(
        "random into kernel",
        call(Call::Random, &[kernel, 16]),
        Err(Error::BadAddress)
    );

    check!(
        "spawn",
        call(Call::Spawn, &[at, len, 1000, at, 0]),
        Err(Error::Denied)
    );
    check!("kill", call(Call::Kill, &[1]), Err(Error::Denied));
    check!("send", call(Call::Send, &[1, 1, at, 0]), Err(Error::Denied));
    check!(
        "register",
        call(Call::Register, &[at, len]),
        Err(Error::Denied)
    );
    let mut info = [0u64; 3];
    let out = info.as_mut_ptr() as u64;
    check!(
        "display",
        call(Call::DisplayMap, &[out]),
        Err(Error::Denied)
    );
    check!(
        "flush",
        call(Call::DisplayFlush, &[0, 1]),
        Err(Error::Denied)
    );
    check!(
        "policy",
        call(Call::NetPolicy, &[10_000, 1]),
        Err(Error::Denied)
    );
    check!("flows", call(Call::NetFlows, &[out, 0]), Err(Error::Denied));
    check!("log", call(Call::LogRead, &[out, 8]), Err(Error::Denied));
    check!("power", call(Call::Power, &[0]), Err(Error::Denied));
    check!("unknown call", unsafe_raw(9999), Err(Error::Invalid));

    check!(
        "connect",
        Socket::connect(0x0A00_0202, 80).map(|_| ()),
        Err(Error::Denied)
    );
    check!(
        "resolve",
        rosp_rt::resolve("example.com"),
        Err(Error::Denied)
    );
    for handle in 0..64 {
        check!(
            "map another's memory",
            call(Call::SharedMap, &[handle, out]),
            Err(Error::NotFound)
        );
    }
    check!(
        "forge a reply",
        rosp_rt::reply(1, b"x"),
        Err(Error::NotFound)
    );
    // Storage is private to a UID: the system server owns this key.
    check!(
        "read another's data",
        rosp_rt::load("boots"),
        Err(Error::NotFound)
    );
    check!("store", rosp_rt::store("mine", b"value"), Ok(()));
    check!("load", rosp_rt::load("mine").as_deref(), Ok(b"value"));
    check!(
        "unknown service",
        request("nope", b"").map(|_| ()),
        Err(Error::NotFound)
    );
    // A window needs a surface that was really shared.
    let fake: Vec<u8> = [window::CREATE, 77, 480, 700]
        .iter()
        .flat_map(|w| w.to_le_bytes())
        .collect();
    check!(
        "fake surface",
        request(window::SERVICE, &fake).as_deref(),
        Ok([0])
    );
    0
}

fn unsafe_raw(number: u64) -> Result<u64, Error> {
    // SAFETY: an unknown call must have no effect.
    unsafe { raw(number, [0; 6]) }
}

/// Throw random calls at the kernel. Surviving is the test.
fn fuzz() -> i32 {
    let mut seed = [0u8; 8];
    if rosp_rt::random(&mut seed).is_err() {
        return 1;
    }
    let mut state = u64::from_le_bytes(seed) | 1;
    println!("selftest: fuzz seed {state:#x}");
    let mut next = || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state
    };
    // A buffer the calls may legitimately scribble on.
    let mut scratch = alloc::vec![0u8; 64 << 10];
    let base = scratch.as_mut_ptr() as u64;
    let (started, mut calls) = (millis(), 0u32);
    while calls < 30_000 && millis() - started < 20_000 {
        let number = next() % (Call::COUNT + 2);
        // Leave out calls that end or suspend us, and log noise.
        let skip = [
            Call::Exit,
            Call::Log,
            Call::Sleep,
            Call::Receive,
            Call::Grow,
        ];
        if skip.iter().any(|c| *c as u64 == number) {
            continue;
        }
        let args = core::array::from_fn(|_| match next() % 6 {
            0 => next(),
            1 => next() % 16,
            2 => base + next() % (32 << 10),
            // The kernel's own memory: its image, and RAM as it sees it.
            3 if next() % 2 == 0 => KERNEL + next() % (5 << 20),
            3 => 0xFFFF_0000_4000_0000 | (next() % (1 << 30)),
            4 => next() % 5000,
            _ => layout::STACK_TOP - next() % 0x4000,
        });
        // Pointers into our own stack could corrupt this frame, not the kernel.
        let args = args.map(|a: u64| {
            if a > layout::STACK_TOP - 0x4000 && a < layout::STACK_TOP {
                base
            } else {
                a
            }
        });
        // SAFETY: buffers are `scratch` or invalid.
        let _ = unsafe { raw(number, args) };
        calls += 1;
    }
    println!("selftest: {calls} random calls survived");
    0
}

/// The boot test runs an HTTP server on the host at 10.0.2.2.
fn network() -> i32 {
    let mut socket = match Socket::connect(0x0A00_0202, 18099) {
        Ok(s) => s,
        Err(e) => {
            println!("selftest: connect: {e}");
            return 1;
        }
    };
    check!(
        "send",
        socket.send_all(b"GET /big HTTP/1.0\r\n\r\n"),
        Ok(())
    );
    let mut reply = Vec::new();
    loop {
        match socket.receive() {
            Ok(part) if part.is_empty() => break,
            Ok(part) => reply.extend(part),
            Err(e) => {
                println!("selftest: receive: {e}");
                return 1;
            }
        }
    }
    // Body: 200000 bytes of i % 251.
    let start = reply
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .map_or(0, |i| i + 4);
    let body = &reply[start..];
    let intact = body.iter().enumerate().all(|(i, b)| *b as usize == i % 251);
    println!("selftest: received {} bytes, intact: {intact}", body.len());
    check!(
        "refused port",
        Socket::connect(0x0A00_0202, 1).map(|_| ()),
        Err(Error::Refused)
    );
    (body.len() != 200_000 || !intact) as i32
}

/// Hold a connection open until the system server revokes our access.
fn revoked() -> i32 {
    let mut socket = match Socket::connect(0x0A00_0202, 18099) {
        Ok(s) => s,
        Err(_) => return 1,
    };
    let ready: Vec<u8> = window::READY.to_le_bytes().to_vec();
    check!(
        "report",
        request(window::SERVICE, &ready).as_deref(),
        Ok([1])
    );
    check!(
        "receive",
        socket.receive().map(|_| ()),
        Err(Error::NotFound)
    );
    check!(
        "reconnect",
        Socket::connect(0x0A00_0202, 18099).map(|_| ()),
        Err(Error::Denied)
    );
    0
}
