//! Processes, scheduling, IPC and system calls.
//!
//! The kernel has one stack and is never preempted. A call that must wait
//! leaves its process [`State::Waiting`] with everything needed to finish
//! later; whoever makes that possible writes the result into its saved
//! registers.

use crate::arch::{
    Console, Frame, Gic, arm_timer, millis, power_off, restart, timer_interrupt, wait,
};
use crate::log;
use crate::mm::{self, Access, Space};
use crate::net::Network;
use crate::phone::Phone;
use crate::random::Random;
use crate::screen::Display;
use crate::virtio::input::Input;
use alloc::boxed::Box;
use alloc::{
    collections::{BTreeMap, VecDeque},
    string::String,
    vec::Vec,
};
use rosp_abi::{
    Call, EVENT_EXIT, EVENT_KEY, EVENT_POINTER, EXIT_FAULT, EXIT_KILLED, Error, Flow, MAX_MESSAGE,
    MessageInfo, SYSTEM_UID, layout,
};
use rosp_apk_format::zip::Zip;
use rosp_kcore::{
    elf::Elf,
    frames::{Frames, PAGE},
    log::{Disk, Store},
};
use smoltcp::socket::dns::QueryHandle;

const TICK_MS: u64 = 10;
const MAX_PROCESSES: usize = 32;
const MAX_QUEUED: usize = 64;
/// Shared memory one process may have mapped.
const MAX_SHARED: u64 = 64 << 20;
/// Bytes one UID may keep in the store.
const MAX_STORED: usize = 256 << 10;
const CONNECT_TIMEOUT: u64 = 15_000;

type Pid = u32;

struct Message {
    info: MessageInfo,
    body: Vec<u8>,
}

enum Wait {
    Sleep,
    Receive { info: u64, buf: u64, cap: usize },
    Reply { token: u64, buf: u64, cap: usize },
    Connect { socket: u32 },
    Send { socket: u32, data: Vec<u8> },
    SocketReceive { socket: u32, buf: u64, cap: usize },
    Resolve { query: QueryHandle },
}

enum State {
    Ready,
    Waiting { on: Wait, until: u64 },
}

pub struct Process {
    uid: u32,
    name: String,
    frame: Frame,
    space: Space,
    state: State,
    mailbox: VecDeque<Message>,
    /// Shared memory mapped here: handle, address, pages.
    shared: Vec<(u32, u64, usize)>,
    next_shared: u64,
    display: bool,
}

struct Shared {
    pages: Vec<u64>,
    allowed: Vec<Pid>,
    users: usize,
}

pub struct Kernel {
    pub frames: Frames,
    pub gic: Gic,
    /// The verified system image.
    pub image: Zip<'static>,
    pub rng: Option<Random>,
    pub display: Option<Display>,
    pub input: Option<Input>,
    pub phone: Phone,
    pub net: Option<Network>,
    pub data: Option<(Box<dyn Disk>, Store)>,
    processes: BTreeMap<Pid, Process>,
    current: Pid,
    next_pid: Pid,
    services: BTreeMap<String, Pid>,
    /// Requests waiting for a reply: token to caller and service.
    requests: BTreeMap<u64, (Pid, Pid)>,
    next_token: u64,
    shared: BTreeMap<u32, Shared>,
    next_shared: u32,
}

/// What a system call produced.
enum Outcome {
    Done(u64),
    Wait(Wait, u64),
    /// The calling process no longer exists.
    Ended,
}

type CallResult = Result<Outcome, Error>;

fn done(value: u64) -> CallResult {
    Ok(Outcome::Done(value))
}

fn encode(result: Result<u64, Error>) -> u64 {
    match result {
        Ok(v) => v,
        Err(e) => (-(e as i64)) as u64,
    }
}

fn bytes_of<T: Copy>(value: &T) -> &[u8] {
    // SAFETY: used only with the `repr(C)` ABI types, which have no padding.
    unsafe { core::slice::from_raw_parts((value as *const T).cast(), size_of::<T>()) }
}

const _: () = assert!(size_of::<MessageInfo>() == 24 && size_of::<Flow>() == 40);

impl Kernel {
    pub fn new(frames: Frames, gic: Gic, image: Zip<'static>) -> Self {
        Kernel {
            frames,
            gic,
            image,
            rng: None,
            display: None,
            input: None,
            phone: Phone::default(),
            net: None,
            data: None,
            processes: BTreeMap::new(),
            current: 0,
            next_pid: 1,
            services: BTreeMap::new(),
            requests: BTreeMap::new(),
            next_token: 1,
            shared: BTreeMap::new(),
            next_shared: 1,
        }
    }

    // ---- processes ----

    pub fn spawn(&mut self, program: &str, uid: u32, arg: &[u8]) -> Result<Pid, Error> {
        if self.processes.len() >= MAX_PROCESSES {
            return Err(Error::Busy);
        }
        if arg.len() > PAGE as usize {
            return Err(Error::Invalid);
        }
        let entry = self.image.entry(program).ok_or(Error::NotFound)?;
        let file = self.image.stored(entry).map_err(|_| Error::Invalid)?;
        let elf = Elf::parse(file, layout::HEAP).ok_or(Error::Invalid)?;
        let pid = self.next_pid;
        self.next_pid += 1;
        let mut space = Space::new(&mut self.frames, pid as u16)?;
        if let Err(e) = load(&mut space, &mut self.frames, &elf, arg) {
            space.destroy(&mut self.frames);
            return Err(e);
        }
        mm::sync_code();
        let process = Process {
            uid,
            name: program.into(),
            frame: Frame::new(elf.entry, layout::STACK_TOP, arg.len() as u64),
            space,
            state: State::Ready,
            mailbox: VecDeque::new(),
            shared: Vec::new(),
            next_shared: layout::SHARED,
            display: false,
        };
        self.processes.insert(pid, process);
        log!("pid {pid} started: {program} uid {uid}");
        Ok(pid)
    }

    fn end(&mut self, pid: Pid, code: i32) {
        let Some(process) = self.processes.remove(&pid) else {
            return;
        };
        log!("pid {pid} ended: {} code {code}", process.name);
        if let Some(net) = &mut self.net {
            net.close_all(pid);
            if let State::Waiting {
                on: Wait::Resolve { query },
                ..
            } = process.state
            {
                net.cancel(query);
            }
        }
        for (handle, _, _) in &process.shared {
            self.release_shared(*handle);
        }
        process.space.destroy(&mut self.frames);
        self.services.retain(|_, owner| *owner != pid);
        // Requests to the dead process fail; requests from it are forgotten.
        let lost: Vec<Pid> = self
            .requests
            .values()
            .filter(|(_, service)| *service == pid)
            .map(|(caller, _)| *caller)
            .collect();
        self.requests
            .retain(|_, (caller, service)| *caller != pid && *service != pid);
        for caller in lost {
            self.wake(caller, Err(Error::Gone));
        }
        if pid == 1 {
            log!("system server ended, powering off");
            power_off();
        }
        let mut body = pid.to_le_bytes().to_vec();
        body.extend(code.to_le_bytes());
        let _ = self.deliver(1, 0, 0, EVENT_EXIT, 0, body);
    }

    fn wake(&mut self, pid: Pid, result: Result<u64, Error>) {
        if let Some(p) = self.processes.get_mut(&pid) {
            p.frame.x[0] = encode(result);
            p.state = State::Ready;
        }
    }

    fn me(&mut self) -> Result<(&mut Process, &mut Frames), Error> {
        let process = self.processes.get_mut(&self.current).ok_or(Error::Gone)?;
        Ok((process, &mut self.frames))
    }

    fn read(&mut self, address: u64, len: u64, max: usize) -> Result<Vec<u8>, Error> {
        if len > max as u64 {
            return Err(Error::Invalid);
        }
        let (p, frames) = self.me()?;
        p.space.read(frames, address, len as usize)
    }

    fn read_name(&mut self, address: u64, len: u64) -> Result<String, Error> {
        String::from_utf8(self.read(address, len, 256)?).map_err(|_| Error::Invalid)
    }

    fn write(&mut self, address: u64, data: &[u8]) -> Result<(), Error> {
        let (p, frames) = self.me()?;
        p.space.write(frames, address, data)
    }

    fn require_system(&mut self) -> Result<(), Error> {
        if self.me()?.0.uid == SYSTEM_UID {
            Ok(())
        } else {
            Err(Error::Denied)
        }
    }

    // ---- messages ----

    /// Hand a message to a process, waking it if it is waiting for one.
    fn deliver(
        &mut self,
        to: Pid,
        from: Pid,
        uid: u32,
        code: u32,
        token: u64,
        body: Vec<u8>,
    ) -> Result<(), Error> {
        let p = self.processes.get_mut(&to).ok_or(Error::Gone)?;
        if p.mailbox.len() >= MAX_QUEUED {
            return Err(Error::Busy);
        }
        p.mailbox.push_back(Message {
            info: MessageInfo {
                pid: from,
                uid,
                code,
                token,
                ..MessageInfo::default()
            },
            body,
        });
        if let State::Waiting {
            on: Wait::Receive { info, buf, cap },
            ..
        } = p.state
            && let Some(result) = Self::take_message(p, &mut self.frames, info, buf, cap)
        {
            self.wake(to, result);
        }
        Ok(())
    }

    fn take_message(
        p: &mut Process,
        frames: &mut Frames,
        info: u64,
        buf: u64,
        cap: usize,
    ) -> Option<Result<u64, Error>> {
        let message = p.mailbox.pop_front()?;
        Some((|| {
            if message.body.len() > cap {
                return Err(Error::Invalid);
            }
            p.space.write(frames, info, bytes_of(&message.info))?;
            p.space.write(frames, buf, &message.body)?;
            Ok(message.body.len() as u64)
        })())
    }

    // ---- shared memory ----

    fn release_shared(&mut self, handle: u32) {
        let Some(s) = self.shared.get_mut(&handle) else {
            return;
        };
        s.users -= 1;
        if s.users == 0
            && let Some(s) = self.shared.remove(&handle)
        {
            for page in s.pages {
                mm::free(&mut self.frames, page);
            }
        }
    }

    fn map_shared(&mut self, handle: u32, access: Access) -> Result<u64, Error> {
        let pages = self
            .shared
            .get(&handle)
            .ok_or(Error::NotFound)?
            .pages
            .clone();
        let (p, frames) = self.me()?;
        if p.shared.iter().any(|(h, _, _)| *h == handle) {
            return Err(Error::Invalid);
        }
        let start = p.next_shared;
        for (i, page) in pages.iter().enumerate() {
            let at = start + i as u64 * PAGE;
            if let Err(e) = p.space.map(frames, at, *page, access, true) {
                for j in 0..i as u64 {
                    p.space.unmap(frames, start + j * PAGE);
                }
                return Err(e);
            }
        }
        // Leave a gap, so running off the end faults.
        p.next_shared += (pages.len() as u64 + 1) * PAGE;
        p.shared.push((handle, start, pages.len()));
        if let Some(s) = self.shared.get_mut(&handle) {
            s.users += 1;
        }
        Ok(start)
    }

    fn create_shared(&mut self, bytes: u64, info: u64) -> CallResult {
        let held: usize = self.me()?.0.shared.iter().map(|(_, _, pages)| pages).sum();
        if bytes == 0 {
            return Err(Error::Invalid);
        }
        if bytes.saturating_add(held as u64 * PAGE) > MAX_SHARED {
            return Err(Error::Busy);
        }
        let mut pages = Vec::new();
        for _ in 0..bytes.div_ceil(PAGE) {
            match mm::zeroed(&mut self.frames) {
                Ok(page) => pages.push(page),
                Err(e) => {
                    for page in pages {
                        mm::free(&mut self.frames, page);
                    }
                    return Err(e);
                }
            }
        }
        let handle = self.next_shared;
        self.next_shared += 1;
        let users = 1; // held by this function until the mapping exists
        let allowed = Vec::new();
        self.shared.insert(
            handle,
            Shared {
                pages,
                allowed,
                users,
            },
        );
        let mapped = self.map_shared(handle, Access::Write);
        self.release_shared(handle);
        self.write(info, bytes_of(&[handle as u64, mapped?]))?;
        done(0)
    }

    // ---- system calls ----

    fn call(&mut self, number: u64, a: [u64; 6]) -> CallResult {
        // Calls are matched by value; an unknown number is an error, not a panic.
        let is = |call: Call| number == call as u64;
        let (pid, uid) = (self.current, self.me()?.0.uid);
        if is(Call::Exit) {
            self.end(pid, a[0] as i32);
            return Ok(Outcome::Ended);
        }
        if is(Call::Log) {
            let text = self.read(a[0], a[1], 4096)?;
            Console.bytes(&text);
            return done(0);
        }
        if is(Call::LogRead) {
            self.require_system()?;
            let text = crate::logbook::tail(a[1].min(32 << 10) as usize);
            self.write(a[0], &text)?;
            return done(text.len() as u64);
        }
        if is(Call::Power) {
            self.require_system()?;
            if a[0] != 0 {
                log!("restarting");
                restart();
            }
            log!("powering off");
            power_off();
        }
        if is(Call::Sleep) {
            return Ok(Outcome::Wait(Wait::Sleep, millis().saturating_add(a[0])));
        }
        if is(Call::Time) {
            return done(millis());
        }
        if is(Call::Grow) {
            let (p, _) = self.me()?;
            let start = p.space.heap_end;
            let bytes = a[0].checked_next_multiple_of(PAGE).ok_or(Error::Invalid)?;
            let end = start.checked_add(bytes).ok_or(Error::Invalid)?;
            if end > layout::HEAP + layout::HEAP_MAX {
                return Err(Error::NoMemory);
            }
            p.space.heap_end = end;
            return done(start);
        }
        if is(Call::Random) {
            if a[1] > 4096 {
                return Err(Error::Invalid);
            }
            let mut out = alloc::vec![0; a[1] as usize];
            let rng = self.rng.as_mut().ok_or(Error::NotFound)?;
            if !rng.fill(&mut out) {
                return Err(Error::NotFound);
            }
            self.write(a[0], &out)?;
            return done(0);
        }
        if is(Call::FileSize) || is(Call::FileRead) {
            let name = self.read_name(a[0], a[1])?;
            let entry = self.image.entry(&name).ok_or(Error::NotFound)?;
            let file = self.image.stored(entry).map_err(|_| Error::Invalid)?;
            if is(Call::FileSize) {
                return done(file.len() as u64);
            }
            let from = (a[2].min(file.len() as u64)) as usize;
            let part = &file[from..file.len().min(from.saturating_add(a[4] as usize))];
            self.write(a[3], part)?;
            return done(part.len() as u64);
        }
        if is(Call::FileName) {
            let entries = &self.image.entries;
            let name = entries
                .get(a[0] as usize)
                .ok_or(Error::NotFound)?
                .name
                .clone();
            if name.len() as u64 > a[2] {
                return Err(Error::Invalid);
            }
            self.write(a[1], name.as_bytes())?;
            return done(name.len() as u64);
        }
        if is(Call::Register) {
            self.require_system()?;
            let name = self.read_name(a[0], a[1])?;
            if self.services.contains_key(&name) {
                return Err(Error::Busy);
            }
            self.services.insert(name, pid);
            return done(0);
        }
        if is(Call::Request) {
            let name = self.read_name(a[0], a[1])?;
            let service = *self.services.get(&name).ok_or(Error::NotFound)?;
            if service == pid {
                return Err(Error::Invalid);
            }
            let body = self.read(a[2], a[3], MAX_MESSAGE)?;
            let token = self.next_token;
            self.next_token += 1;
            self.requests.insert(token, (pid, service));
            if let Err(e) = self.deliver(service, pid, uid, 0, token, body) {
                self.requests.remove(&token);
                return Err(e);
            }
            let on = Wait::Reply {
                token,
                buf: a[4],
                cap: a[5] as usize,
            };
            return Ok(Outcome::Wait(on, u64::MAX));
        }
        if is(Call::Send) {
            self.require_system()?;
            let body = self.read(a[2], a[3], MAX_MESSAGE)?;
            self.deliver(a[0] as Pid, pid, uid, a[1] as u32, 0, body)?;
            return done(0);
        }
        if is(Call::Receive) {
            let (info, buf, cap) = (a[0], a[1], a[2] as usize);
            let (p, frames) = self.me()?;
            if let Some(result) = Self::take_message(p, frames, info, buf, cap) {
                return result.map(Outcome::Done);
            }
            let until = millis().saturating_add(a[3]);
            return Ok(Outcome::Wait(Wait::Receive { info, buf, cap }, until));
        }
        if is(Call::Reply) {
            let body = self.read(a[1], a[2], MAX_MESSAGE)?;
            match self.requests.get(&a[0]) {
                Some((_, service)) if *service == pid => {}
                _ => return Err(Error::NotFound),
            }
            let Some((caller, _)) = self.requests.remove(&a[0]) else {
                return Err(Error::NotFound);
            };
            let Some(p) = self.processes.get_mut(&caller) else {
                return Err(Error::Gone);
            };
            let State::Waiting {
                on: Wait::Reply { token, buf, cap },
                ..
            } = p.state
            else {
                return Err(Error::Gone);
            };
            if token != a[0] {
                return Err(Error::Gone);
            }
            let result = if body.len() > cap {
                Err(Error::Invalid)
            } else {
                p.space
                    .write(&mut self.frames, buf, &body)
                    .map(|()| body.len() as u64)
            };
            self.wake(caller, result);
            return done(0);
        }
        if is(Call::Spawn) {
            self.require_system()?;
            let name = self.read_name(a[0], a[1])?;
            let arg = self.read(a[3], a[4], PAGE as usize)?;
            return done(self.spawn(&name, a[2] as u32, &arg)? as u64);
        }
        if is(Call::Kill) {
            self.require_system()?;
            let target = a[0] as Pid;
            if target == pid || !self.processes.contains_key(&target) {
                return Err(Error::NotFound);
            }
            self.end(target, EXIT_KILLED);
            return done(0);
        }
        if is(Call::SharedCreate) {
            return self.create_shared(a[0], a[1]);
        }
        if is(Call::SharedGrant) {
            let name = self.read_name(a[1], a[2])?;
            let service = *self.services.get(&name).ok_or(Error::NotFound)?;
            let (handle, (p, _)) = (a[0] as u32, self.me()?);
            if !p.shared.iter().any(|(h, _, _)| *h == handle) {
                return Err(Error::NotFound);
            }
            let s = self.shared.get_mut(&handle).ok_or(Error::NotFound)?;
            if !s.allowed.contains(&service) {
                s.allowed.push(service);
            }
            return done(0);
        }
        if is(Call::SharedMap) {
            let handle = a[0] as u32;
            match self.shared.get(&handle) {
                Some(s) if s.allowed.contains(&pid) => {}
                _ => return Err(Error::NotFound),
            }
            let start = self.map_shared(handle, Access::Read)?;
            let pages = self.shared.get(&handle).map_or(0, |s| s.pages.len() as u64);
            self.write(a[1], bytes_of(&[start, pages * PAGE]))?;
            return done(0);
        }
        if is(Call::SharedClose) {
            let (p, frames) = self.me()?;
            let found = p.shared.iter().position(|(h, _, _)| *h as u64 == a[0]);
            let (handle, start, pages) = p.shared.remove(found.ok_or(Error::NotFound)?);
            for i in 0..pages as u64 {
                p.space.unmap(frames, start + i * PAGE);
            }
            self.release_shared(handle);
            return done(0);
        }
        if is(Call::DisplayMap) {
            self.require_system()?;
            let display = self.display.as_ref().ok_or(Error::NotFound)?;
            let p = self.processes.get_mut(&pid).ok_or(Error::Gone)?;
            if p.display {
                return Err(Error::Invalid);
            }
            p.display = true;
            for (i, page) in display.pages().iter().enumerate() {
                let at = layout::DISPLAY + i as u64 * PAGE;
                p.space
                    .map(&mut self.frames, at, *page, Access::Write, true)?;
            }
            let (width, height) = display.size();
            let info = [layout::DISPLAY, width as u64, height as u64];
            self.write(a[0], bytes_of(&info))?;
            return done(0);
        }
        if is(Call::DisplayFlush) {
            self.require_system()?;
            let display = self.display.as_mut().ok_or(Error::NotFound)?;
            display.flush(
                a[0].min(u32::MAX as u64) as u32,
                a[1].min(u32::MAX as u64) as u32,
            );
            return done(0);
        }
        if is(Call::Connect) {
            let net = self.net.as_mut().ok_or(Error::Unreachable)?;
            let port = u16::try_from(a[1]).map_err(|_| Error::Invalid)?;
            let socket = net.connect(uid, pid, a[0] as u32, port)?;
            return Ok(Outcome::Wait(
                Wait::Connect { socket },
                millis() + CONNECT_TIMEOUT,
            ));
        }
        if is(Call::SocketSend) {
            let data = self.read(a[1], a[2], 16 << 10)?;
            let socket = a[0] as u32;
            return Ok(Outcome::Wait(Wait::Send { socket, data }, u64::MAX));
        }
        if is(Call::SocketReceive) {
            let (socket, buf, cap) = (a[0] as u32, a[1], a[2] as usize);
            return Ok(Outcome::Wait(
                Wait::SocketReceive { socket, buf, cap },
                u64::MAX,
            ));
        }
        if is(Call::SocketClose) {
            self.net
                .as_mut()
                .ok_or(Error::NotFound)?
                .close(pid, a[0] as u32)?;
            return done(0);
        }
        if is(Call::Resolve) {
            let name = self.read_name(a[0], a[1])?;
            let net = self.net.as_mut().ok_or(Error::Unreachable)?;
            let query = net.resolve(uid, pid, &name)?;
            return Ok(Outcome::Wait(
                Wait::Resolve { query },
                millis() + CONNECT_TIMEOUT,
            ));
        }
        if is(Call::NetPolicy) {
            self.require_system()?;
            let target = a[0] as u32;
            let same = self.processes.iter().filter(|(_, p)| p.uid == target);
            let pids: Vec<Pid> = same.map(|(pid, _)| *pid).collect();
            let net = self.net.as_mut().ok_or(Error::NotFound)?;
            net.set_policy(target, a[1] != 0, &pids);
            return done(0);
        }
        if is(Call::NetFlows) {
            self.require_system()?;
            let net = self.net.as_ref().ok_or(Error::NotFound)?;
            let flows: Vec<Flow> = net.flows(a[1].min(256) as usize).copied().collect();
            for (i, flow) in flows.iter().enumerate() {
                self.write(a[0] + (i * size_of::<Flow>()) as u64, bytes_of(flow))?;
            }
            return done(flows.len() as u64);
        }
        if is(Call::Stats) {
            let stats = [
                self.frames.free_pages() as u64,
                self.frames.total_pages() as u64,
                self.processes.len() as u64,
            ];
            let n = (a[1] as usize).min(stats.len());
            for (i, v) in stats[..n].iter().enumerate() {
                self.write(a[0] + i as u64 * 8, &v.to_le_bytes())?;
            }
            return done(n as u64);
        }
        if is(Call::StorePut) || is(Call::StoreGet) {
            // Keys are prefixed with the caller's UID, so apps cannot reach
            // each other's data.
            let mut key = uid.to_le_bytes().to_vec();
            key.extend(self.read(a[0], a[1], 256)?);
            if is(Call::StoreGet) {
                let store = &self.data.as_ref().ok_or(Error::NotFound)?.1;
                let value = store.get(&key).ok_or(Error::NotFound)?.to_vec();
                if value.len() as u64 > a[3] {
                    return Err(Error::Invalid);
                }
                self.write(a[2], &value)?;
                return done(value.len() as u64);
            }
            let value = self.read(a[2], a[3], 32 << 10)?;
            let (disk, store) = self.data.as_mut().ok_or(Error::NotFound)?;
            if store.usage(&uid.to_le_bytes()) + key.len() + value.len() > MAX_STORED {
                return Err(Error::Busy);
            }
            return if store.put(&mut **disk, &key, &value) {
                done(0)
            } else {
                Err(Error::NoMemory)
            };
        }
        Err(Error::Invalid)
    }

    // ---- scheduling ----

    /// Finish waits whose condition now holds.
    fn progress(&mut self) {
        let now = millis();
        let waiting: Vec<Pid> = self
            .processes
            .iter()
            .filter(|(_, p)| matches!(p.state, State::Waiting { .. }))
            .map(|(pid, _)| *pid)
            .collect();
        for pid in waiting {
            let Some(p) = self.processes.get_mut(&pid) else {
                continue;
            };
            let State::Waiting { on, until } = &p.state else {
                continue;
            };
            let (expired, net) = (now >= *until, self.net.as_mut());
            let result = match (on, net) {
                (Wait::Sleep, _) => expired.then_some(Ok(0)),
                (Wait::Receive { .. } | Wait::Reply { .. }, _) => {
                    expired.then_some(Err(Error::TimedOut))
                }
                (_, None) => Some(Err(Error::Unreachable)),
                (Wait::Connect { socket }, Some(net)) => {
                    let mut state = net.connected(pid, *socket);
                    if state.is_none() && expired {
                        state = Some(Err(Error::TimedOut));
                    }
                    state.map(|r| match r {
                        Ok(()) => Ok(*socket as u64),
                        Err(e) => {
                            let _ = net.close(pid, *socket);
                            Err(e)
                        }
                    })
                }
                (Wait::Send { socket, data }, Some(net)) => {
                    net.send(pid, *socket, data).map(|r| r.map(|n| n as u64))
                }
                (Wait::SocketReceive { socket, buf, cap }, Some(net)) => {
                    let (buf, received) = (*buf, net.receive(pid, *socket, *cap));
                    received.map(|r| {
                        let data = r?;
                        p.space.write(&mut self.frames, buf, &data)?;
                        Ok(data.len() as u64)
                    })
                }
                (Wait::Resolve { query }, Some(net)) => match net.resolved(*query) {
                    None if expired => {
                        net.cancel(*query);
                        Some(Err(Error::TimedOut))
                    }
                    state => state.map(|r| r.map(|ip| ip as u64)),
                },
            };
            if let Some(result) = result {
                self.wake(pid, result);
            }
        }
    }

    /// Handle every pending interrupt. True if the time slice ended.
    fn interrupts(&mut self) -> bool {
        let mut tick = false;
        while let Some(id) = self.gic.claim() {
            if id == timer_interrupt() {
                arm_timer(TICK_MS);
                tick = true;
            }
            // Levels drop when the devices are polled below.
            if let Some(input) = &mut self.input {
                input.transport.acknowledge();
            }
            if let Some(net) = &mut self.net {
                net.poll();
            }
            self.gic.complete(id);
        }
        let mut reports = self.input.as_mut().map(|i| i.poll()).unwrap_or_default();
        if tick {
            let (buttons, finger) = self.phone.poll();
            reports.extend(finger);
            for button in buttons {
                // In the order of the `KEY_*` constants.
                let body = (button as u32).to_le_bytes().to_vec();
                let _ = self.deliver(1, 0, 0, EVENT_KEY, 0, body);
            }
        }
        if let Some(display) = &self.display {
            let (w, h) = display.size();
            let (w, h) = (w as u64, h as u64);
            for r in reports {
                let x = (r.x as u64 * (w - 1) / 65535) as u32;
                let y = (r.y as u64 * (h - 1) / 65535) as u32;
                let body = [x, y, r.down as u32]
                    .iter()
                    .flat_map(|v| v.to_le_bytes())
                    .collect();
                let _ = self.deliver(1, 0, 0, EVENT_POINTER, 0, body);
            }
        }
        tick
    }

    /// Pick the next process and load its registers, idling until there is one.
    fn schedule(&mut self, frame: &mut Frame, keep: bool) {
        loop {
            self.progress();
            let ready = |k: &Self, pid: Pid| matches!(k.processes.get(&pid), Some(p) if matches!(p.state, State::Ready));
            let next = if keep && ready(self, self.current) {
                Some(self.current)
            } else {
                // Round robin: the first ready process after the current one.
                let after = self
                    .processes
                    .range(self.current + 1..)
                    .map(|(pid, _)| *pid);
                let order = after.chain(self.processes.range(..=self.current).map(|(pid, _)| *pid));
                order.into_iter().find(|pid| ready(self, *pid))
            };
            if let Some(pid) = next
                && let Some(p) = self.processes.get(&pid)
            {
                p.space.activate();
                *frame = p.frame;
                self.current = pid;
                return;
            }
            wait();
            self.interrupts();
        }
    }

    pub fn start(&mut self, frame: &mut Frame) {
        arm_timer(TICK_MS);
        self.schedule(frame, false);
    }

    pub fn interrupt(&mut self, frame: &mut Frame) {
        if let Ok((p, _)) = self.me() {
            p.frame = *frame;
        }
        let tick = self.interrupts();
        self.schedule(frame, !tick);
    }

    pub fn system_call(&mut self, frame: &mut Frame) {
        if let Ok((p, _)) = self.me() {
            p.frame = *frame;
        }
        let args = [
            frame.x[0], frame.x[1], frame.x[2], frame.x[3], frame.x[4], frame.x[5],
        ];
        let result = match self.call(frame.x[8], args) {
            Ok(Outcome::Done(v)) => Ok(v),
            Err(e) => Err(e),
            Ok(Outcome::Wait(on, until)) => {
                if let Ok((p, _)) = self.me() {
                    p.state = State::Waiting { on, until };
                }
                return self.schedule(frame, false);
            }
            Ok(Outcome::Ended) => return self.schedule(frame, false),
        };
        self.wake(self.current, result);
        self.schedule(frame, true);
    }

    /// A process did something it may not. Unless it touched untouched heap or
    /// stack, it ends.
    pub fn fault(&mut self, frame: &mut Frame, class: u64, address: u64, syndrome: u64) {
        const DATA_ABORT: u64 = 0x24;
        if let Ok((p, frames)) = self.me() {
            p.frame = *frame;
            let translation = syndrome & 0x3C == 0x04;
            if class == DATA_ABORT && translation && p.space.demand(frames, address) == Ok(true) {
                return self.schedule(frame, true);
            }
            log!(
                "pid {} fault: class {class:#x} address {address:#x} pc {:#x} syndrome {syndrome:#x}",
                self.current,
                frame.pc
            );
        }
        self.end(self.current, EXIT_FAULT);
        self.schedule(frame, false);
    }
}

fn load(space: &mut Space, frames: &mut Frames, elf: &Elf, arg: &[u8]) -> Result<(), Error> {
    let mut map = |start: u64, size: u64, data: &[u8], at: u64, access| -> Result<(), Error> {
        let first = start & !(PAGE - 1);
        for page_at in (first..start + size).step_by(PAGE as usize) {
            let page = mm::zeroed(frames)?;
            // The part of `data` that lands in this page.
            let from = page_at.max(at);
            let to = (page_at + PAGE).min(at + data.len() as u64);
            if from < to {
                let part = &data[(from - at) as usize..(to - at) as usize];
                // SAFETY: a fresh page, and `from..to` lies within it.
                unsafe {
                    mm::virt(page + (from - page_at))
                        .copy_from_nonoverlapping(part.as_ptr(), part.len());
                }
            }
            if access == Access::Execute {
                mm::clean_page(page);
            }
            if let Err(e) = space.map(frames, page_at, page, access, false) {
                mm::free(frames, page);
                return Err(e);
            }
        }
        Ok(())
    };
    for s in &elf.segments {
        let access = match (s.write, s.execute) {
            (true, _) => Access::Write,
            (_, true) => Access::Execute,
            _ => Access::Read,
        };
        map(s.address, s.size, s.data, s.address, access)?;
    }
    map(layout::ARGS, PAGE, arg, layout::ARGS, Access::Read)
}
