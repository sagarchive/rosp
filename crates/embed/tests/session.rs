use rosp_embed::{Request, Session};
use rosp_ui::Canvas;

const HELLO: &[u8] = include_bytes!("../../../tests/fixtures/apps/hello.apk");
const COUNTER: &[u8] = include_bytes!("../../../tests/fixtures/apps/counter.apk");
const UNSIGNED: &[u8] = include_bytes!("../../../tests/fixtures/test.apk");

/// A 1080 x 2340 phone at 420 dpi.
fn session() -> (Session, Canvas) {
    let (w, h) = (1080, 2340);
    let mut session = Session::new(w, h, 2.625);
    session.bundle("Hello", HELLO.to_vec());
    session.bundle("Counter", COUNTER.to_vec());
    (session, Canvas::new(w, h))
}

#[test]
fn opens_an_app_from_the_launcher_and_returns() {
    let (mut s, mut canvas) = session();
    s.draw(&mut canvas);
    assert!(!s.dirty());
    assert_eq!(s.tap(135, 300), None); // first icon
    assert_eq!(s.visible_text(), ["Hello from an XML layout", "Tap me"]);
    s.draw(&mut canvas);
    s.tap(540, 180);
    assert_eq!(s.visible_text()[0], "Tap me x1");
    assert!(s.take_log().contains("I/Hello: onCreate"));
    assert!(s.close() && !s.close());
    assert!(s.visible_text().is_empty());
}

#[test]
fn timers_follow_the_host_clock() {
    let (mut s, mut canvas) = session();
    s.tick(5_000);
    s.tap(405, 300); // second icon
    s.draw(&mut canvas);
    for now in (5_000..=8_100).step_by(100) {
        s.tick(now);
    }
    assert!(s.visible_text()[3].ends_with("Uptime: 3s"));
}

#[test]
fn picking_and_rejecting_apks() {
    let (mut s, mut canvas) = session();
    assert_eq!(s.tap(675, 300), Some(Request::PickApk));
    s.open(UNSIGNED.to_vec());
    assert!(s.message().contains("Not started"), "{}", s.message());
    s.open(b"not an apk".to_vec());
    assert!(s.message().contains("Not started"));
    s.draw(&mut canvas);
    s.open(HELLO.to_vec());
    assert!(s.message().is_empty() && !s.visible_text().is_empty());
}
