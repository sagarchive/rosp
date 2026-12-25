//! System server: installs the bundled apps, runs them, and owns the screen.

#![no_std]
#![no_main]

extern crate alloc;

mod packages;
mod screen;
mod tests;

use alloc::{format, string::String, vec::Vec};
use packages::Package;
use rosp_rt::{
    Display, View,
    abi::{
        EVENT_EXIT, EVENT_KEY, EVENT_POINTER, FIRST_APP_UID, KEY_POWER, KEY_VOLUME_UP, MessageInfo,
        SYSTEM_UID, window,
    },
    kill, millis, power, println, receive, reply, send, set_network, spawn,
};
use rosp_ui::{Canvas, Rect, Text};
use screen::{Hit, NAV, STATUS, Screen};

rosp_rt::main!(main);

struct Running {
    pid: u32,
    /// Index into `packages`.
    package: usize,
    /// Its surface, once it has drawn a frame.
    window: Option<View>,
    /// What can be tapped in it, on the screen.
    targets: Vec<Rect>,
    /// When to stop waiting for a clean exit.
    deadline: Option<u64>,
}

struct System {
    packages: Vec<Package>,
    running: Vec<Running>,
    display: Option<Display>,
    canvas: Canvas,
    text: Text,
    screen: Screen,
    /// Which target the volume buttons selected, once they are used.
    focus: Option<usize>,
    /// Whether the pointer was down in the last report.
    down: bool,
    dirty: bool,
    /// Only the app's window changed.
    window_dirty: bool,
    minute: u64,
}

fn main(argument: &'static str) -> i32 {
    let boots = rosp_rt::load("boots")
        .ok()
        .and_then(|b| b.try_into().ok())
        .map_or(0, u32::from_le_bytes)
        + 1;
    match rosp_rt::store("boots", &boots.to_le_bytes()) {
        Ok(()) => println!("[system] boot number {boots}"),
        Err(e) => println!("[system] no persistent storage: {e}"),
    }
    if let Err(e) = rosp_rt::register(window::SERVICE) {
        println!("[system] window service: {e}");
        return 1;
    }
    let display = Display::open().ok();
    let (w, h) = display.as_ref().map_or((480, 854), |d| (d.width, d.height));
    let mut system = System {
        packages: packages::install(),
        running: Vec::new(),
        display,
        canvas: Canvas::new(w as i32, h as i32),
        text: Text::new(),
        // After a safe start, show what the kernel found.
        screen: match argument {
            "safe" => Screen::Developer,
            _ => Screen::Home,
        },
        focus: None,
        down: false,
        dirty: true,
        window_dirty: false,
        minute: 0,
    };
    for p in &system.packages {
        let _ = set_network(p.uid, p.network_allowed());
    }
    if let Ok(plan) = rosp_rt::read_file("etc/tests") {
        return tests::run(&mut system, &String::from_utf8_lossy(&plan));
    }
    println!("[system] ready after {} ms", millis());
    loop {
        system.step(1000);
    }
}

impl System {
    /// Handle one message or timeout, then draw if anything changed.
    fn step(&mut self, timeout: u64) -> Option<(MessageInfo, Vec<u8>)> {
        if self.dirty {
            self.draw();
        } else if self.window_dirty {
            self.draw_window();
        }
        let message = receive(timeout).ok();
        if let Some((info, body)) = &message {
            self.handle(info, body);
        }
        let now = millis();
        if now / 60_000 != self.minute || matches!(self.screen, Screen::Network | Screen::Developer)
        {
            self.minute = now / 60_000;
            self.dirty = true;
        }
        for r in &self.running {
            if r.deadline.is_some_and(|d| now > d) {
                println!("[system] pid {} did not stop in time", r.pid);
                let _ = kill(r.pid);
            }
        }
        message
    }

    fn handle(&mut self, info: &MessageInfo, body: &[u8]) {
        let mut words = window::words(body);
        let mut next = || words.next().unwrap_or(0);
        if info.pid == 0 {
            match info.code {
                EVENT_EXIT => self.exited(next(), next() as i32),
                EVENT_POINTER => {
                    let scale = self.display.as_ref().map_or(1, |d| d.scale) as u32;
                    let [x, y] = [next(), next()].map(|v| (v / scale) as i32);
                    let down = next() != 0;
                    // Act on the press, once.
                    if down && !self.down {
                        self.press(x, y);
                    }
                    self.down = down;
                }
                EVENT_KEY => self.key(next()),
                _ => {}
            }
            return;
        }
        let done = match next() {
            window::CREATE => self.create(info.pid, next(), next(), next()),
            window::FRAME => self.refresh(info.pid),
            window::READY => true,
            window::TARGETS => self.set_targets(info.pid, words),
            _ => false,
        };
        let _ = reply(info.token, &[done as u8]);
    }

    /// Remember what an app says can be tapped, cut to its window.
    fn set_targets(&mut self, pid: u32, words: impl Iterator<Item = u32>) -> bool {
        let (width, height) = self.app_size();
        let words: Vec<i32> = words.map(|w| w as i32).collect();
        let Some(running) = self.running.iter_mut().find(|r| r.pid == pid) else {
            return false;
        };
        running.targets = words
            .as_chunks::<4>()
            .0
            .iter()
            .take(window::MAX_TARGETS)
            .filter_map(|r| {
                let [x, y] = [r[0].clamp(0, width), r[1].clamp(0, height)];
                let right = r[0].saturating_add(r[2]).clamp(x, width);
                let bottom = r[1].saturating_add(r[3]).clamp(y, height);
                let visible = right - x > 8 && bottom - y > 8;
                visible.then(|| Rect::new(x, y + STATUS, right - x, bottom - y))
            })
            .collect();
        true
    }

    /// Everything that can be pressed right now.
    fn targets(&self) -> Vec<Rect> {
        let window = match self.screen {
            Screen::App(p) => self.running.iter().find(|r| r.package == p),
            _ => None,
        };
        let window = window.map_or(&[][..], |r| &r.targets);
        self.screen.targets(&self.canvas, &self.packages, window)
    }

    /// Volume buttons move through what can be pressed; power presses it.
    fn key(&mut self, key: u32) {
        let targets = self.targets();
        let count = targets.len();
        if count == 0 {
            return;
        }
        self.dirty = true;
        let Some(focus) = self.focus.map(|f| f.min(count - 1)) else {
            // The first button only shows where the selection starts.
            self.focus = Some(0);
            return;
        };
        match key {
            KEY_POWER => {
                let (at, before) = (targets[focus], self.screen);
                self.press(at.x + at.w / 2, at.y + at.h / 2);
                if self.screen != before {
                    self.focus = Some(0);
                }
            }
            KEY_VOLUME_UP => self.focus = Some((focus + count - 1) % count),
            _ => self.focus = Some((focus + 1) % count),
        }
    }

    fn draw_focus(&mut self) {
        let targets = self.targets();
        if let Some(at) = self
            .focus
            .and_then(|f| targets.get(f.min(targets.len() - 1)))
        {
            screen::draw_focus(&mut self.canvas, *at);
        }
    }

    fn app_size(&self) -> (i32, i32) {
        (self.canvas.width, self.canvas.height - STATUS - NAV)
    }

    fn create(&mut self, pid: u32, handle: u32, w: u32, h: u32) -> bool {
        let (width, height) = self.app_size();
        let Some(running) = self.running.iter_mut().find(|r| r.pid == pid) else {
            return false;
        };
        if (w as i32, h as i32) != (width, height) || running.window.is_some() {
            return false;
        }
        let Ok(view) = View::open(handle) else {
            return false;
        };
        // The kernel knows the real size, whatever the app claims.
        if view.words() < (width * height) as usize {
            return false;
        }
        running.window = Some(view);
        self.dirty = true;
        self.refresh(pid)
    }

    fn refresh(&mut self, pid: u32) -> bool {
        let Some(running) = self.running.iter().find(|r| r.pid == pid) else {
            return false;
        };
        if matches!(self.screen, Screen::App(p) if p == running.package) {
            self.window_dirty = true;
        }
        running.window.is_some()
    }

    fn exited(&mut self, pid: u32, code: i32) {
        let Some(i) = self.running.iter().position(|r| r.pid == pid) else {
            return;
        };
        let running = self.running.remove(i);
        let package = running.package;
        if matches!(self.screen, Screen::App(p) if p == package) {
            self.screen = match code {
                0 => Screen::Home,
                _ => Screen::Crashed(package),
            };
        }
        self.dirty = true;
    }

    fn open(&mut self, package: usize) {
        self.screen = Screen::App(package);
        self.dirty = true;
        if self.running.iter().any(|r| r.package == package) {
            return;
        }
        let (w, h) = self.app_size();
        let p = &self.packages[package];
        let arg = format!("{} {w} {h}", p.file);
        match spawn("bin/apphost", p.uid, &arg) {
            Ok(pid) => self.running.push(Running {
                pid,
                package,
                window: None,
                targets: Vec::new(),
                deadline: None,
            }),
            Err(e) => {
                println!("[system] cannot start {}: {e}", p.manifest.package);
                self.screen = Screen::Crashed(package);
            }
        }
    }

    fn press(&mut self, x: i32, y: i32) {
        let hit = self.screen.hit(&self.canvas, &self.packages, x, y);
        match hit {
            Hit::Nothing => {}
            Hit::Home => self.screen = Screen::Home,
            Hit::Network => self.screen = Screen::Network,
            Hit::Developer => self.screen = Screen::Developer,
            Hit::Restart | Hit::PowerOff => {
                let _ = power(hit == Hit::Restart);
            }
            Hit::Open(package) => self.open(package),
            Hit::Toggle(package) => {
                let p = &mut self.packages[package];
                p.set_blocked(!p.blocked);
                let _ = set_network(p.uid, p.network_allowed());
                println!(
                    "[system] network for {}: {}",
                    p.manifest.package,
                    p.network_allowed()
                );
            }
            Hit::Close(package) => {
                if let Some(r) = self.running.iter_mut().find(|r| r.package == package) {
                    let _ = send(r.pid, window::CLOSE, &[]);
                    r.deadline.get_or_insert(millis() + 2000);
                }
                self.screen = Screen::Home;
            }
            Hit::App(package) => {
                let position = [x, y - STATUS].map(|v| (v as u32).to_le_bytes());
                if let Some(r) = self.running.iter().find(|r| r.package == package) {
                    // An app that stops reading its messages just misses taps.
                    let _ = send(r.pid, window::TAP, &position.concat());
                }
                return;
            }
        }
        self.dirty = true;
    }

    /// Copy the visible app's surface into place. False if there is none.
    fn copy_window(&mut self) -> bool {
        let Screen::App(package) = self.screen else {
            return false;
        };
        let (width, height) = self.app_size();
        let running = self.running.iter().find(|r| r.package == package);
        let Some(view) = running.and_then(|r| r.window.as_ref()) else {
            return false;
        };
        let from = (STATUS * width) as usize;
        let area = &mut self.canvas.pixels[from..from + (width * height) as usize];
        view.read(0, area)
    }

    fn draw(&mut self) {
        (self.dirty, self.window_dirty) = (false, false);
        let has_window = self.copy_window();
        self.screen
            .draw(&mut self.canvas, &mut self.text, &self.packages, has_window);
        self.draw_focus();
        if let Some(display) = &mut self.display {
            display.show(&self.canvas.pixels, 0, self.canvas.height as usize);
        }
    }

    /// Update only the app's part of the screen.
    fn draw_window(&mut self) {
        self.window_dirty = false;
        if !self.copy_window() {
            return;
        }
        self.draw_focus();
        if let Some(display) = &mut self.display {
            let height = self.canvas.height - STATUS - NAV;
            display.show(&self.canvas.pixels, STATUS as usize, height as usize);
        }
    }
}

const _: () = assert!(SYSTEM_UID < FIRST_APP_UID);
