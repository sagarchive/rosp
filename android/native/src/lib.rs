//! JNI entry points for the ROSP Android app.
//!
//! The library is `no_std` and calls the kernel only to reserve memory, so it
//! needs nothing from the NDK. The Java side calls it from one thread; a lock
//! turns any other use into a no-op.

#![no_std]

extern crate alloc;

mod memory;

use alloc::{string::String, vec::Vec};
use core::cell::UnsafeCell;
use core::ffi::c_void;
use core::sync::atomic::{AtomicBool, Ordering};
use rosp_embed::{Request, Session};
use rosp_ui::Canvas;

/// `JNIEnv*`: a pointer to a pointer to the function table.
type Env = *mut *const [*const c_void; 233];
/// A local reference such as `jbyteArray`, valid during the call it came with.
type Array = *mut c_void;

/// Positions in the JNI function table, fixed by the JNI specification.
const GET_ARRAY_LENGTH: usize = 171;
const NEW_BYTE_ARRAY: usize = 176;
const GET_BYTE_REGION: usize = 200;
const SET_BYTE_REGION: usize = 208;
const SET_INT_REGION: usize = 211;

/// Look up a JNI function as the given type.
macro_rules! jni {
    ($env:expr, $index:expr, fn($($arg:ty),*) $(-> $ret:ty)?) => {{
        // SAFETY: `env` is valid for the current call, and the caller names the
        // signature the specification gives for this index.
        unsafe {
            core::mem::transmute::<*const c_void, extern "system" fn(Env, $($arg),*) $(-> $ret)?>(
                (**$env)[$index],
            )
        }
    }};
}

fn bytes(env: Env, array: Array) -> Vec<u8> {
    if array.is_null() {
        return Vec::new();
    }
    let len = jni!(env, GET_ARRAY_LENGTH, fn(Array) -> i32)(env, array).max(0);
    let mut out = alloc::vec![0u8; len as usize];
    let get = jni!(env, GET_BYTE_REGION, fn(Array, i32, i32, *mut u8));
    get(env, array, 0, len, out.as_mut_ptr());
    out
}

fn byte_array(env: Env, data: &[u8]) -> Array {
    let len = i32::try_from(data.len()).unwrap_or(i32::MAX);
    let array = jni!(env, NEW_BYTE_ARRAY, fn(i32) -> Array)(env, len);
    if !array.is_null() {
        let set = jni!(env, SET_BYTE_REGION, fn(Array, i32, i32, *const u8));
        set(env, array, 0, len, data.as_ptr());
    }
    array
}

struct State {
    session: Session,
    canvas: Canvas,
}

struct Global {
    busy: AtomicBool,
    state: UnsafeCell<Option<State>>,
}

// SAFETY: `state` is only reached through `with`, which admits one thread.
unsafe impl Sync for Global {}

static GLOBAL: Global = Global {
    busy: AtomicBool::new(false),
    state: UnsafeCell::new(None),
};

/// Run `f` on the state, unless another call is in progress.
fn with<R: Default>(f: impl FnOnce(&mut Option<State>) -> R) -> R {
    if GLOBAL.busy.swap(true, Ordering::Acquire) {
        return R::default();
    }
    // SAFETY: `busy` was clear, so nobody else holds a reference.
    let result = f(unsafe { &mut *GLOBAL.state.get() });
    GLOBAL.busy.store(false, Ordering::Release);
    result
}

fn session<R: Default>(f: impl FnOnce(&mut Session) -> R) -> R {
    with(|state| {
        state
            .as_mut()
            .map(|s| f(&mut s.session))
            .unwrap_or_default()
    })
}

/// `static native void start(int width, int height, float density)`
#[unsafe(no_mangle)]
extern "system" fn Java_org_rosp_app_Native_start(_: Env, _: Array, w: i32, h: i32, density: f32) {
    let (w, h) = (w.clamp(1, 8192), h.clamp(1, 8192));
    with(|state| {
        *state = Some(State {
            session: Session::new(w, h, density),
            canvas: Canvas::new(w, h),
        });
    });
}

/// `static native void bundle(byte[] label, byte[] apk)`
#[unsafe(no_mangle)]
extern "system" fn Java_org_rosp_app_Native_bundle(env: Env, _: Array, label: Array, apk: Array) {
    let (label, apk) = (bytes(env, label), bytes(env, apk));
    session(|s| s.bundle(&String::from_utf8_lossy(&label), apk));
}

/// `static native void open(byte[] apk)`
#[unsafe(no_mangle)]
extern "system" fn Java_org_rosp_app_Native_open(env: Env, _: Array, apk: Array) {
    let apk = bytes(env, apk);
    session(|s| s.open(apk));
}

/// `static native boolean close()`: false if the launcher was showing.
#[unsafe(no_mangle)]
extern "system" fn Java_org_rosp_app_Native_close(_: Env, _: Array) -> u8 {
    session(|s| s.close() as u8)
}

/// `static native boolean tap(int x, int y)`: true to pick an APK.
#[unsafe(no_mangle)]
extern "system" fn Java_org_rosp_app_Native_tap(_: Env, _: Array, x: i32, y: i32) -> u8 {
    session(|s| (s.tap(x, y) == Some(Request::PickApk)) as u8)
}

/// `static native boolean frame(long now, int[] pixels)`: advance the clock and
/// draw. False if nothing changed.
#[unsafe(no_mangle)]
extern "system" fn Java_org_rosp_app_Native_frame(
    env: Env,
    _: Array,
    now: i64,
    pixels: Array,
) -> u8 {
    with(|state| {
        let Some(State { session, canvas }) = state else {
            return 0;
        };
        session.tick(now.max(0) as u64);
        if pixels.is_null() || !session.dirty() {
            return 0;
        }
        session.draw(canvas);
        let len = canvas.pixels.len() as i32;
        if jni!(env, GET_ARRAY_LENGTH, fn(Array) -> i32)(env, pixels) != len {
            return 0;
        }
        let set = jni!(env, SET_INT_REGION, fn(Array, i32, i32, *const u32));
        set(env, pixels, 0, len, canvas.pixels.as_ptr());
        1
    })
}

/// `static native byte[] log()`: UTF-8 log text since the last call.
#[unsafe(no_mangle)]
extern "system" fn Java_org_rosp_app_Native_log(env: Env, _: Array) -> Array {
    let log = session(|s| s.take_log());
    byte_array(env, log.as_bytes())
}

/// A panic here is a bug in ROSP. There is no way to unwind into Java, so end
/// the process; Android shows its usual dialog.
#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    memory::abort()
}

/// Prebuilt copies of the core library refer to this unwinding hook, which is
/// never called because panics abort.
#[unsafe(no_mangle)]
extern "C" fn rust_eh_personality() {}

/// The same, for code that would clean up and keep unwinding.
#[cfg(target_os = "android")]
#[unsafe(no_mangle)]
extern "C" fn _Unwind_Resume() -> ! {
    memory::abort()
}
