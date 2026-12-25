//! Contract between the kernel and user space.
//!
//! A system call is `svc #0` with the number in `x8` and arguments in
//! `x0..=x5`. The result is in `x0`: a value, or a negated [`Error`].

#![no_std]
#![forbid(unsafe_code)]

/// UID of the system server. Apps start at [`FIRST_APP_UID`].
pub const SYSTEM_UID: u32 = 1000;
pub const FIRST_APP_UID: u32 = 10_000;

/// Largest IPC message.
pub const MAX_MESSAGE: usize = 4096;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u64)]
pub enum Call {
    /// `(code)`
    Exit = 0,
    /// `(ptr, len)`: write to the system log.
    Log = 1,
    /// `(ms)`: sleep; 0 yields.
    Sleep = 2,
    /// `() -> ms since boot`
    Time = 3,
    /// `(bytes) -> start`: grow the heap by whole pages, zeroed.
    Grow = 4,
    /// `(ptr, len)`: fill with random bytes.
    Random = 5,
    /// `(name, len) -> size` of a file in the system image.
    FileSize = 6,
    /// `(name, len, offset, buf, cap) -> bytes read`
    FileRead = 7,
    /// `(index, buf, cap) -> name length`, or `NotFound` past the end.
    FileName = 8,
    /// `(name, len)`: receive messages sent to this service name. System only.
    Register = 9,
    /// `(name, len, msg, len, reply, cap) -> reply length`. Blocks.
    Request = 10,
    /// `(pid, code, msg, len)`: one-way message. System only.
    Send = 11,
    /// `(info: *mut MessageInfo, buf, cap, timeout_ms) -> length`
    Receive = 12,
    /// `(token, msg, len)`
    Reply = 13,
    /// `(name, len, uid, arg, len) -> pid`: run a program. System only.
    Spawn = 14,
    /// `(pid)`. System only.
    Kill = 15,
    /// `(bytes, info: *mut [u64; 2])`: shared memory; `info` gets handle, address.
    SharedCreate = 16,
    /// `(handle, name, len)`: let a service map it read-only.
    SharedGrant = 17,
    /// `(handle, info: *mut [u64; 2])`: map read-only; `info` gets address, bytes.
    SharedMap = 18,
    /// `(handle)`
    SharedClose = 19,
    /// `(info: *mut [u64; 3])`: map the framebuffer; address, width, height.
    /// System only.
    DisplayMap = 20,
    /// `(y, height)`: show changed rows. System only.
    DisplayFlush = 21,
    /// `(ip, port) -> socket`: open a TCP connection. Blocks.
    Connect = 22,
    /// `(socket, ptr, len) -> sent`. Blocks until some can be sent.
    SocketSend = 23,
    /// `(socket, ptr, cap) -> received`, 0 at end of stream. Blocks.
    SocketReceive = 24,
    /// `(socket)`
    SocketClose = 25,
    /// `(name, len) -> ipv4`. Blocks.
    Resolve = 26,
    /// `(uid, allowed)`: network permission. System only.
    NetPolicy = 27,
    /// `(ptr: *mut Flow, count) -> flows written`, newest last. System only.
    NetFlows = 28,
    /// `(ptr: *mut u64, count)`: free pages, total pages, processes.
    Stats = 29,
    /// `(key, len, value, len)`: persist a value for this UID.
    StorePut = 30,
    /// `(key, len, buf, cap) -> length`
    StoreGet = 31,
    /// `(buf, cap) -> length`: the end of the system log. System only.
    LogRead = 32,
    /// `(restart)`: turn the machine off, or restart it if not 0. System only.
    Power = 33,
}

impl Call {
    pub const COUNT: u64 = 34;
}

macro_rules! errors {
    ($($name:ident = $code:literal $text:literal),* $(,)?) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        #[repr(i64)]
        pub enum Error { $($name = $code),* }

        impl Error {
            pub fn from_code(code: i64) -> Self {
                match code { $($code => Error::$name,)* _ => Error::Invalid }
            }
        }

        impl core::fmt::Display for Error {
            fn fmt(&self, f: &mut core::fmt::Formatter) -> core::fmt::Result {
                f.write_str(match self { $(Error::$name => $text),* })
            }
        }
    };
}

errors! {
    Denied = 1 "permission denied",
    NotFound = 2 "not found",
    Invalid = 3 "invalid argument",
    BadAddress = 4 "bad address",
    NoMemory = 5 "out of memory",
    TimedOut = 6 "timed out",
    Gone = 7 "peer is gone",
    Busy = 8 "limit reached",
    Unreachable = 9 "network unreachable",
    Refused = 10 "connection refused",
}

/// Describes a received message.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[repr(C)]
pub struct MessageInfo {
    /// Sender, or 0 for the kernel.
    pub pid: u32,
    pub uid: u32,
    /// For kernel messages, one of the `EVENT_*` constants.
    pub code: u32,
    pub _reserved: u32,
    /// Pass to `Reply` if not 0.
    pub token: u64,
}

/// Kernel message: a child exited. Body: `[pid: u32, code: i32]`.
pub const EVENT_EXIT: u32 = 1;
/// Kernel message: a button was pressed. Body: `[KEY_*: u32]`.
pub const EVENT_KEY: u32 = 3;
pub const KEY_VOLUME_DOWN: u32 = 0;
pub const KEY_VOLUME_UP: u32 = 1;
pub const KEY_POWER: u32 = 2;
/// Kernel message: pointer input. Body: `[x: u32, y: u32, down: u32]`.
pub const EVENT_POINTER: u32 = 2;

/// Exit codes the kernel assigns.
pub const EXIT_FAULT: i32 = -1;
pub const EXIT_KILLED: i32 = -2;

/// One network flow, attributed to the app that opened it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[repr(C)]
pub struct Flow {
    pub uid: u32,
    pub pid: u32,
    pub remote_ip: u32,
    pub remote_port: u16,
    /// One of the `FLOW_*` constants.
    pub state: u16,
    pub sent: u64,
    pub received: u64,
    pub started_ms: u64,
}

pub const FLOW_OPEN: u16 = 0;
pub const FLOW_CLOSED: u16 = 1;
/// Refused by policy before any packet was sent.
pub const FLOW_BLOCKED: u16 = 2;
pub const FLOW_DNS: u16 = 3;

/// User address-space layout.
pub mod layout {
    pub const HEAP: u64 = 0x10_0000_0000;
    pub const HEAP_MAX: u64 = 256 << 20;
    pub const SHARED: u64 = 0x20_0000_0000;
    pub const DISPLAY: u64 = 0x30_0000_0000;
    pub const STACK_TOP: u64 = 0x7F_0000_0000;
    pub const STACK_SIZE: u64 = 16 << 20;
    /// Read-only page holding the argument string.
    pub const ARGS: u64 = STACK_TOP + 0x10_0000;
}

/// Messages between apps and the window service.
pub mod window {
    pub const SERVICE: &str = "window";
    /// Request: `[CREATE, shared handle, width, height]`.
    pub const CREATE: u32 = 1;
    /// Request: `[FRAME]`: the surface has a new frame.
    pub const FRAME: u32 = 2;
    /// Request: `[READY]`: a program without a window reports success.
    pub const READY: u32 = 3;
    /// Request: `[TARGETS, (x, y, width, height)...]`: what can be tapped, in
    /// window coordinates, for phones used with buttons.
    pub const TARGETS: u32 = 4;
    pub const MAX_TARGETS: usize = 64;

    /// Message to an app: `[x, y]` in window coordinates.
    pub const TAP: u32 = 1;
    /// Message to an app: finish and exit.
    pub const CLOSE: u32 = 2;

    /// Split a message into its words.
    pub fn words(message: &[u8]) -> impl Iterator<Item = u32> {
        message
            .as_chunks()
            .0
            .iter()
            .map(|word| u32::from_le_bytes(*word))
    }
}
