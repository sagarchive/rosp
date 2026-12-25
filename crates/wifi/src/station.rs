//! Station state machine: authenticate, associate, four-way handshake, data.

use crate::crypto::{self, Keys};
use crate::frame::{
    ETHERTYPE_EAPOL, Header, KeyFrame, Mac, Network, RSN, Security, beacon, elements, info, kind,
    snap, unsnap,
};
use alloc::vec::Vec;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    /// The network does not offer WPA2-Personal with CCMP.
    Security,
    /// Passphrases have 8 to 63 printable ASCII characters.
    Passphrase,
    NotConnected,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    Found(Network),
    /// Send these frames.
    Transmit(Vec<u8>),
    /// Keys are installed; data can flow.
    Connected,
    /// The access point refused us, with its status code.
    Refused(u16),
    /// The access point ended the connection, with its reason code.
    Disconnected(u16),
    /// The handshake was not what the beacon promised, or did not verify.
    HandshakeFailed(&'static str),
    /// An Ethernet frame: destination, source, type, payload.
    Data(Vec<u8>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    Idle,
    Authenticating,
    Associating,
    Handshake,
    Connected,
}

#[derive(Clone)]
struct Join {
    network: Network,
    psk: [u8; 32],
    nonce: [u8; 32],
    /// Derived when message 1 arrives.
    keys: Option<Keys>,
    /// Highest replay counter accepted in an authenticated message.
    replay: Option<u64>,
}

/// Group key by key ID, with the last packet number received under it.
type GroupKey = ([u8; 16], u64);

#[derive(Clone)]
pub struct Station {
    mac: Mac,
    state: State,
    join: Option<Join>,
    sequence: u16,
    /// Last packet number sent. Never reset while a key is in use: repeating
    /// one breaks CCMP.
    sent: u64,
    /// Last packet number received, per traffic class.
    received: [u64; 16],
    group: [Option<GroupKey>; 4],
}

impl Station {
    pub fn new(mac: Mac) -> Self {
        Station {
            mac,
            state: State::Idle,
            join: None,
            sequence: 0,
            sent: 0,
            received: [0; 16],
            group: [None; 4],
        }
    }

    pub fn is_connected(&self) -> bool {
        self.state == State::Connected
    }

    /// Start joining a network and return the first frame to send. `nonce` must
    /// be fresh and random. Call again if there is no progress in a second.
    pub fn join(
        &mut self,
        network: &Network,
        passphrase: &str,
        nonce: [u8; 32],
    ) -> Result<Vec<u8>, Error> {
        if network.security != Security::Wpa2 {
            return Err(Error::Security);
        }
        let printable = passphrase.bytes().all(|b| (32..127).contains(&b));
        if !(8..=63).contains(&passphrase.len()) || !printable {
            return Err(Error::Passphrase);
        }
        self.join = Some(Join {
            psk: crypto::psk(passphrase, &network.ssid),
            network: network.clone(),
            nonce,
            keys: None,
            replay: None,
        });
        self.state = State::Authenticating;
        // Open system authentication, transaction 1. WPA2 proves the key later.
        Ok(self.management(network.bssid, kind::AUTHENTICATE, &[0, 0, 1, 0, 0, 0]))
    }

    fn header(&mut self, kind: u8, flags: u8, to: Mac, third: Mac) -> Header {
        self.sequence = (self.sequence + 1) & 0xFFF;
        Header::new(kind, flags, to, self.mac, third, self.sequence)
    }

    fn management(&mut self, ap: Mac, kind: u8, body: &[u8]) -> Vec<u8> {
        let header = self.header(kind, 0, ap, ap);
        [&header.raw, body].concat()
    }

    /// Encrypt an Ethernet frame for the access point.
    pub fn protect(&mut self, ethernet: &[u8]) -> Result<Vec<u8>, Error> {
        let (Some((head, payload)), true) =
            (ethernet.split_first_chunk::<14>(), self.is_connected())
        else {
            return Err(Error::NotConnected);
        };
        let to: Mac = core::array::from_fn(|i| head[i]);
        self.encrypt(to, &snap(u16::from_be_bytes([head[12], head[13]]), payload))
    }

    fn encrypt(&mut self, to: Mac, body: &[u8]) -> Result<Vec<u8>, Error> {
        let join = self.join.as_ref().ok_or(Error::NotConnected)?;
        let (ap, tk) = (
            join.network.bssid,
            join.keys.as_ref().ok_or(Error::NotConnected)?.tk,
        );
        let header = self.header(kind::DATA, 0x41, ap, to);
        self.sent += 1;
        let sealed = crypto::seal(&tk, &header.raw, self.sent, 0, body);
        Ok([&header.raw[..], &sealed].concat())
    }

    /// Handle a received frame. Anything malformed, for someone else or out of
    /// turn is ignored.
    pub fn receive(&mut self, frame: &[u8]) -> Vec<Event> {
        let mut events = Vec::new();
        let _ = self.handle(frame, &mut events);
        events
    }

    fn handle(&mut self, frame: &[u8], events: &mut Vec<Event>) -> Option<()> {
        let header = Header::parse(frame)?;
        if matches!(header.kind(), kind::BEACON | kind::PROBE_RESPONSE) {
            events.push(Event::Found(beacon(frame)?));
            return Some(());
        }
        let ap = self.join.as_ref()?.network.bssid;
        let body = &frame[24..];
        if header.from() != ap || header.to() != self.mac && header.to()[0] & 1 == 0 {
            return None;
        }
        let code = |at: usize| Some(u16::from_le_bytes([*body.get(at)?, *body.get(at + 1)?]));
        match (header.kind(), self.state) {
            (kind::AUTHENTICATE, State::Authenticating) if code(2)? == 2 => {
                if code(4)? != 0 {
                    self.state = State::Idle;
                    events.push(Event::Refused(code(4)?));
                    return Some(());
                }
                self.state = State::Associating;
                let ssid = self.join.as_ref()?.network.ssid.clone();
                // Capabilities: ESS and privacy. Listen interval 10.
                let mut request = Vec::from([0x11, 0, 10, 0, 0, ssid.len() as u8]);
                request.extend(ssid);
                // Rates: 1, 2, 5.5, 11 (basic), 6, 12, 24, 54 Mb/s.
                request.extend([1, 8, 0x82, 0x84, 0x8B, 0x96, 12, 24, 48, 108]);
                request.extend(RSN);
                let frame = self.management(ap, kind::ASSOCIATE, &request);
                events.push(Event::Transmit(frame));
            }
            (kind::ASSOCIATED, State::Associating) => {
                if code(2)? != 0 {
                    self.state = State::Idle;
                    events.push(Event::Refused(code(2)?));
                    return Some(());
                }
                self.state = State::Handshake;
            }
            // Without protected management frames these can be forged. The
            // worst that achieves is a reconnect.
            (kind::DEAUTHENTICATE | kind::DISASSOCIATE, s) if s != State::Idle => {
                self.leave();
                events.push(Event::Disconnected(code(0)?));
            }
            (kind::DATA | kind::QOS_DATA, State::Handshake | State::Connected)
                if header.from_ds() =>
            {
                self.data(&header, body, events)?;
            }
            _ => {}
        }
        Some(())
    }

    /// Forget keys and state.
    fn leave(&mut self) {
        *self = Station {
            sequence: self.sequence,
            ..Station::new(self.mac)
        };
    }

    fn data(&mut self, header: &Header, body: &[u8], events: &mut Vec<Event>) -> Option<()> {
        let (tid, body) = match header.kind() {
            kind::QOS_DATA => (Some(*body.first()? & 0x0F), body.get(2..)?),
            _ => (None, body),
        };
        if !header.protected() {
            // Only the handshake may arrive in the clear. That includes a
            // repeat of message 3 after we installed the key: the access point
            // has none until our message 4 gets through.
            let (ethertype, payload) = unsnap(body)?;
            if ethertype == ETHERTYPE_EAPOL {
                self.key_frame(payload, true, events);
            }
            return Some(());
        }
        let group = header.to()[0] & 1 != 0;
        let key_id = (*body.get(3)? >> 6) as usize;
        let (key, last) = if group {
            self.group[key_id]?
        } else {
            let tk = self.join.as_ref()?.keys.as_ref()?.tk;
            (tk, self.received[tid.unwrap_or(0) as usize])
        };
        let (pn, plain) = crypto::open(&key, &header.raw, tid, body)?;
        if pn <= last {
            return None; // replayed
        }
        if group {
            self.group[key_id] = Some((key, pn));
        } else {
            self.received[tid.unwrap_or(0) as usize] = pn;
        }
        let (ethertype, payload) = unsnap(&plain)?;
        if ethertype == ETHERTYPE_EAPOL {
            self.key_frame(payload, false, events);
            return Some(());
        }
        let mut ethernet = header.to().to_vec();
        ethernet.extend(header.third());
        ethernet.extend(ethertype.to_be_bytes());
        ethernet.extend(payload);
        events.push(Event::Data(ethernet));
        Some(())
    }

    fn key_frame(&mut self, eapol: &[u8], clear: bool, events: &mut Vec<Event>) {
        let outcome = match KeyFrame::parse(eapol) {
            Some(key) if key.info & info::VERSION_MASK == info::VERSION => {
                if key.info & info::PAIRWISE == 0 || key.info & info::ACK == 0 {
                    Ok(None)
                } else if key.info & info::MIC == 0 {
                    Ok(self.message_1(&key))
                } else {
                    self.message_3(eapol, &key, clear, events)
                }
            }
            _ => Ok(None),
        };
        match outcome {
            Ok(Some(frame)) => events.push(Event::Transmit(frame)),
            Ok(None) => {}
            Err(reason) => {
                self.leave();
                events.push(Event::HandshakeFailed(reason));
            }
        }
    }

    /// Wrap a reply, in the clear if the request was.
    fn eapol(&mut self, key: &KeyFrame, kck: &[u8; 16], clear: bool) -> Option<Vec<u8>> {
        let body = snap(ETHERTYPE_EAPOL, &key.build(Some(kck)));
        let ap = self.join.as_ref()?.network.bssid;
        if !clear {
            return self.encrypt(ap, &body).ok();
        }
        let header = self.header(kind::DATA, 1, ap, ap);
        Some([&header.raw[..], &body].concat())
    }

    /// The access point's nonce. Unauthenticated, so once keys are installed it
    /// must change nothing.
    fn message_1(&mut self, key: &KeyFrame) -> Option<Vec<u8>> {
        if self.state != State::Handshake {
            return None;
        }
        let mac = self.mac;
        let join = self.join.as_mut()?;
        let ap = (join.network.bssid, &key.nonce);
        let keys = Keys::derive(&join.psk, ap, (mac, &join.nonce));
        join.keys = Some(keys.clone());
        let reply = KeyFrame {
            info: info::VERSION | info::PAIRWISE | info::MIC,
            replay: key.replay,
            nonce: join.nonce,
            mic: [0; 16],
            data: RSN.to_vec(),
        };
        self.eapol(&reply, &keys.kck, true)
    }

    /// Proof that the access point knows the key, and the group key.
    fn message_3(
        &mut self,
        eapol: &[u8],
        key: &KeyFrame,
        clear: bool,
        events: &mut Vec<Event>,
    ) -> Result<Option<Vec<u8>>, &'static str> {
        let Some(join) = self.join.as_mut() else {
            return Ok(None);
        };
        let Some(keys) = join.keys.clone() else {
            return Ok(None);
        };
        // A bad MIC is most often a wrong passphrase on one side; ignore the
        // frame, since anyone can send one.
        if !KeyFrame::verify(eapol, &keys.kck) || join.replay.is_some_and(|r| key.replay <= r) {
            return Ok(None);
        }
        join.replay = Some(key.replay);
        let wanted = info::INSTALL | info::SECURE | info::ENCRYPTED;
        if key.info & wanted != wanted {
            return Err("message 3 lacks required flags");
        }
        let data = crypto::unwrap(&keys.kek, &key.data).ok_or("group key does not unwrap")?;
        let mut group = None;
        let mut rsn = None;
        for (id, body) in elements(&data) {
            match (id, body) {
                (48, _) if rsn.is_none() => rsn = Some([&[48, body.len() as u8], body].concat()),
                // Group key, tagged by key ID.
                (0xDD, [0, 0x0F, 0xAC, 1, id, _, gtk @ ..]) => {
                    let gtk: Result<[u8; 16], _> = gtk.try_into();
                    group = Some((id & 3, gtk.map_err(|_| "group key length")?));
                }
                _ => {}
            }
        }
        if rsn.as_ref() != Some(&join.network.rsn) {
            return Err("security differs from the beacon");
        }
        let (id, gtk) = group.ok_or("no group key")?;
        let reply = KeyFrame {
            info: info::VERSION | info::PAIRWISE | info::MIC | info::SECURE,
            replay: key.replay,
            nonce: [0; 32],
            mic: [0; 16],
            data: Vec::new(),
        };
        let frame = self.eapol(&reply, &keys.kck, clear);
        // Install once. A repeated message 3 means message 4 was lost: answer
        // it, but resetting packet numbers would reuse nonces (KRACK).
        if self.state == State::Handshake {
            self.state = State::Connected;
            self.group[id as usize] = Some((gtk, 0));
            if let Some(frame) = frame {
                events.push(Event::Transmit(frame));
            }
            events.push(Event::Connected);
            return Ok(None);
        }
        Ok(frame)
    }
}
