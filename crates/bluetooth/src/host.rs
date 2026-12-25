//! HCI commands and events, L2CAP, and connection state.

use crate::Fields;
use crate::att::{self, Characteristic, Client, Service, Uuid};
use alloc::{collections::BTreeMap, collections::VecDeque, string::String, vec::Vec};
use core::fmt;

const COMMAND: u8 = 1;
const ACL: u8 = 2;
const EVENT: u8 = 4;

const RESET: u16 = 0x0C03;
const SET_EVENT_MASK: u16 = 0x0C01;
const READ_BUFFER_SIZE: u16 = 0x1005;
const LE_SET_EVENT_MASK: u16 = 0x2001;
const LE_READ_BUFFER_SIZE: u16 = 0x2002;
const LE_SET_RANDOM_ADDRESS: u16 = 0x2005;
const LE_READ_FEATURES: u16 = 0x2003;
const LE_SCAN_PARAMETERS: u16 = 0x200B;
const LE_SCAN_ENABLE: u16 = 0x200C;
const LE_CONNECT: u16 = 0x200D;
const LE_EXTENDED_SCAN_PARAMETERS: u16 = 0x2041;
const LE_EXTENDED_SCAN_ENABLE: u16 = 0x2042;
const LE_EXTENDED_CONNECT: u16 = 0x2043;
const DISCONNECT: u16 = 0x0406;

/// L2CAP channels.
const CID_ATT: u16 = 4;
const CID_SIGNALLING: u16 = 5;
const CID_SECURITY: u16 = 6;

/// A device address, most significant byte first.
#[derive(Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct Address {
    pub bytes: [u8; 6],
    pub random: bool,
}

impl Address {
    fn parse(kind: u8, wire: &[u8]) -> Option<Self> {
        let mut bytes: [u8; 6] = wire.try_into().ok()?;
        bytes.reverse();
        Some(Address {
            bytes,
            random: kind & 1 != 0,
        })
    }

    fn wire(&self) -> [u8; 6] {
        let mut b = self.bytes;
        b.reverse();
        b
    }
}

impl fmt::Debug for Address {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        for (i, b) in self.bytes.iter().enumerate() {
            write!(f, "{}{b:02X}", if i > 0 { ":" } else { "" })?;
        }
        f.write_str(if self.random { "/random" } else { "/public" })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    Central,
    Peripheral,
}

/// `link` identifies a connection until its `Disconnected` event.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    /// The controller is initialised and uses this address.
    Ready {
        address: Address,
    },
    Advertisement {
        address: Address,
        rssi: i8,
        name: Option<String>,
        services: Vec<Uuid>,
        connectable: bool,
    },
    Connected {
        link: u16,
        address: Address,
        role: Role,
    },
    ConnectFailed {
        status: u8,
    },
    Disconnected {
        link: u16,
        reason: u8,
    },
    /// Result of [`Host::discover`].
    Discovered {
        link: u16,
        services: Vec<Service>,
    },
    Value {
        link: u16,
        handle: u16,
        data: Vec<u8>,
    },
    Written {
        link: u16,
        handle: u16,
    },
    RequestFailed {
        link: u16,
        handle: u16,
        error: u8,
    },
    Notification {
        link: u16,
        handle: u16,
        data: Vec<u8>,
    },
    /// The controller rejected a command.
    CommandFailed {
        opcode: u16,
        status: u8,
    },
}

struct Link {
    client: Client,
    /// Partly received L2CAP packet and its full length.
    partial: Vec<u8>,
    expect: usize,
    /// ACL packets the controller has not finished with.
    pending: usize,
}

pub struct Host {
    commands: VecDeque<Vec<u8>>,
    /// Commands the controller will accept now.
    credits: usize,
    data: VecDeque<(u16, Vec<u8>)>,
    acl_size: usize,
    acl_free: usize,
    address: Address,
    /// The controller accepted `address`.
    addressed: bool,
    ready: bool,
    /// The controller has the Bluetooth 5 extended advertising commands. The
    /// legacy ones must then not be mixed in.
    extended: bool,
    links: BTreeMap<u16, Link>,
}

impl Host {
    /// `random` becomes our address on the air, so that the permanent hardware
    /// address never leaves the device. Pass fresh random bytes at each start.
    pub fn new(random: [u8; 6]) -> Self {
        let mut host = Host {
            commands: VecDeque::new(),
            credits: 1,
            data: VecDeque::new(),
            acl_size: 27,
            acl_free: 0,
            address: Address::default(),
            addressed: false,
            ready: false,
            extended: false,
            links: BTreeMap::new(),
        };
        host.command(RESET, &[]);
        host.command(SET_EVENT_MASK, &0x2000_0000_0000_FFFF_u64.to_le_bytes());
        // Connection complete and advertising report, legacy and extended.
        host.command(LE_SET_EVENT_MASK, &0x1203_u64.to_le_bytes());
        host.command(LE_READ_FEATURES, &[]);
        host.command(LE_READ_BUFFER_SIZE, &[]);
        // The top two bits mark a static random address.
        let mut bytes = random;
        bytes[0] |= 0xC0;
        host.address = Address {
            bytes,
            random: true,
        };
        host.command(LE_SET_RANDOM_ADDRESS, &host.address.wire());
        host
    }

    fn command(&mut self, opcode: u16, parameters: &[u8]) {
        let mut packet = Vec::from([COMMAND]);
        packet.extend(opcode.to_le_bytes());
        packet.push(parameters.len() as u8);
        packet.extend(parameters);
        self.commands.push_back(packet);
    }

    // ---- requests ----

    /// Start or stop an active scan.
    pub fn scan(&mut self, on: bool) {
        // Active, every 60 ms for 30 ms, own address random, no filter.
        if self.extended {
            if on {
                self.command(LE_EXTENDED_SCAN_PARAMETERS, &[1, 0, 1, 1, 0x60, 0, 0x30, 0]);
            }
            self.command(LE_EXTENDED_SCAN_ENABLE, &[on as u8, 1, 0, 0, 0, 0]);
        } else {
            if on {
                self.command(LE_SCAN_PARAMETERS, &[1, 0x60, 0, 0x30, 0, 1, 0]);
            }
            self.command(LE_SCAN_ENABLE, &[on as u8, 1]);
        }
    }

    /// Connect to an advertiser. Stop scanning first.
    pub fn connect(&mut self, to: Address) {
        const SCAN: [u8; 4] = [0x60, 0, 0x30, 0];
        // Interval 30-50 ms, latency 0, timeout 5 s.
        const TIMING: [u8; 12] = [24, 0, 40, 0, 0, 0, 0xF4, 1, 0, 0, 0, 0];
        let (kind, wire) = ([to.random as u8], to.wire());
        if self.extended {
            // No filter list, own address random, 1M PHY.
            let p = [&[0, 1][..], &kind, &wire, &[1], &SCAN, &TIMING].concat();
            self.command(LE_EXTENDED_CONNECT, &p);
        } else {
            let p = [&SCAN[..], &[0], &kind, &wire, &[1], &TIMING].concat();
            self.command(LE_CONNECT, &p);
        }
    }

    pub fn disconnect(&mut self, link: u16) {
        let [a, b] = link.to_le_bytes();
        self.command(DISCONNECT, &[a, b, 0x13]);
    }

    fn client(&mut self, link: u16, f: impl FnOnce(&mut Client)) {
        if let Some(l) = self.links.get_mut(&link) {
            f(&mut l.client);
            self.pump(link);
        }
    }

    /// Find all services and characteristics.
    pub fn discover(&mut self, link: u16) {
        self.client(link, Client::discover);
    }

    pub fn read(&mut self, link: u16, handle: u16) {
        self.client(link, |c| c.read(handle));
    }

    pub fn write(&mut self, link: u16, handle: u16, value: &[u8]) {
        self.client(link, |c| c.write(handle, value));
    }

    /// Ask for notifications of a characteristic.
    pub fn subscribe(&mut self, link: u16, characteristic: &Characteristic) {
        self.client(link, |c| c.subscribe(characteristic));
    }

    // ---- transport ----

    /// The next H4 packet for the controller, within its flow control.
    pub fn transmit(&mut self) -> Option<Vec<u8>> {
        if self.credits > 0
            && let Some(packet) = self.commands.pop_front()
        {
            self.credits -= 1;
            return Some(packet);
        }
        if self.acl_free > 0
            && let Some((link, packet)) = self.data.pop_front()
        {
            self.acl_free -= 1;
            if let Some(l) = self.links.get_mut(&link) {
                l.pending += 1;
            }
            return Some(packet);
        }
        None
    }

    /// Queue an L2CAP packet, split to the controller's buffer size.
    fn send(&mut self, link: u16, cid: u16, payload: &[u8]) {
        let mut packet = Vec::with_capacity(payload.len() + 4);
        packet.extend((payload.len() as u16).to_le_bytes());
        packet.extend(cid.to_le_bytes());
        packet.extend(payload);
        for (i, part) in packet.chunks(self.acl_size).enumerate() {
            let boundary = if i == 0 { 0 } else { 1 << 12 };
            let mut acl = Vec::from([ACL]);
            acl.extend((link | boundary).to_le_bytes());
            acl.extend((part.len() as u16).to_le_bytes());
            acl.extend(part);
            self.data.push_back((link, acl));
        }
    }

    /// Move the client's next request into the send queue.
    fn pump(&mut self, link: u16) {
        let request = self.links.get_mut(&link).and_then(|l| l.client.transmit());
        if let Some(request) = request {
            self.send(link, CID_ATT, &request);
        }
    }

    /// Handle one H4 packet. Malformed packets are ignored.
    pub fn receive(&mut self, packet: &[u8]) -> Vec<Event> {
        let mut events = Vec::new();
        let _ = match packet.split_first() {
            Some((&EVENT, rest)) => self.event(rest, &mut events),
            Some((&ACL, rest)) => self.acl(rest, &mut events),
            _ => None,
        };
        events
    }

    fn event(&mut self, data: &[u8], events: &mut Vec<Event>) -> Option<()> {
        let code = data.u8_at(0)?;
        let p = data.get(2..2 + data.u8_at(1)? as usize)?;
        match code {
            // Command Complete
            0x0E => {
                self.credits = p.u8_at(0)? as usize;
                self.complete(p.u16_at(1)?, p.get(3..)?, events)?;
            }
            // Command Status
            0x0F => {
                self.credits = p.u8_at(1)? as usize;
                let (status, opcode) = (p.u8_at(0)?, p.u16_at(2)?);
                match (status, opcode) {
                    (0, _) => {}
                    (_, LE_CONNECT | LE_EXTENDED_CONNECT) => {
                        events.push(Event::ConnectFailed { status })
                    }
                    _ => events.push(Event::CommandFailed { opcode, status }),
                }
            }
            // Disconnection Complete
            0x05 => {
                let link = p.u16_at(1)? & 0xFFF;
                if p.u8_at(0)? == 0
                    && let Some(l) = self.links.remove(&link)
                {
                    self.acl_free += l.pending;
                    self.data.retain(|(to, _)| *to != link);
                    let reason = p.u8_at(3)?;
                    events.push(Event::Disconnected { link, reason });
                }
            }
            // Number Of Completed Packets
            0x13 => {
                for i in 0..p.u8_at(0)? as usize {
                    let link = p.u16_at(1 + i * 4)? & 0xFFF;
                    let count = p.u16_at(3 + i * 4)? as usize;
                    if let Some(l) = self.links.get_mut(&link) {
                        let count = count.min(l.pending);
                        l.pending -= count;
                        self.acl_free += count;
                    }
                }
            }
            // LE Meta
            0x3E => match p.u8_at(0)? {
                // The enhanced event only adds fields at the end.
                0x01 | 0x0A => self.connected(p.get(1..)?, events)?,
                0x02 => advertisements(p.get(1..)?, events)?,
                0x0D => extended_advertisements(p.get(1..)?, events)?,
                _ => {}
            },
            _ => {}
        }
        Some(())
    }

    fn complete(&mut self, opcode: u16, p: &[u8], events: &mut Vec<Event>) -> Option<()> {
        if opcode == 0 {
            return Some(()); // only grants credits
        }
        let status = p.u8_at(0)?;
        if status != 0 {
            events.push(Event::CommandFailed { opcode, status });
            return Some(());
        }
        match opcode {
            LE_READ_BUFFER_SIZE => {
                let (size, count) = (p.u16_at(1)? as usize, p.u8_at(3)? as usize);
                if size == 0 {
                    // LE shares the classic buffers.
                    self.command(READ_BUFFER_SIZE, &[]);
                } else {
                    (self.acl_size, self.acl_free) = (size.max(27), count);
                }
            }
            READ_BUFFER_SIZE => {
                self.acl_size = (p.u16_at(1)? as usize).max(27);
                self.acl_free = p.u16_at(4)? as usize;
                self.check_ready(events);
            }
            LE_READ_FEATURES => self.extended = p.u16_at(1)? & 1 << 12 != 0,
            LE_SET_RANDOM_ADDRESS => {
                self.addressed = true;
                self.check_ready(events);
            }
            _ => {}
        }
        Some(())
    }

    fn check_ready(&mut self, events: &mut Vec<Event>) {
        if !self.ready && self.acl_free > 0 && self.addressed {
            self.ready = true;
            let address = self.address;
            events.push(Event::Ready { address });
        }
    }

    fn connected(&mut self, p: &[u8], events: &mut Vec<Event>) -> Option<()> {
        let status = p.u8_at(0)?;
        if status != 0 {
            events.push(Event::ConnectFailed { status });
            return Some(());
        }
        let link = p.u16_at(1)? & 0xFFF;
        let role = if p.u8_at(3)? == 0 {
            Role::Central
        } else {
            Role::Peripheral
        };
        let address = Address::parse(p.u8_at(4)?, p.get(5..11)?)?;
        let state = Link {
            client: Client::new(),
            partial: Vec::new(),
            expect: 0,
            pending: 0,
        };
        self.links.insert(link, state);
        events.push(Event::Connected {
            link,
            address,
            role,
        });
        self.pump(link);
        Some(())
    }

    fn acl(&mut self, data: &[u8], events: &mut Vec<Event>) -> Option<()> {
        let head = data.u16_at(0)?;
        let link = head & 0xFFF;
        let part = data.get(4..4 + data.u16_at(2)? as usize)?;
        let l = self.links.get_mut(&link)?;
        if head >> 12 & 3 == 1 {
            // Continuation, valid only after a start.
            if l.partial.is_empty() {
                return None;
            }
            l.partial.extend(part);
        } else {
            l.expect = part.u16_at(0)? as usize + 4;
            l.partial = part.to_vec();
        }
        if l.partial.len() < l.expect {
            return Some(());
        }
        let packet = core::mem::take(&mut l.partial);
        let (cid, body) = (packet.u16_at(2)?, packet.get(4..l.expect)?);
        match cid {
            CID_ATT => {
                let (found, reply) = l.client.receive(body);
                if let Some(reply) = reply {
                    self.send(link, CID_ATT, &reply);
                }
                events.extend(found.into_iter().map(|e| match e {
                    att::Event::Discovered(services) => Event::Discovered { link, services },
                    att::Event::Value(handle, data) => Event::Value { link, handle, data },
                    att::Event::Written(handle) => Event::Written { link, handle },
                    att::Event::Failed(handle, error) => Event::RequestFailed {
                        link,
                        handle,
                        error,
                    },
                    att::Event::Notification(handle, data) => {
                        Event::Notification { link, handle, data }
                    }
                }));
                self.pump(link);
            }
            // Refuse every signalling request: command not understood.
            CID_SIGNALLING if !matches!(body.u8_at(0)?, 0x01 | 0x07 | 0x13 | 0x15) => {
                self.send(link, CID_SIGNALLING, &[0x01, body.u8_at(1)?, 2, 0, 0, 0]);
            }
            // Refuse pairing: not supported.
            CID_SECURITY if body.u8_at(0)? != 0x05 => {
                self.send(link, CID_SECURITY, &[0x05, 0x05]);
            }
            _ => {}
        }
        Some(())
    }
}

/// Parse an LE Advertising Report. Controllers send one report per event;
/// others in the same event are laid out field by field and handled too.
fn advertisements(p: &[u8], events: &mut Vec<Event>) -> Option<()> {
    let count = p.u8_at(0)? as usize;
    let mut at = 1 + count * 8;
    let lengths = p.get(at..at + count)?;
    at += count;
    for (i, len) in lengths.iter().enumerate() {
        let address = 1 + 2 * count + 6 * i;
        let data = p.get(at..at + *len as usize)?;
        at += *len as usize;
        let rssi =
            p.u8_at(1 + 9 * count + lengths.iter().map(|l| *l as usize).sum::<usize>() + i)?;
        let (name, services) = advertised(data);
        events.push(Event::Advertisement {
            address: Address::parse(p.u8_at(1 + count + i)?, p.get(address..address + 6)?)?,
            rssi: rssi as i8,
            name,
            services,
            connectable: matches!(p.u8_at(1 + i)?, 0 | 1),
        });
    }
    Some(())
}

fn extended_advertisements(p: &[u8], events: &mut Vec<Event>) -> Option<()> {
    let mut rest = p.get(1..)?;
    for _ in 0..p.u8_at(0)? {
        let len = rest.u8_at(23)? as usize;
        let (name, services) = advertised(rest.get(24..24 + len)?);
        events.push(Event::Advertisement {
            address: Address::parse(rest.u8_at(2)?, rest.get(3..9)?)?,
            rssi: rest.u8_at(13)? as i8,
            name,
            services,
            connectable: rest.u16_at(0)? & 1 != 0,
        });
        rest = &rest[24 + len..];
    }
    Some(())
}

/// Name and service UUIDs from advertising data.
fn advertised(data: &[u8]) -> (Option<String>, Vec<Uuid>) {
    let (mut name, mut services) = (None, Vec::new());
    let mut rest = data;
    while let Some((&n, after)) = rest.split_first() {
        let Some(field) = after.get(..n as usize) else {
            break;
        };
        rest = &after[n as usize..];
        let Some((&kind, body)) = field.split_first() else {
            continue;
        };
        match kind {
            0x08 | 0x09 => name = Some(String::from_utf8_lossy(body).into_owned()),
            0x02 | 0x03 => {
                let short = body.as_chunks().0.iter();
                services.extend(short.map(|u| Uuid::short(u16::from_le_bytes(*u))));
            }
            0x06 | 0x07 => {
                for u in body.as_chunks::<16>().0 {
                    let mut u = *u;
                    u.reverse();
                    services.push(Uuid(u));
                }
            }
            _ => {}
        }
    }
    (name, services)
}
