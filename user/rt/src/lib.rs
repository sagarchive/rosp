//! User-space runtime: entry point, system calls, heap and logging.

#![no_std]

extern crate alloc;

use alloc::{string::String, vec::Vec};
use core::arch::asm;
use core::cell::UnsafeCell;
use core::fmt;
use linked_list_allocator::Heap;
pub use rosp_abi as abi;
use rosp_abi::{Call, Error, Flow, MAX_MESSAGE, MessageInfo, layout};

pub type Result<T> = core::result::Result<T, Error>;

/// Define the program's entry point.
#[macro_export]
macro_rules! main {
    ($main:path) => {
        #[unsafe(no_mangle)]
        extern "C" fn _start(arg_len: usize) -> ! {
            let main: fn(&'static str) -> i32 = $main;
            $crate::exit(main($crate::arguments(arg_len)))
        }
    };
}

/// The argument string the kernel placed in this process.
pub fn arguments(len: usize) -> &'static str {
    // SAFETY: the kernel maps this page read-only for the process's lifetime
    // and passes the length it wrote.
    let bytes = unsafe { core::slice::from_raw_parts(layout::ARGS as *const u8, len.min(4096)) };
    core::str::from_utf8(bytes).unwrap_or("")
}

/// Make a raw system call.
///
/// # Safety
/// Pointer arguments must be valid for what the call does with them.
pub unsafe fn raw(number: u64, a: [u64; 6]) -> Result<u64> {
    let result: u64;
    // SAFETY: the kernel preserves every register except x0.
    unsafe {
        asm!("svc #0",
            in("x8") number,
            inlateout("x0") a[0] => result,
            in("x1") a[1], in("x2") a[2], in("x3") a[3], in("x4") a[4], in("x5") a[5],
            options(nostack));
    }
    match result as i64 {
        e @ -100..=-1 => Err(Error::from_code(-e)),
        _ => Ok(result),
    }
}

fn call(call: Call, args: &[u64]) -> Result<u64> {
    let mut all = [0; 6];
    all[..args.len()].copy_from_slice(args);
    // SAFETY: the safe wrappers below pass pointers derived from references
    // with matching lengths. The kernel checks them again.
    unsafe { raw(call as u64, all) }
}

fn ptr<T: ?Sized>(at: *const T) -> u64 {
    at as *const u8 as u64
}

/// Address of memory the kernel will write.
fn ptr_mut<T: ?Sized>(at: *mut T) -> u64 {
    at as *mut u8 as u64
}

// ---- heap ----

/// Small blocks come from per-size free lists in constant time. Large ones, and
/// the chunks that small ones are cut from, come from a first-fit heap.
struct State {
    large: Heap,
    /// Heads of the free lists; each free block holds the next one's address.
    free: [*mut u8; CLASSES.len()],
}

struct Allocator(UnsafeCell<State>);

// SAFETY: processes are single-threaded.
unsafe impl Sync for Allocator {}

const GROW: usize = 1 << 20;
const CHUNK: usize = 32 << 10;
const CLASSES: [usize; 12] = [16, 32, 48, 64, 96, 128, 192, 256, 384, 512, 768, 1024];

/// Free list for a layout, if it is small and needs no unusual alignment.
fn class(layout: &core::alloc::Layout) -> Option<usize> {
    if layout.align() > 16 || layout.size() > 1024 {
        return None;
    }
    CLASSES.iter().position(|size| layout.size() <= *size)
}

impl State {
    fn allocate_large(&mut self, layout: core::alloc::Layout) -> *mut u8 {
        if let Ok(p) = self.large.allocate_first_fit(layout) {
            return p.as_ptr();
        }
        let bytes = (layout.size() + layout.align() + 64).next_multiple_of(GROW);
        let Ok(start) = call(Call::Grow, &[bytes as u64]) else {
            return core::ptr::null_mut();
        };
        // SAFETY: the kernel returned zeroed pages right after the last ones.
        unsafe {
            if self.large.size() == 0 {
                self.large.init(start as *mut u8, bytes);
            } else {
                self.large.extend(bytes);
            }
        }
        self.large
            .allocate_first_fit(layout)
            .map_or(core::ptr::null_mut(), |p| p.as_ptr())
    }

    /// Cut a new chunk into blocks of one class.
    fn refill(&mut self, class: usize) -> bool {
        let Ok(layout) = core::alloc::Layout::from_size_align(CHUNK, 16) else {
            return false;
        };
        let chunk = self.allocate_large(layout);
        if chunk.is_null() {
            return false;
        }
        let size = CLASSES[class];
        for i in (0..CHUNK / size).rev() {
            // SAFETY: block `i` lies inside the chunk, is 16-byte aligned and
            // at least 16 bytes, and nothing else uses it.
            unsafe {
                let block = chunk.add(i * size);
                block.cast::<*mut u8>().write(self.free[class]);
                self.free[class] = block;
            }
        }
        true
    }
}

// SAFETY: blocks are disjoint and at least as large and aligned as asked. A
// layout always maps to the same class, so `dealloc` returns a block to the
// list it came from.
unsafe impl core::alloc::GlobalAlloc for Allocator {
    unsafe fn alloc(&self, layout: core::alloc::Layout) -> *mut u8 {
        // SAFETY: single-threaded and not reentrant.
        let state = unsafe { &mut *self.0.get() };
        let Some(class) = class(&layout) else {
            return state.allocate_large(layout);
        };
        if state.free[class].is_null() && !state.refill(class) {
            return core::ptr::null_mut();
        }
        let block = state.free[class];
        // SAFETY: a block on the list holds the address of the next.
        state.free[class] = unsafe { block.cast::<*mut u8>().read() };
        block
    }

    unsafe fn dealloc(&self, at: *mut u8, layout: core::alloc::Layout) {
        // SAFETY: as for `alloc`.
        let state = unsafe { &mut *self.0.get() };
        match (class(&layout), core::ptr::NonNull::new(at)) {
            (Some(class), Some(_)) => {
                // SAFETY: the caller gives the block back, so it is ours.
                unsafe { at.cast::<*mut u8>().write(state.free[class]) };
                state.free[class] = at;
            }
            // SAFETY: the caller passes what `allocate_large` returned.
            (None, Some(p)) => unsafe { state.large.deallocate(p, layout) },
            (_, None) => {}
        }
    }
}

#[global_allocator]
static HEAP: Allocator = Allocator(UnsafeCell::new(State {
    large: Heap::empty(),
    free: [core::ptr::null_mut(); CLASSES.len()],
}));

#[panic_handler]
fn panic(info: &core::panic::PanicInfo) -> ! {
    println!("panic: {info}");
    exit(101)
}

// ---- logging ----

/// Write one log line, atomically with respect to other processes.
pub fn log(args: fmt::Arguments) {
    let mut line = alloc::format!("{args}");
    line.push('\n');
    log_bytes(line.as_bytes());
}

pub fn log_bytes(bytes: &[u8]) {
    for part in bytes.chunks(4096) {
        let _ = call(Call::Log, &[ptr(part), part.len() as u64]);
    }
}

#[macro_export]
macro_rules! println {
    ($($arg:tt)*) => { $crate::log(format_args!($($arg)*)) };
}

/// The end of the system log, at most `len` bytes. System only.
pub fn log_tail(len: usize) -> Result<Vec<u8>> {
    let mut out = alloc::vec![0; len];
    let got = call(Call::LogRead, &[ptr_mut(&mut out[..]), len as u64])? as usize;
    out.truncate(got);
    Ok(out)
}

/// Turn the machine off, or restart it. System only; returns only on error.
pub fn power(restart: bool) -> Result<()> {
    call(Call::Power, &[restart as u64]).map(|_| ())
}

// ---- processes and time ----

pub fn exit(code: i32) -> ! {
    loop {
        let _ = call(Call::Exit, &[code as u32 as u64]);
    }
}

pub fn sleep(ms: u64) {
    let _ = call(Call::Sleep, &[ms]);
}

/// Milliseconds since boot.
pub fn millis() -> u64 {
    call(Call::Time, &[]).unwrap_or(0)
}

pub fn random(out: &mut [u8]) -> Result<()> {
    for part in out.chunks_mut(4096) {
        call(Call::Random, &[ptr_mut(part), part.len() as u64])?;
    }
    Ok(())
}

pub fn spawn(program: &str, uid: u32, arg: &str) -> Result<u32> {
    let (p, a) = (program.as_bytes(), arg.as_bytes());
    let args = [ptr(p), p.len() as u64, uid as u64, ptr(a), a.len() as u64];
    call(Call::Spawn, &args).map(|pid| pid as u32)
}

pub fn kill(pid: u32) -> Result<()> {
    call(Call::Kill, &[pid as u64]).map(|_| ())
}

/// Free pages, total pages, processes.
pub fn stats() -> [u64; 3] {
    let mut out = [0; 3];
    let _ = call(Call::Stats, &[ptr_mut(&mut out), 3]);
    out
}

// ---- files and storage ----

pub fn read_file(name: &str) -> Result<Vec<u8>> {
    let size = call(Call::FileSize, &[ptr(name), name.len() as u64])? as usize;
    let mut data = alloc::vec![0; size];
    let args = [
        ptr(name),
        name.len() as u64,
        0,
        ptr_mut(&mut data[..]),
        size as u64,
    ];
    let n = call(Call::FileRead, &args)?;
    data.truncate(n as usize);
    Ok(data)
}

/// Names of every file in the system image.
pub fn files() -> Vec<String> {
    let mut buf = [0u8; 256];
    (0..)
        .map_while(|i| {
            call(Call::FileName, &[i, ptr_mut(&mut buf), 256])
                .ok()
                .map(|n| String::from_utf8_lossy(&buf[..n as usize]).into_owned())
        })
        .collect()
}

pub fn store(key: &str, value: &[u8]) -> Result<()> {
    let args = [ptr(key), key.len() as u64, ptr(value), value.len() as u64];
    call(Call::StorePut, &args).map(|_| ())
}

pub fn load(key: &str) -> Result<Vec<u8>> {
    let mut data = alloc::vec![0; 32 << 10];
    let args = [
        ptr(key),
        key.len() as u64,
        ptr_mut(&mut data[..]),
        data.len() as u64,
    ];
    let n = call(Call::StoreGet, &args)?;
    data.truncate(n as usize);
    Ok(data)
}

// ---- messages ----

pub fn register(service: &str) -> Result<()> {
    call(Call::Register, &[ptr(service), service.len() as u64]).map(|_| ())
}

/// Send a request to a service and wait for its reply.
pub fn request(service: &str, message: &[u8]) -> Result<Vec<u8>> {
    let mut reply = alloc::vec![0; MAX_MESSAGE];
    let args = [
        ptr(service),
        service.len() as u64,
        ptr(message),
        message.len() as u64,
        ptr_mut(&mut reply[..]),
        MAX_MESSAGE as u64,
    ];
    let n = call(Call::Request, &args)?;
    reply.truncate(n as usize);
    Ok(reply)
}

/// Send a one-way message.
pub fn send(pid: u32, code: u32, message: &[u8]) -> Result<()> {
    let args = [pid as u64, code as u64, ptr(message), message.len() as u64];
    call(Call::Send, &args).map(|_| ())
}

/// Wait up to `timeout` ms for a message.
pub fn receive(timeout: u64) -> Result<(MessageInfo, Vec<u8>)> {
    let mut info = MessageInfo::default();
    let mut body = alloc::vec![0; MAX_MESSAGE];
    let args = [
        ptr_mut(&mut info),
        ptr_mut(&mut body[..]),
        MAX_MESSAGE as u64,
        timeout,
    ];
    let n = call(Call::Receive, &args)?;
    body.truncate(n as usize);
    Ok((info, body))
}

pub fn reply(token: u64, message: &[u8]) -> Result<()> {
    call(Call::Reply, &[token, ptr(message), message.len() as u64]).map(|_| ())
}

// ---- pixels ----

/// Memory shared with another process.
pub struct Shared {
    pub handle: u32,
    address: u64,
    words: usize,
}

impl Shared {
    pub fn create(words: usize) -> Result<Self> {
        let mut info = [0u64; 2];
        call(Call::SharedCreate, &[words as u64 * 4, ptr_mut(&mut info)])?;
        Ok(Shared {
            handle: info[0] as u32,
            address: info[1],
            words,
        })
    }

    pub fn grant(&self, service: &str) -> Result<()> {
        let args = [self.handle as u64, ptr(service), service.len() as u64];
        call(Call::SharedGrant, &args).map(|_| ())
    }

    pub fn write(&mut self, words: &[u32]) {
        let n = words.len().min(self.words);
        // SAFETY: mapped writable with `self.words` words. Readers in other
        // processes may see a partial frame, which is only pixels.
        unsafe { (self.address as *mut u32).copy_from_nonoverlapping(words.as_ptr(), n) };
    }
}

/// Memory another process shared with us, mapped read-only.
pub struct View {
    handle: u32,
    address: u64,
    /// Size according to the kernel, not the peer.
    words: usize,
}

impl View {
    pub fn open(handle: u32) -> Result<Self> {
        let mut info = [0u64; 2];
        call(Call::SharedMap, &[handle as u64, ptr_mut(&mut info)])?;
        Ok(View {
            handle,
            address: info[0],
            words: info[1] as usize / 4,
        })
    }

    pub fn words(&self) -> usize {
        self.words
    }

    /// Copy words from `offset`. False if the range is not all shared.
    pub fn read(&self, offset: usize, out: &mut [u32]) -> bool {
        if offset
            .checked_add(out.len())
            .is_none_or(|end| end > self.words)
        {
            return false;
        }
        // SAFETY: in range, checked above. The peer may write at the same time,
        // so this is a plain copy and the result is only pixels.
        unsafe {
            let from = (self.address as *const u32).add(offset);
            core::ptr::copy_nonoverlapping(from, out.as_mut_ptr(), out.len());
        }
        true
    }
}

impl Drop for View {
    fn drop(&mut self) {
        let _ = call(Call::SharedClose, &[self.handle as u64]);
    }
}

pub struct Display {
    pub width: usize,
    pub height: usize,
    /// Real pixels to one of ours, across and down. Phones pack two to four
    /// times as many into an inch as the interface is drawn for.
    pub scale: usize,
    /// Real pixels in a row.
    stride: usize,
}

impl Display {
    /// Take over the framebuffer. System only.
    pub fn open() -> Result<Self> {
        let mut info = [0u64; 3];
        call(Call::DisplayMap, &[ptr_mut(&mut info)])?;
        let [width, height] = [info[1] as usize, info[2] as usize];
        let scale = (width / 480).max(1);
        Ok(Display {
            width: width / scale,
            height: height / scale,
            scale,
            stride: width,
        })
    }

    /// Show rows `y..y + height` of a full-size frame.
    pub fn show(&mut self, frame: &[u32], y: usize, height: usize) {
        let end = (y + height).min(self.height);
        for y in y..end {
            let Some(row) = frame.get(y * self.width..(y + 1) * self.width) else {
                return;
            };
            for copy in 0..self.scale {
                let from = (y * self.scale + copy) * self.stride;
                // SAFETY: the framebuffer is mapped writable with `stride`
                // words for each real row. `open` rounded both sizes down, so
                // `scale` times `width` and `height` stay inside it.
                unsafe {
                    let at = (layout::DISPLAY as *mut u32).add(from);
                    if self.scale == 1 {
                        at.copy_from_nonoverlapping(row.as_ptr(), row.len());
                        continue;
                    }
                    for (x, pixel) in row.iter().enumerate() {
                        for i in 0..self.scale {
                            at.add(x * self.scale + i).write(*pixel);
                        }
                    }
                }
            }
        }
        let [y, height] = [y, end.saturating_sub(y)].map(|v| (v * self.scale) as u64);
        let _ = call(Call::DisplayFlush, &[y, height]);
    }
}

// ---- network ----

pub fn resolve(name: &str) -> Result<u32> {
    call(Call::Resolve, &[ptr(name), name.len() as u64]).map(|ip| ip as u32)
}

pub struct Socket(u32);

impl Socket {
    pub fn connect(ip: u32, port: u16) -> Result<Self> {
        call(Call::Connect, &[ip as u64, port as u64]).map(|s| Socket(s as u32))
    }

    pub fn send_all(&mut self, mut data: &[u8]) -> Result<()> {
        while !data.is_empty() {
            let part = &data[..data.len().min(16 << 10)];
            let args = [self.0 as u64, ptr(part), part.len() as u64];
            data = &data[call(Call::SocketSend, &args)? as usize..];
        }
        Ok(())
    }

    /// Next bytes from the peer; empty at end of stream.
    pub fn receive(&mut self) -> Result<Vec<u8>> {
        let mut buf = alloc::vec![0; 16 << 10];
        let args = [self.0 as u64, ptr_mut(&mut buf[..]), buf.len() as u64];
        let n = call(Call::SocketReceive, &args)?;
        buf.truncate(n as usize);
        Ok(buf)
    }
}

impl Drop for Socket {
    fn drop(&mut self) {
        let _ = call(Call::SocketClose, &[self.0 as u64]);
    }
}

/// Allow or refuse network access for a UID. System only.
pub fn set_network(uid: u32, allowed: bool) -> Result<()> {
    call(Call::NetPolicy, &[uid as u64, allowed as u64]).map(|_| ())
}

/// Most recent flows, oldest first. System only.
pub fn flows(count: usize) -> Result<Vec<Flow>> {
    let mut out = alloc::vec![Flow::default(); count.min(256)];
    let n = call(Call::NetFlows, &[ptr_mut(&mut out[..]), out.len() as u64])?;
    out.truncate(n as usize);
    Ok(out)
}
