//! A simulated access point, and a session between it and a station.

use rosp_wifi::crypto::{self, Keys};
use rosp_wifi::frame::{Header, KeyFrame, Mac, RSN, info, kind, snap, unsnap};
use rosp_wifi::{Event, Station};

pub const AP: Mac = [2, 0, 0, 0, 0, 0xA0];
pub const STA: Mac = [2, 0, 0, 0, 0, 0x57];
pub const SSID: &[u8] = b"rosp-test";
pub const PASSPHRASE: &str = "correct horse battery";
pub const GTK: [u8; 16] = [0x6B; 16];

pub struct AccessPoint {
    psk: [u8; 32],
    nonce: [u8; 32],
    pub keys: Option<Keys>,
    pub rsn: Vec<u8>,
    pub replay: u64,
    pub sent: u64,
    pub connected: bool,
    /// Ethernet payloads received.
    pub inbox: Vec<Vec<u8>>,
    pub last_pn: u64,
}

impl AccessPoint {
    pub fn new(passphrase: &str) -> Self {
        AccessPoint {
            psk: crypto::psk(passphrase, SSID),
            nonce: [0x41; 32],
            keys: None,
            rsn: RSN.to_vec(),
            replay: 0,
            sent: 0,
            connected: false,
            inbox: Vec::new(),
            last_pn: 0,
        }
    }

    pub fn beacon(&self) -> Vec<u8> {
        let header = Header::new(kind::BEACON, 0, [0xFF; 6], AP, AP, 0);
        let mut f = header.raw.to_vec();
        f.extend([0; 8]);
        f.extend([100, 0, 0x11, 0, 0, SSID.len() as u8]);
        f.extend(SSID);
        f.extend([1, 4, 0x82, 0x84, 0x8B, 0x96, 3, 1, 6]);
        f.extend(&self.rsn);
        f
    }

    fn send(&self, kind: u8, flags: u8, body: &[u8]) -> Vec<u8> {
        [&Header::new(kind, flags, STA, AP, AP, 0).raw[..], body].concat()
    }

    fn eapol(&mut self, info: u16, data: Vec<u8>) -> Vec<u8> {
        self.replay += 1;
        let key = KeyFrame {
            info,
            replay: self.replay,
            nonce: self.nonce,
            mic: [0; 16],
            data,
        };
        let kck = self
            .keys
            .as_ref()
            .filter(|_| info & info::MIC != 0)
            .map(|k| k.kck);
        self.send(kind::DATA, 2, &snap(0x888E, &key.build(kck.as_ref())))
    }

    pub fn message_1(&mut self) -> Vec<u8> {
        self.eapol(info::VERSION | info::PAIRWISE | info::ACK, vec![])
    }

    pub fn message_3(&mut self) -> Vec<u8> {
        let mut data = self.rsn.clone();
        data.extend([0xDD, 22, 0, 0x0F, 0xAC, 1, 1, 0]);
        data.extend(GTK);
        data.push(0xDD); // padding, as the standard prescribes
        data.resize(data.len().next_multiple_of(8), 0);
        let data = crypto::wrap(&self.keys.as_ref().unwrap().kek, &data);
        let flags = info::INSTALL | info::ACK | info::MIC | info::SECURE | info::ENCRYPTED;
        self.eapol(info::VERSION | info::PAIRWISE | flags, data)
    }

    /// Encrypted data to the station, or to everyone with the group key.
    pub fn data(&mut self, payload: &[u8], group: bool) -> Vec<u8> {
        self.sent += 1;
        let to = if group { [0xFF; 6] } else { STA };
        let header = Header::new(kind::DATA, 0x42, to, AP, AP, 0);
        let tk = if group {
            GTK
        } else {
            self.keys.as_ref().unwrap().tk
        };
        let body = snap(0x0800, payload);
        [
            &header.raw[..],
            &crypto::seal(&tk, &header.raw, self.sent, group as u8, &body),
        ]
        .concat()
    }

    pub fn receive(&mut self, frame: &[u8]) -> Vec<Vec<u8>> {
        let header = Header::parse(frame).unwrap();
        assert_eq!((header.to(), header.from()), (AP, STA));
        let body = &frame[24..];
        match header.kind() {
            kind::AUTHENTICATE => vec![self.send(kind::AUTHENTICATE, 0, &[0, 0, 2, 0, 0, 0])],
            kind::ASSOCIATE => {
                assert!(body.windows(22).any(|w| w == RSN), "asks for WPA2");
                let done = self.send(kind::ASSOCIATED, 0, &[0x11, 0, 0, 0, 1, 0xC0]);
                vec![done, self.message_1()]
            }
            kind::DATA if header.protected() => {
                let tk = self.keys.as_ref().unwrap().tk;
                let (pn, plain) = crypto::open(&tk, &header.raw, None, body).expect("decrypts");
                assert!(pn > self.last_pn, "packet numbers must never repeat");
                self.last_pn = pn;
                if let (0x0800, payload) = unsnap(&plain).unwrap() {
                    self.inbox.push(payload.to_vec());
                }
                vec![]
            }
            kind::DATA => {
                let (_, eapol) = unsnap(body).unwrap();
                let key = KeyFrame::parse(eapol).unwrap();
                assert_eq!(key.replay, self.replay);
                if key.info & info::SECURE != 0 {
                    assert!(KeyFrame::verify(eapol, &self.keys.as_ref().unwrap().kck));
                    self.connected = true;
                    return vec![];
                }
                let keys = Keys::derive(&self.psk, (AP, &self.nonce), (STA, &key.nonce));
                if !KeyFrame::verify(eapol, &keys.kck) {
                    return vec![]; // wrong passphrase
                }
                self.keys = Some(keys);
                vec![self.message_3()]
            }
            other => panic!("unexpected frame {other:#x}"),
        }
    }
}

pub struct Air {
    pub ap: AccessPoint,
    pub station: Station,
    pub events: Vec<Event>,
    /// Every frame sent, in order.
    pub capture: Vec<Vec<u8>>,
}

impl Air {
    pub fn new(ap: AccessPoint) -> Self {
        let station = Station::new(STA);
        Air {
            ap,
            station,
            events: vec![],
            capture: vec![],
        }
    }

    /// Deliver a frame to the station, and carry the conversation on until
    /// neither side has more to say.
    pub fn to_station(&mut self, frame: Vec<u8>) {
        let mut queue = vec![frame];
        while !queue.is_empty() {
            let frame = queue.remove(0);
            self.capture.push(frame.clone());
            for event in self.station.receive(&frame) {
                if let Event::Transmit(frame) = &event {
                    queue.extend(self.to_ap(frame.clone()));
                } else {
                    self.events.push(event);
                }
            }
        }
    }

    pub fn to_ap(&mut self, frame: Vec<u8>) -> Vec<Vec<u8>> {
        self.capture.push(frame.clone());
        self.ap.receive(&frame)
    }

    /// Scan, join and run the handshake.
    pub fn connect(&mut self) {
        let beacon = self.ap.beacon();
        self.to_station(beacon);
        let Some(Event::Found(network)) = self.events.pop() else {
            panic!("no network found");
        };
        let auth = self.station.join(&network, PASSPHRASE, [0x53; 32]).unwrap();
        for frame in self.to_ap(auth) {
            self.to_station(frame);
        }
    }

    pub fn ethernet(payload: &[u8]) -> Vec<u8> {
        [&AP[..], &STA, &[8, 0], payload].concat()
    }
}
