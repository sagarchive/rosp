//! What the system draws: status and navigation bars, launcher, network panel.

use crate::packages::Package;
use alloc::{format, string::String, vec::Vec};
use rosp_rt::{
    abi::{FLOW_BLOCKED, FLOW_CLOSED, FLOW_DNS, Flow},
    flows, log_tail, millis,
};
use rosp_ui::{Canvas, Color, Rect, Text};

pub const STATUS: i32 = 32;
pub const NAV: i32 = 48;

const INK: Color = 0xFFF2F4F8;
const DIM: Color = 0xFF9AA3B2;
const BASE: Color = 0xFF10141C;
const PANEL: Color = 0xFF1B212D;
const GOOD: Color = 0xFF35C08A;
const BAD: Color = 0xFFE5604D;
const TINTS: [Color; 5] = [0xFF1B7F5C, 0xFF1A5AC8, 0xFF9A4BC0, 0xFFC0762B, 0xFFB23A5E];

const FOCUS: Color = 0xFFFFC53D;

const COLUMNS: i32 = 4;
const ROW: i32 = 56;
const LIST_TOP: i32 = STATUS + 64;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Screen {
    Home,
    Network,
    /// The system log, and turning the machine off.
    Developer,
    App(usize),
    Crashed(usize),
}

/// What a press landed on. Indices are into the package list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hit {
    Nothing,
    Home,
    Network,
    Developer,
    Restart,
    PowerOff,
    Open(usize),
    Close(usize),
    Toggle(usize),
    App(usize),
}

fn icon(canvas: &Canvas, slot: i32) -> Rect {
    let cell = canvas.width / COLUMNS;
    let size = 72;
    let (x, y) = (slot % COLUMNS * cell, slot / COLUMNS * 124);
    Rect::new(x + (cell - size) / 2, STATUS + 110 + y, size, size)
}

fn row(canvas: &Canvas, slot: i32) -> Rect {
    Rect::new(16, LIST_TOP + slot * (ROW + 8), canvas.width - 32, ROW)
}

/// The buttons of the developer screen.
fn power_buttons(canvas: &Canvas) -> [Rect; 2] {
    let (y, w) = (canvas.height - NAV - 68, (canvas.width - 48) / 2);
    [16, 32 + w].map(|x| Rect::new(x, y, w, 52))
}

/// Mark what the volume buttons have selected.
pub fn draw_focus(canvas: &mut Canvas, at: Rect) {
    canvas.outline(at, 4, FOCUS);
}

impl Screen {
    /// Everything that can be pressed, in the order the volume buttons step
    /// through it. `window` is what the visible app reported.
    pub fn targets(&self, canvas: &Canvas, packages: &[Package], window: &[Rect]) -> Vec<Rect> {
        let (width, top) = (canvas.width, canvas.height - NAV);
        let mut out: Vec<Rect> = match self {
            Screen::Home => (0..packages.len() + 2)
                .map(|i| icon(canvas, i as i32))
                .collect(),
            Screen::Network => (0..packages.len())
                .filter(|i| packages[*i].wants_network())
                .map(|i| row(canvas, i as i32))
                .collect(),
            Screen::Developer => power_buttons(canvas).into(),
            Screen::App(_) => window.to_vec(),
            Screen::Crashed(_) => Vec::new(),
        };
        match self {
            Screen::Home => {}
            Screen::App(_) => {
                out.push(Rect::new(0, top, width / 2, NAV));
                out.push(Rect::new(width / 2, top, width - width / 2, NAV));
            }
            _ => out.push(Rect::new(0, top, width, NAV)),
        }
        out
    }

    pub fn hit(&self, canvas: &Canvas, packages: &[Package], x: i32, y: i32) -> Hit {
        if y >= canvas.height - NAV {
            return match self {
                // Left half goes home and keeps the app; right half closes it.
                Screen::App(p) if x > canvas.width / 2 => Hit::Close(*p),
                _ => Hit::Home,
            };
        }
        if y < STATUS {
            return Hit::Network;
        }
        match self {
            Screen::App(p) => Hit::App(*p),
            Screen::Crashed(_) => Hit::Home,
            Screen::Home => (0..packages.len() + 2)
                .find(|i| icon(canvas, *i as i32).contains(x, y))
                .map_or(Hit::Nothing, |i| match i.checked_sub(packages.len()) {
                    None => Hit::Open(i),
                    Some(0) => Hit::Network,
                    Some(_) => Hit::Developer,
                }),
            Screen::Developer => {
                let [restart, off] = power_buttons(canvas);
                match () {
                    _ if restart.contains(x, y) => Hit::Restart,
                    _ if off.contains(x, y) => Hit::PowerOff,
                    _ => Hit::Nothing,
                }
            }
            Screen::Network => (0..packages.len())
                .find(|i| row(canvas, *i as i32).contains(x, y) && packages[*i].wants_network())
                .map_or(Hit::Nothing, Hit::Toggle),
        }
    }

    /// Draw everything except the contents of an app's window, which the caller
    /// has already put in place if `has_window`.
    pub fn draw(
        &self,
        canvas: &mut Canvas,
        text: &mut Text,
        packages: &[Package],
        has_window: bool,
    ) {
        if !has_window {
            canvas.fill(Rect::new(0, 0, canvas.width, canvas.height), BASE);
        }
        match self {
            Screen::Home => home(canvas, text, packages),
            Screen::Network => network(canvas, text, packages),
            Screen::Developer => developer(canvas, text),
            Screen::App(_) if has_window => {}
            Screen::App(p) => {
                let label = format!("Starting {}", packages[*p].manifest.label);
                centered(canvas, text, &label, DIM);
            }
            Screen::Crashed(p) => {
                let label = &packages[*p].manifest.label;
                centered(
                    canvas,
                    text,
                    &format!("{label} stopped. See the system log."),
                    BAD,
                );
            }
        }
        self.bars(canvas, text);
    }

    fn bars(&self, canvas: &mut Canvas, text: &mut Text) {
        let width = canvas.width;
        canvas.fill(Rect::new(0, 0, width, STATUS), PANEL);
        let minutes = millis() / 60_000;
        text.draw(
            canvas,
            &format!("up {}:{:02}", minutes / 60, minutes % 60),
            14,
            7,
            15,
            INK,
        );
        let label = "network";
        let x = width - 14 - text.width(label, 15);
        text.draw(canvas, label, x, 7, 15, DIM);

        let top = canvas.height - NAV;
        canvas.fill(Rect::new(0, top, width, NAV), PANEL);
        let mut button = |label: &str, center: i32| {
            let x = center - text.width(label, 16) / 2;
            text.draw(canvas, label, x, top + 14, 16, INK);
        };
        if let Screen::App(_) = self {
            button("Home", width / 4);
            button("Close", width * 3 / 4);
        } else {
            button("Home", width / 2);
        }
    }
}

fn centered(canvas: &mut Canvas, text: &mut Text, label: &str, color: Color) {
    let x = (canvas.width - text.width(label, 18)) / 2;
    let y = canvas.height / 2;
    text.draw(canvas, label, x, y, 18, color);
}

fn home(canvas: &mut Canvas, text: &mut Text, packages: &[Package]) {
    text.draw(canvas, "ROSP", 24, STATUS + 36, 34, INK);
    let apps = packages.iter().map(|p| p.manifest.label.as_str());
    let labels = apps.chain(["Network", "Developer"]);
    for (i, label) in labels.enumerate() {
        let at = icon(canvas, i as i32);
        let tint = match i < packages.len() {
            true => TINTS[i % TINTS.len()],
            false => 0xFF3A4456,
        };
        canvas.fill_round(at, 18, tint);
        let initial: String = label.chars().take(1).collect();
        let x = at.x + (at.w - text.width(&initial, 34)) / 2;
        text.draw(canvas, &initial, x, at.y + 15, 34, 0xFFFFFFFF);
        let x = at.x + (at.w - text.width(label, 15)) / 2;
        text.draw(canvas, label, x, at.y + at.h + 8, 15, INK);
    }
}

fn developer(canvas: &mut Canvas, text: &mut Text) {
    text.draw(canvas, "Developer", 16, STATUS + 18, 26, INK);
    let buttons = power_buttons(canvas);
    for (at, label) in buttons.into_iter().zip(["Restart", "Power off"]) {
        canvas.fill_round(at, 12, PANEL);
        let x = at.x + (at.w - text.width(label, 16)) / 2;
        text.draw(canvas, label, x, at.y + 16, 16, INK);
    }
    // The end of the log, from the bottom up.
    let log = log_tail(8 << 10).unwrap_or_default();
    let log = String::from_utf8_lossy(&log);
    let mut y = buttons[0].y - 12;
    for line in log.lines().rev() {
        for part in text.wrap(line, 13, canvas.width - 32).iter().rev() {
            y -= 18;
            if y < LIST_TOP {
                return;
            }
            text.draw(canvas, part, 16, y, 13, DIM);
        }
    }
}

fn network(canvas: &mut Canvas, text: &mut Text, packages: &[Package]) {
    text.draw(canvas, "Network", 16, STATUS + 18, 26, INK);
    for (i, p) in packages.iter().enumerate() {
        let at = row(canvas, i as i32);
        canvas.fill_round(at, 12, PANEL);
        text.draw(canvas, &p.manifest.label, at.x + 14, at.y + 8, 16, INK);
        text.draw(canvas, &p.manifest.package, at.x + 14, at.y + 30, 13, DIM);
        let (state, color) = match (p.wants_network(), p.blocked) {
            (false, _) => ("No permission", DIM),
            (true, false) => ("Allowed", GOOD),
            (true, true) => ("Blocked", BAD),
        };
        let x = at.x + at.w - 14 - text.width(state, 16);
        text.draw(canvas, state, x, at.y + 18, 16, color);
    }
    let mut y = row(canvas, packages.len() as i32).y + 8;
    text.draw(canvas, "Recent connections", 16, y, 16, DIM);
    y += 30;
    let recent = flows(12).unwrap_or_default();
    if recent.is_empty() {
        text.draw(canvas, "None since boot", 16, y, 15, INK);
    }
    for flow in recent.iter().rev() {
        let color = if flow.state == FLOW_BLOCKED { BAD } else { INK };
        text.draw(canvas, &describe(flow, packages), 16, y, 14, color);
        y += 24;
    }
}

pub fn describe(flow: &Flow, packages: &[Package]) -> String {
    let [a, b, c, d] = flow.remote_ip.to_be_bytes();
    let app = packages.iter().find(|p| p.uid == flow.uid);
    let app = app.map_or(format!("uid {}", flow.uid), |p| p.manifest.label.clone());
    let detail = match flow.state {
        FLOW_BLOCKED => String::from("blocked"),
        FLOW_DNS => String::from("name lookup"),
        FLOW_CLOSED => format!("closed, {} out, {} in", flow.sent, flow.received),
        _ => format!("open, {} out, {} in", flow.sent, flow.received),
    };
    format!("{app}  {a}.{b}.{c}.{d}:{}  {detail}", flow.remote_port)
}
