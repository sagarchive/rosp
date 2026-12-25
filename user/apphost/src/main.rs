//! Runs one APK in its own process, under the app's UID.
//!
//! Argument: `<apk> <width> <height>` for an app with a window, or
//! `<dex> <class>` to run a `main` method and exit.

#![no_std]
#![no_main]

extern crate alloc;

use alloc::{boxed::Box, vec::Vec};
use rosp_dalvik::{Host, Vm, VmConfig};
use rosp_dex_format::DexArchive;
use rosp_framework::{App, Stop, Window};
use rosp_rt::{Shared, abi::window, log_bytes, millis, println, receive, request};
use rosp_ui::{Canvas, Rect};

rosp_rt::main!(main);

struct Process;

impl Host for Process {
    fn write(&mut self, bytes: &[u8]) {
        log_bytes(bytes);
    }

    fn millis(&mut self) -> u64 {
        millis()
    }
}

const CONFIG: VmConfig = VmConfig {
    heap_limit: 64 << 20,
    // Each nested call uses native stack; see `layout::STACK_SIZE`.
    max_depth: 1000,
    max_steps: u64::MAX,
};

fn main(args: &'static str) -> i32 {
    let mut words = args.split(' ');
    let (Some(path), Some(second)) = (words.next(), words.next()) else {
        println!("apphost: bad argument {args:?}");
        return 2;
    };
    let height = words.next().and_then(|h| h.parse().ok());
    let result = match (second.parse(), height) {
        (Ok(width), Some(height)) => run_app(path, width, height),
        _ => run_main(path, second),
    };
    match result {
        Ok(()) => 0,
        Err(error) => {
            println!("{path}: {error}");
            1
        }
    }
}

type Failure = alloc::string::String;

fn text(e: impl core::fmt::Display) -> Failure {
    alloc::format!("{e}")
}

fn run_main(path: &str, class: &str) -> Result<(), Failure> {
    let dex = rosp_rt::read_file(path).map_err(text)?;
    let mut vm = Vm::new(Box::new(Process), CONFIG);
    for file in DexArchive::parse(&dex).map_err(text)?.files {
        vm.load(file).map_err(text)?;
    }
    let started = millis();
    if let Err(trap) = vm.call_static(class, "main([Ljava/lang/String;)V", &[0]) {
        return Err(vm.describe(&trap));
    }
    println!(
        "{path}: {} steps, {} collections, {} ms",
        vm.steps,
        vm.heap.collections,
        millis() - started
    );
    Ok(())
}

/// Tell the window service something and check that it agreed.
fn tell(message: &[u32]) -> Result<(), Failure> {
    let bytes: Vec<u8> = message.iter().flat_map(|w| w.to_le_bytes()).collect();
    let reply = request(window::SERVICE, &bytes).map_err(text)?;
    if reply == [1] {
        Ok(())
    } else {
        Err(text("refused by the window service"))
    }
}

/// Say what can be tapped, for phones used with buttons.
fn tell_targets(app: &mut App) -> Result<(), Failure> {
    let mut message = alloc::vec![window::TARGETS];
    for r in app.targets().iter().take(window::MAX_TARGETS) {
        message.extend([r.x, r.y, r.w, r.h].map(|v| v as u32));
    }
    tell(&message)
}

fn run_app(path: &str, width: i32, height: i32) -> Result<(), Failure> {
    let started = millis();
    let apk = rosp_rt::read_file(path).map_err(text)?;
    let window = Window {
        bounds: Rect::new(0, 0, width, height),
        density: 1.5,
    };
    let mut app = match App::launch(apk, Box::new(Process), CONFIG, window).map_err(text)? {
        Ok(app) => app,
        Err(stop) => return finish(stop),
    };
    let mut canvas = Canvas::new(width, height);
    let mut surface = Shared::create(canvas.pixels.len()).map_err(text)?;
    surface.grant(window::SERVICE).map_err(text)?;
    if let Err(stop) = app.draw(&mut canvas) {
        return finish(stop);
    }
    surface.write(&canvas.pixels);
    tell(&[window::CREATE, surface.handle, width as u32, height as u32])?;
    tell_targets(&mut app)?;
    println!("{path}: first frame after {} ms", millis() - started);

    loop {
        let step = app.tick().and_then(|()| {
            if app.dirty() {
                app.draw(&mut canvas)?;
                surface.write(&canvas.pixels);
                if tell(&[window::FRAME]).is_err() || tell_targets(&mut app).is_err() {
                    return Err(Stop::Finished);
                }
            }
            Ok(())
        });
        if let Err(stop) = step {
            return finish(stop);
        }
        let timeout = match app.next_timer() {
            Some(due) => due.saturating_sub(millis()).max(1),
            None => u64::MAX,
        };
        // Only the system server can send to an app, so any message is genuine.
        let Ok((info, body)) = receive(timeout) else {
            continue; // a timer is due
        };
        let mut words = window::words(&body);
        match (info.code, words.next(), words.next()) {
            (window::TAP, Some(x), Some(y)) => {
                if let Err(stop) = app.tap(x as i32, y as i32) {
                    return finish(stop);
                }
            }
            (window::CLOSE, ..) => {
                app.close();
                return Ok(());
            }
            _ => {}
        }
    }
}

fn finish(stop: Stop) -> Result<(), Failure> {
    match stop {
        Stop::Finished => Ok(()),
        Stop::Crashed(trace) => Err(trace),
    }
}
