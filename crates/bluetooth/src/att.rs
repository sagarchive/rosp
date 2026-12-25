//! Attribute Protocol client and GATT discovery.

use crate::Fields;
use alloc::{collections::VecDeque, vec::Vec};
use core::fmt;

/// Largest ATT packet we accept.
pub const MTU: u16 = 247;
const DEFAULT_MTU: u16 = 23;

const PRIMARY_SERVICE: u16 = 0x2800;
const CHARACTERISTIC: u16 = 0x2803;
const CLIENT_CONFIG: u16 = 0x2902;

/// A UUID in its 128-bit form, most significant byte first.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Uuid(pub [u8; 16]);

impl Uuid {
    /// Expand an assigned 16-bit UUID.
    pub const fn short(v: u16) -> Self {
        let mut b = *b"\0\0\0\0\0\0\x10\0\x80\0\0\x80\x5f\x9b\x34\xfb";
        b[2] = (v >> 8) as u8;
        b[3] = v as u8;
        Uuid(b)
    }

    /// Parse the 2- or 16-byte little-endian wire form.
    fn parse(wire: &[u8]) -> Option<Self> {
        if wire.len() == 2 {
            return Some(Uuid::short(wire.u16_at(0)?));
        }
        let mut b: [u8; 16] = wire.try_into().ok()?;
        b.reverse();
        Some(Uuid(b))
    }

    /// The 16-bit form, if this is an assigned UUID.
    pub fn as_short(&self) -> Option<u16> {
        let v = u16::from_be_bytes([self.0[2], self.0[3]]);
        (Uuid::short(v) == *self).then_some(v)
    }
}

impl fmt::Debug for Uuid {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        if let Some(v) = self.as_short() {
            return write!(f, "{v:04X}");
        }
        for (i, b) in self.0.iter().enumerate() {
            if matches!(i, 4 | 6 | 8 | 10) {
                f.write_str("-")?;
            }
            write!(f, "{b:02X}")?;
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Characteristic {
    pub uuid: Uuid,
    pub properties: u8,
    pub value: u16,
    /// Last handle that can belong to this characteristic.
    end: u16,
}

impl Characteristic {
    pub fn can_read(&self) -> bool {
        self.properties & 0x02 != 0
    }

    pub fn can_notify(&self) -> bool {
        self.properties & 0x10 != 0
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Service {
    pub uuid: Uuid,
    start: u16,
    end: u16,
    pub characteristics: Vec<Characteristic>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    Discovered(Vec<Service>),
    /// Result of a read.
    Value(u16, Vec<u8>),
    /// A write or subscription was confirmed.
    Written(u16),
    /// A request failed with an ATT error code.
    Failed(u16, u8),
    Notification(u16, Vec<u8>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Request {
    Mtu,
    Services {
        from: u16,
    },
    Characteristics {
        service: usize,
        from: u16,
    },
    Read {
        handle: u16,
        so_far: Vec<u8>,
    },
    Write {
        handle: u16,
        value: Vec<u8>,
    },
    /// Find the client configuration descriptor, then write it.
    Subscribe {
        value: u16,
        end: u16,
    },
}

/// One ATT bearer. The protocol allows a single request at a time.
#[derive(Debug, Default)]
pub struct Client {
    mtu: u16,
    queue: VecDeque<Request>,
    active: Option<Request>,
    services: Vec<Service>,
}

impl Client {
    pub fn new() -> Self {
        Client {
            mtu: DEFAULT_MTU,
            queue: VecDeque::from([Request::Mtu]),
            ..Client::default()
        }
    }

    pub fn discover(&mut self) {
        self.services.clear();
        self.queue.push_back(Request::Services { from: 1 });
    }

    pub fn read(&mut self, handle: u16) {
        let so_far = Vec::new();
        self.queue.push_back(Request::Read { handle, so_far });
    }

    pub fn write(&mut self, handle: u16, value: &[u8]) {
        let value = value.to_vec();
        self.queue.push_back(Request::Write { handle, value });
    }

    pub fn subscribe(&mut self, c: &Characteristic) {
        let (value, end) = (c.value, c.end);
        self.queue.push_back(Request::Subscribe { value, end });
    }

    /// The next packet to send, if no request is outstanding.
    pub fn transmit(&mut self) -> Option<Vec<u8>> {
        if self.active.is_some() {
            return None;
        }
        let request = self.queue.pop_front()?;
        let mut out = Vec::new();
        let mut range = |op: u8, from: u16, to: u16| {
            out.push(op);
            out.extend(from.to_le_bytes());
            out.extend(to.to_le_bytes());
        };
        match &request {
            Request::Mtu => {
                out.push(0x02);
                out.extend(MTU.to_le_bytes());
            }
            Request::Services { from } => {
                range(0x10, *from, 0xFFFF);
                out.extend(PRIMARY_SERVICE.to_le_bytes());
            }
            Request::Characteristics { service, from } => {
                range(0x08, *from, self.services[*service].end);
                out.extend(CHARACTERISTIC.to_le_bytes());
            }
            Request::Read { handle, so_far } if so_far.is_empty() => {
                out.push(0x0A);
                out.extend(handle.to_le_bytes());
            }
            Request::Read { handle, so_far } => {
                out.push(0x0C);
                out.extend(handle.to_le_bytes());
                out.extend((so_far.len() as u16).to_le_bytes());
            }
            Request::Write { handle, value } => {
                out.push(0x12);
                out.extend(handle.to_le_bytes());
                let room = self.mtu as usize - 3;
                out.extend(&value[..value.len().min(room)]);
            }
            Request::Subscribe { value, end } => range(0x04, value.saturating_add(1), *end),
        }
        self.active = Some(request);
        Some(out)
    }

    /// Handle one ATT packet. Returns events and a packet to send at once.
    pub fn receive(&mut self, data: &[u8]) -> (Vec<Event>, Option<Vec<u8>>) {
        let (mut events, mut reply) = (Vec::new(), None);
        match data.first() {
            Some(op @ (0x1B | 0x1D)) => {
                if let Some(handle) = data.u16_at(1) {
                    events.push(Event::Notification(handle, data[3..].to_vec()));
                }
                if *op == 0x1D {
                    reply = Some(Vec::from([0x1E]));
                }
            }
            // Requests: we serve no attributes. Odd opcodes are responses.
            Some(op) if op & 1 == 0 && op & 0x40 == 0 && *op != 0x1E => {
                reply = Some(Vec::from([0x01, *op, 0, 0, 0x06]));
            }
            Some(_) => {
                if let Some(request) = self.active.take() {
                    self.finish(request, data, &mut events);
                }
            }
            None => {}
        }
        (events, reply)
    }

    fn finish(&mut self, request: Request, data: &[u8], events: &mut Vec<Event>) {
        let error = (data[0] == 0x01).then(|| data.u8_at(4).unwrap_or(0x0E));
        match request {
            Request::Mtu => {
                if let (0x03, Some(mtu)) = (data[0], data.u16_at(1)) {
                    self.mtu = mtu.clamp(DEFAULT_MTU, MTU);
                }
            }
            Request::Services { .. } => {
                let last = (data[0] == 0x11)
                    .then(|| self.services_page(data))
                    .flatten();
                match last {
                    Some(last) if last < 0xFFFF => {
                        self.queue.push_front(Request::Services { from: last + 1 });
                    }
                    _ => self.next_service(0, events),
                }
            }
            Request::Characteristics { service, from } => {
                let page = (data[0] == 0x09).then(|| self.characteristics_page(service, data));
                match page.flatten() {
                    Some(last) if last >= from && last < self.services[service].end => {
                        let from = last + 1;
                        self.queue
                            .push_front(Request::Characteristics { service, from });
                    }
                    _ => self.next_service(service + 1, events),
                }
            }
            Request::Read { handle, mut so_far } => match (data[0], error) {
                (0x0B | 0x0D, _) => {
                    so_far.extend(&data[1..]);
                    // A full packet may have more behind it. 512 is the longest
                    // attribute there is.
                    if data.len() == self.mtu as usize && so_far.len() < 512 {
                        self.queue.push_front(Request::Read { handle, so_far });
                    } else {
                        events.push(Event::Value(handle, so_far));
                    }
                }
                // The value ended exactly at the packet boundary.
                (_, Some(0x07 | 0x0B)) if !so_far.is_empty() => {
                    events.push(Event::Value(handle, so_far));
                }
                (_, error) => events.push(Event::Failed(handle, error.unwrap_or(0x0E))),
            },
            Request::Write { handle, .. } => events.push(match data[0] {
                0x13 => Event::Written(handle),
                _ => Event::Failed(handle, error.unwrap_or(0x0E)),
            }),
            Request::Subscribe { value, .. } => {
                // Format 1: pairs of handle and 16-bit UUID.
                let pairs = match data {
                    [0x05, 1, pairs @ ..] => pairs.as_chunks::<4>().0,
                    _ => &[],
                };
                let found = pairs
                    .iter()
                    .find(|d| d.u16_at(2) == Some(CLIENT_CONFIG))
                    .and_then(|d| d.u16_at(0));
                match found {
                    Some(handle) => self.queue.push_front(Request::Write {
                        handle,
                        value: Vec::from([1, 0]),
                    }),
                    None => events.push(Event::Failed(value, error.unwrap_or(0x0A))),
                }
            }
        }
    }

    /// Record one page of services and return the last handle it covers.
    fn services_page(&mut self, data: &[u8]) -> Option<u16> {
        let size = data.u8_at(1)? as usize;
        if size != 6 && size != 20 {
            return None;
        }
        let after = self.services.last().map_or(0, |s| s.end);
        let mut last = None;
        for item in data[2..].chunks_exact(size) {
            let (start, end) = (item.u16_at(0)?, item.u16_at(2)?);
            // Handles must advance, or a hostile peer could loop us forever.
            if start <= last.unwrap_or(after) || end < start {
                return None;
            }
            last = Some(end);
            self.services.push(Service {
                uuid: Uuid::parse(&item[4..])?,
                start,
                end,
                characteristics: Vec::new(),
            });
        }
        last
    }

    fn characteristics_page(&mut self, service: usize, data: &[u8]) -> Option<u16> {
        let size = data.u8_at(1)? as usize;
        if size != 7 && size != 21 {
            return None;
        }
        let service = &mut self.services[service];
        let mut last = None;
        for item in data[2..].chunks_exact(size) {
            let (declaration, value) = (item.u16_at(0)?, item.u16_at(3)?);
            if !(service.start..=service.end).contains(&value) {
                return None;
            }
            if let Some(previous) = service.characteristics.last_mut() {
                previous.end = declaration.saturating_sub(1);
            }
            service.characteristics.push(Characteristic {
                uuid: Uuid::parse(&item[5..])?,
                properties: item[2],
                value,
                end: service.end,
            });
            last = Some(value);
        }
        last
    }

    fn next_service(&mut self, service: usize, events: &mut Vec<Event>) {
        match self.services.get(service) {
            Some(s) => {
                let from = s.start;
                self.queue
                    .push_front(Request::Characteristics { service, from });
            }
            None => events.push(Event::Discovered(self.services.clone())),
        }
    }
}
