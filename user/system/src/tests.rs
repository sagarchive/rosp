//! Boot tests. Runs only when the image contains `etc/tests`, which release
//! images do not.
//!
//! Each line is `expected-exit-code uid program argument...`.

use crate::System;
use alloc::string::String;
use rosp_rt::{
    abi::{EVENT_EXIT, EXIT_FAULT, EXIT_KILLED, FLOW_BLOCKED, SYSTEM_UID, window},
    flows, kill, millis, println, set_network, sleep, spawn, stats,
};

/// Long enough for an emulated CPU on a busy build machine.
const LIMIT: u64 = 300_000;

pub fn run(system: &mut System, plan: &str) -> i32 {
    let (mut passed, mut failed) = (0, 0);
    let mut report = |name: &str, ok: bool| {
        println!("[test] {name}: {}", if ok { "ok" } else { "FAILED" });
        if ok { passed += 1 } else { failed += 1 }
    };
    system.step(0); // draw once, so every allocation that stays is made
    let started = millis();
    for _ in 0..20 {
        system.draw();
    }
    println!("time screen {}", (millis() - started) / 20);
    let before = stats();
    for line in plan.lines().filter(|l| !l.is_empty()) {
        let mut parts = line.splitn(4, ' ');
        let expected = parts.next().unwrap_or_default();
        let uid = parts.next().and_then(|u| u.parse().ok()).unwrap_or(0);
        let (program, arg) = (parts.next().unwrap_or(""), parts.next().unwrap_or(""));
        let expected = match expected {
            "fault" => EXIT_FAULT,
            "killed" => EXIT_KILLED,
            code => code.parse().unwrap_or(0),
        };
        let network = ["network", "revoked", "radio"].contains(&arg);
        let _ = set_network(uid, network);
        let code = run_one(system, program, uid, arg, expected == EXIT_KILLED);
        let _ = set_network(uid, false);
        report(line, code == Some(expected));
    }

    let after = stats();
    println!("[test] free pages {} before, {} after", before[0], after[0]);
    // The server's own heap may have grown by a few megabytes, no more.
    report(
        "processes free their memory",
        before[0].saturating_sub(after[0]) < 2048,
    );
    report("only the system server is left", after[2] == 1);

    let seen = flows(256).unwrap_or_default();
    let blocked = seen.iter().filter(|f| f.state == FLOW_BLOCKED).count();
    let bytes: u64 = seen.iter().map(|f| f.received).sum();
    println!(
        "[test] {} flows, {blocked} blocked, {bytes} bytes received",
        seen.len()
    );
    report(
        "flows are attributed",
        blocked > 0 && seen.iter().all(|f| f.uid != SYSTEM_UID),
    );
    println!("[test] {passed} passed, {failed} failed");
    (failed > 0) as i32
}

/// Run a program to its end and return its exit code.
fn run_one(system: &mut System, program: &str, uid: u32, arg: &str, stop: bool) -> Option<i32> {
    let pid = match spawn(program, uid, arg) {
        Ok(pid) => pid,
        Err(e) => {
            println!("[test] spawn: {e}");
            return None;
        }
    };
    if stop {
        // Only preemption can return control from a program that never yields.
        sleep(500);
        let _ = kill(pid);
    }
    let started = millis();
    while millis() - started < LIMIT {
        let Some((info, body)) = system.step(1000) else {
            continue;
        };
        let mut words = window::words(&body);
        if info.pid == 0 && info.code == EVENT_EXIT && words.next() == Some(pid) {
            return words.next().map(|c| c as i32);
        }
        if info.pid == pid && words.next() == Some(window::READY) {
            // `revoked` holds a connection: cut it.
            let _ = set_network(uid, false);
        }
    }
    let _ = kill(pid);
    println!("[test] {}", String::from("timed out"));
    None
}
