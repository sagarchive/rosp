//! ROSP inside another program's window: a launcher and one app at a time.
//!
//! The host supplies the time, taps and a pixel buffer. There is no kernel
//! here, so apps are isolated only by the runtime. They cannot reach files, the
//! network or the host, because no such API exists in the framework.

#![no_std]
#![forbid(unsafe_code)]

extern crate alloc;

use alloc::{boxed::Box, format, rc::Rc, string::String, vec::Vec};
use core::cell::{Cell, RefCell};
use rosp_dalvik::{Host, VmConfig};
use rosp_framework::{App, Stop, Window};
use rosp_ui::{Canvas, Color, Rect, Text};

const INK: Color = 0xFFF2F4F8;
const DIM: Color = 0xFF9AA3B2;
const BASE: Color = 0xFF10141C;
const BAD: Color = 0xFFE5604D;
const TINTS: [Color; 4] = [0xFF1B7F5C, 0xFF1A5AC8, 0xFF9A4BC0, 0xFFC0762B];

const COLUMNS: i32 = 4;
/// Most log text kept between calls to [`Session::take_log`].
const LOG_LIMIT: usize = 64 << 10;

const CONFIG: VmConfig = VmConfig {
    heap_limit: 64 << 20,
    max_depth: 1000,
    max_steps: u64::MAX,
};

/// Something the host must do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Request {
    /// Let the user choose an APK, then call [`Session::open`].
    PickApk,
}

#[derive(Clone, Default)]
struct Shared {
    now: Rc<Cell<u64>>,
    log: Rc<RefCell<String>>,
}

impl Host for Shared {
    fn write(&mut self, bytes: &[u8]) {
        let mut log = self.log.borrow_mut();
        log.push_str(&String::from_utf8_lossy(bytes));
        if log.len() > LOG_LIMIT {
            log.clear();
            log.push_str("(log overflowed)\n");
        }
    }

    fn millis(&mut self) -> u64 {
        self.now.get()
    }
}

struct Icon {
    label: String,
    apk: Vec<u8>,
}

pub struct Session {
    window: Window,
    shared: Shared,
    icons: Vec<Icon>,
    app: Option<App>,
    /// Shown on the launcher: how the last app ended, if badly.
    message: String,
    text: Text,
    dirty: bool,
}

impl Session {
    pub fn new(width: i32, height: i32, density: f32) -> Self {
        Session {
            window: Window {
                bounds: Rect::new(0, 0, width, height),
                density: density.clamp(0.5, 6.0),
            },
            shared: Shared::default(),
            icons: Vec::new(),
            app: None,
            message: String::new(),
            text: Text::new(),
            dirty: true,
        }
    }

    /// Add an app to the launcher.
    pub fn bundle(&mut self, label: &str, apk: Vec<u8>) {
        let label = label.into();
        self.icons.push(Icon { label, apk });
        self.dirty = true;
    }

    /// Verify and start an APK. A failure is shown on the launcher.
    pub fn open(&mut self, apk: Vec<u8>) {
        self.close();
        self.message.clear();
        let host = Box::new(self.shared.clone());
        match App::launch(apk, host, CONFIG, self.window) {
            Ok(Ok(app)) => self.app = Some(app),
            Ok(Err(stop)) => self.stopped(stop),
            Err(e) => self.message = format!("Not started: {e}"),
        }
        self.dirty = true;
    }

    /// Return to the launcher. False if it was already showing.
    pub fn close(&mut self) -> bool {
        self.dirty = true;
        match self.app.take() {
            Some(app) => app.close(),
            None => return false,
        }
        true
    }

    fn stopped(&mut self, stop: Stop) {
        if let Stop::Crashed(trace) = stop {
            self.shared.write(trace.as_bytes());
            self.message = format!("The app stopped.\n{trace}");
        }
        self.app = None;
        self.dirty = true;
    }

    fn settle(&mut self, result: Option<Result<(), Stop>>) {
        if let Some(Err(stop)) = result {
            self.stopped(stop);
        }
    }

    /// Advance the clock and run timers.
    pub fn tick(&mut self, now: u64) {
        self.shared.now.set(now);
        let result = self.app.as_mut().map(App::tick);
        self.settle(result);
    }

    pub fn tap(&mut self, x: i32, y: i32) -> Option<Request> {
        if self.app.is_some() {
            let result = self.app.as_mut().map(|app| app.tap(x, y));
            self.settle(result);
            return None;
        }
        let hit = (0..=self.icons.len()).find(|i| self.place(*i).contains(x, y))?;
        match self.icons.get(hit) {
            Some(icon) => self.open(icon.apk.clone()),
            None => return Some(Request::PickApk),
        }
        None
    }

    /// Whether [`Session::draw`] would show something new.
    pub fn dirty(&mut self) -> bool {
        self.dirty || self.app.as_mut().is_some_and(App::dirty)
    }

    /// Draw the whole window.
    pub fn draw(&mut self, canvas: &mut Canvas) {
        self.dirty = false;
        let result = self.app.as_mut().map(|app| app.draw(canvas));
        self.settle(result);
        if self.app.is_none() {
            self.launcher(canvas);
        }
    }

    /// Text shown by the running app.
    pub fn visible_text(&mut self) -> Vec<String> {
        self.app.as_mut().map(App::visible_text).unwrap_or_default()
    }

    pub fn message(&self) -> &str {
        &self.message
    }

    /// What apps and the runtime have logged since the last call.
    pub fn take_log(&mut self) -> String {
        self.shared.log.take()
    }

    fn dp(&self, v: f32) -> i32 {
        (v * self.window.density + 0.5) as i32
    }

    fn place(&self, slot: usize) -> Rect {
        let (slot, size) = (slot as i32, self.dp(52.0));
        let cell = self.window.bounds.w / COLUMNS;
        let x = slot % COLUMNS * cell + (cell - size) / 2;
        let y = self.dp(92.0) + slot / COLUMNS * self.dp(88.0);
        Rect::new(x, y, size, size)
    }

    fn launcher(&mut self, canvas: &mut Canvas) {
        let bounds = self.window.bounds;
        canvas.fill(bounds, BASE);
        let [margin, title, small] = [18.0, 26.0, 12.0].map(|v| self.dp(v));
        let big = title as u32;
        self.text
            .draw(canvas, "ROSP", margin, self.dp(32.0), big, INK);
        for i in 0..=self.icons.len() {
            let at = self.place(i);
            let (label, letter, tint) = match self.icons.get(i) {
                Some(icon) => {
                    let letter = icon.label.chars().take(1).collect();
                    (icon.label.as_str(), letter, TINTS[i % TINTS.len()])
                }
                None => ("Open APK", String::from("+"), 0xFF3A4456),
            };
            canvas.fill_round(at, at.w / 4, tint);
            let x = at.x + (at.w - self.text.width(&letter, big)) / 2;
            let y = at.y + (at.h - self.text.line_height(big)) / 2;
            self.text.draw(canvas, &letter, x, y, big, 0xFFFFFFFF);
            let x = at.x + (at.w - self.text.width(label, small as u32)) / 2;
            let y = at.y + at.h + self.dp(6.0);
            self.text.draw(canvas, label, x, y, small as u32, INK);
        }
        let mut y = self.place(self.icons.len()).y + self.dp(104.0);
        let note = if self.message.is_empty() {
            "Apps here run on ROSP's own runtime, not on Android's."
        } else {
            &self.message
        };
        let color = if self.message.is_empty() { DIM } else { BAD };
        let lines = self.text.wrap(note, small as u32, bounds.w - 2 * margin);
        for line in lines {
            self.text
                .draw(canvas, &line, margin, y, small as u32, color);
            y += self.text.line_height(small as u32);
        }
    }
}
