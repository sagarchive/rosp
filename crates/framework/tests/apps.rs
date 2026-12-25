//! Launches the fixture APKs and drives them as a user would.

use rosp_dalvik::{Host, VmConfig};
use rosp_framework::{App, Stop, Window};
use rosp_ui::{Canvas, Rect};
use std::{cell::RefCell, rc::Rc};

const HELLO: &[u8] = include_bytes!("../../../tests/fixtures/apps/hello.apk");
const COUNTER: &[u8] = include_bytes!("../../../tests/fixtures/apps/counter.apk");
const SCREEN: Rect = Rect::new(0, 0, 480, 800);
const WINDOW: Window = Window {
    bounds: SCREEN,
    density: 1.5,
};

#[derive(Clone, Default)]
struct Phone {
    log: Rc<RefCell<String>>,
    clock: Rc<RefCell<u64>>,
}

impl Host for Phone {
    fn write(&mut self, bytes: &[u8]) {
        self.log
            .borrow_mut()
            .push_str(core::str::from_utf8(bytes).unwrap());
    }
    fn millis(&mut self) -> u64 {
        *self.clock.borrow()
    }
}

fn launch(apk: &[u8], phone: &Phone) -> App {
    let host = Box::new(phone.clone());
    match App::launch(apk.to_vec(), host, VmConfig::default(), WINDOW).unwrap() {
        Ok(app) => app,
        Err(stop) => panic!("{stop:?}"),
    }
}

/// Draw, and keep a PNG for people to look at.
fn draw(app: &mut App, name: &str) -> Canvas {
    let mut canvas = Canvas::new(SCREEN.w, SCREEN.h);
    app.draw(&mut canvas).unwrap();
    let path = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
    let file = std::fs::File::create(path).unwrap();
    let mut png = png::Encoder::new(file, SCREEN.w as u32, SCREEN.h as u32);
    png.set_color(png::ColorType::Rgb);
    let rgb: Vec<u8> = canvas
        .pixels
        .iter()
        .flat_map(|p| [(p >> 16) as u8, (p >> 8) as u8, *p as u8])
        .collect();
    png.write_header().unwrap().write_image_data(&rgb).unwrap();
    canvas
}

#[test]
fn inflates_a_layout_and_handles_xml_clicks() {
    let phone = Phone::default();
    let mut app = launch(HELLO, &phone);
    assert_eq!(*phone.log.borrow(), "I/Hello: onCreate org.rosp.hello\n");
    assert_eq!(app.visible_text(), ["Hello from an XML layout", "Tap me"]);

    let before = draw(&mut app, "hello.png");
    // android:textColor="@color/accent" reached the screen.
    assert!(before.pixels.contains(&0xFF1B7F5C));
    assert!(!app.dirty());

    app.tap(240, 147).unwrap();
    assert!(app.dirty());
    assert_eq!(app.visible_text()[0], "Tap me x1");
    assert!(draw(&mut app, "hello-tapped.png").pixels != before.pixels);

    app.tap(240, 700).unwrap(); // empty space
    assert_eq!(app.visible_text()[0], "Tap me x1");
}

#[test]
fn runs_listeners_collections_and_timers() {
    let phone = Phone::default();
    let mut app = launch(COUNTER, &phone);
    draw(&mut app, "counter-start.png");
    let y = (0..800).find(|&y| {
        app.tap(240, y).unwrap();
        app.visible_text()[0] == "Count: 1"
    });
    let y = y.expect("no button found") + 10;
    for _ in 0..3 {
        app.tap(240, y).unwrap();
    }
    assert_eq!(app.visible_text()[0], "Count: 4");
    app.tap(240, y + 60).unwrap();
    assert_eq!(app.visible_text()[0], "Count: 2");
    assert_eq!(app.visible_text()[3], "History: 1 2 3 4 2\nUptime: 0s");

    assert_eq!(app.next_timer(), Some(1000));
    for ms in (0..=3000).step_by(500) {
        *phone.clock.borrow_mut() = ms;
        app.tick().unwrap();
    }
    assert!(app.visible_text()[3].ends_with("Uptime: 3s"));
    draw(&mut app, "counter.png");
    app.close();
}

#[test]
fn tampered_apk_does_not_run() {
    let mut apk = HELLO.to_vec();
    let at = apk.len() / 2;
    apk[at] ^= 1;
    let host = Box::new(Phone::default());
    assert!(App::launch(apk, host, VmConfig::default(), WINDOW).is_err());
}

#[test]
fn heap_limit_stops_the_app_not_the_host() {
    let config = VmConfig {
        heap_limit: 1 << 10,
        ..VmConfig::default()
    };
    let host = Box::new(Phone::default());
    let stop = App::launch(COUNTER.to_vec(), host, config, WINDOW)
        .unwrap()
        .err();
    match stop {
        Some(Stop::Crashed(text)) => assert!(text.contains("OutOfMemoryError"), "{text}"),
        other => panic!("{other:?}"),
    }
}
