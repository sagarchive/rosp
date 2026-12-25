//! 802.11 frame layout: beacons, management frames and EAPOL-Key.

use alloc::{string::String, vec::Vec};

pub type Mac = [u8; 6];

pub const BROADCAST: Mac = [0xFF; 6];
pub const ETHERTYPE_EAPOL: u16 = 0x888E;

/// RSN element for CCMP with a pre-shared key, as this station requests it.
pub const RSN: [u8; 22] = [
    0x30, 20, 1, 0, 0, 0x0F, 0xAC, 4, 1, 0, 0, 0x0F, 0xAC, 4, 1, 0, 0, 0x0F, 0xAC, 2, 0, 0,
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Security {
    Open,
    /// WPA2-Personal with CCMP: the only kind this station joins.
    Wpa2,
    /// WEP, TKIP-only, enterprise, WPA3-only or anything unrecognised.
    Unsupported,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Network {
    pub bssid: Mac,
    pub ssid: Vec<u8>,
    pub channel: u8,
    pub security: Security,
    /// The RSN element exactly as advertised. The access point must repeat it
    /// inside the handshake, which exposes a forged beacon.
    pub rsn: Vec<u8>,
}

impl Network {
    pub fn name(&self) -> String {
        String::from_utf8_lossy(&self.ssid).into_owned()
    }
}

/// Header of a three-address frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Header {
    pub raw: [u8; 24],
}

impl Header {
    /// `kind` is the first frame-control byte, `flags` the second.
    pub fn new(kind: u8, flags: u8, to: Mac, from: Mac, third: Mac, sequence: u16) -> Self {
        let mut raw = [0; 24];
        raw[0] = kind;
        raw[1] = flags;
        raw[4..10].copy_from_slice(&to);
        raw[10..16].copy_from_slice(&from);
        raw[16..22].copy_from_slice(&third);
        raw[22..].copy_from_slice(&(sequence << 4).to_le_bytes());
        Header { raw }
    }

    pub fn parse(frame: &[u8]) -> Option<Self> {
        Some(Header {
            raw: frame.get(..24)?.try_into().ok()?,
        })
    }

    fn address(&self, at: usize) -> Mac {
        core::array::from_fn(|i| self.raw[at + i])
    }

    pub fn kind(&self) -> u8 {
        self.raw[0]
    }

    pub fn protected(&self) -> bool {
        self.raw[1] & 0x40 != 0
    }

    pub fn from_ds(&self) -> bool {
        self.raw[1] & 3 == 2
    }

    pub fn to(&self) -> Mac {
        self.address(4)
    }

    pub fn from(&self) -> Mac {
        self.address(10)
    }

    pub fn third(&self) -> Mac {
        self.address(16)
    }
}

/// First-byte values of the frames this station understands.
pub mod kind {
    pub const ASSOCIATE: u8 = 0x00;
    pub const ASSOCIATED: u8 = 0x10;
    pub const PROBE_RESPONSE: u8 = 0x50;
    pub const BEACON: u8 = 0x80;
    pub const DISASSOCIATE: u8 = 0xA0;
    pub const AUTHENTICATE: u8 = 0xB0;
    pub const DEAUTHENTICATE: u8 = 0xC0;
    pub const DATA: u8 = 0x08;
    pub const QOS_DATA: u8 = 0x88;
}

/// Tagged elements, stopping at the first that is cut short.
pub fn elements(mut data: &[u8]) -> impl Iterator<Item = (u8, &[u8])> {
    core::iter::from_fn(move || {
        let (&[id, len], rest) = data.split_first_chunk()?;
        let body = rest.get(..len as usize)?;
        data = &rest[len as usize..];
        Some((id, body))
    })
}

/// Parse a beacon or probe response.
pub fn beacon(frame: &[u8]) -> Option<Network> {
    let header = Header::parse(frame)?;
    // Timestamp, interval, capabilities.
    let fixed = frame.get(24..36)?;
    let privacy = fixed[10] & 0x10 != 0;
    let mut network = Network {
        bssid: header.third(),
        ssid: Vec::new(),
        channel: 0,
        security: if privacy {
            Security::Unsupported
        } else {
            Security::Open
        },
        rsn: Vec::new(),
    };
    for (id, body) in elements(&frame[36..]) {
        match id {
            0 if body.len() <= 32 => network.ssid = body.to_vec(),
            3 => network.channel = *body.first()?,
            48 => {
                network.rsn = [&[48, body.len() as u8], body].concat();
                network.security = match accepts_psk(body) {
                    Some(true) => Security::Wpa2,
                    _ => Security::Unsupported,
                };
            }
            _ => {}
        }
    }
    Some(network)
}

/// Whether an RSN element offers CCMP pairwise and group keys with a PSK, and
/// does not require protected management frames, which we lack.
fn accepts_psk(rsn: &[u8]) -> Option<bool> {
    const CCMP: [u8; 4] = [0, 0x0F, 0xAC, 4];
    const PSK: [u8; 4] = [0, 0x0F, 0xAC, 2];
    let list = |at: usize| -> Option<(&[[u8; 4]], usize)> {
        let n = u16::from_le_bytes([*rsn.get(at)?, *rsn.get(at + 1)?]) as usize;
        let end = at + 2 + n * 4;
        Some((rsn.get(at + 2..end)?.as_chunks().0, end))
    };
    let group = rsn.get(2..6)? == CCMP;
    let (pairwise, at) = list(6)?;
    let (methods, at) = list(at)?;
    let required = rsn.get(at).is_some_and(|c| c & 0x40 != 0);
    Some(
        rsn[..2] == [1, 0]
            && group
            && pairwise.contains(&CCMP)
            && methods.contains(&PSK)
            && !required,
    )
}

/// Body of a data frame: LLC/SNAP header, then the payload.
pub fn snap(ethertype: u16, payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::from([0xAA, 0xAA, 3, 0, 0, 0]);
    out.extend(ethertype.to_be_bytes());
    out.extend(payload);
    out
}

pub fn unsnap(body: &[u8]) -> Option<(u16, &[u8])> {
    let (head, payload) = body.split_first_chunk::<8>()?;
    let ethertype = u16::from_be_bytes([head[6], head[7]]);
    (head[..6] == [0xAA, 0xAA, 3, 0, 0, 0]).then_some((ethertype, payload))
}

/// EAPOL-Key information bits.
pub mod info {
    /// HMAC-SHA1 integrity with AES key wrap.
    pub const VERSION: u16 = 2;
    pub const VERSION_MASK: u16 = 7;
    pub const PAIRWISE: u16 = 1 << 3;
    pub const INSTALL: u16 = 1 << 6;
    pub const ACK: u16 = 1 << 7;
    pub const MIC: u16 = 1 << 8;
    pub const SECURE: u16 = 1 << 9;
    pub const ENCRYPTED: u16 = 1 << 12;
}

/// An EAPOL-Key frame, starting at the EAPOL header.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyFrame {
    pub info: u16,
    pub replay: u64,
    pub nonce: [u8; 32],
    pub mic: [u8; 16],
    pub data: Vec<u8>,
}

const MIC_AT: usize = 81;

impl KeyFrame {
    pub fn parse(eapol: &[u8]) -> Option<Self> {
        let array = |at: usize| -> Option<&[u8]> { eapol.get(at..) };
        // EAPOL-Key packet type and the RSN descriptor.
        if *eapol.get(1)? != 3 || *eapol.get(4)? != 2 {
            return None;
        }
        let len = u16::from_be_bytes(*array(97)?.first_chunk()?) as usize;
        Some(KeyFrame {
            info: u16::from_be_bytes(*array(5)?.first_chunk()?),
            replay: u64::from_be_bytes(*array(9)?.first_chunk()?),
            nonce: *array(17)?.first_chunk()?,
            mic: *array(MIC_AT)?.first_chunk()?,
            data: eapol.get(99..99 + len)?.to_vec(),
        })
    }

    /// Serialise, with a MIC over the whole frame if a key is given.
    pub fn build(&self, kck: Option<&[u8; 16]>) -> Vec<u8> {
        let mut out = Vec::from([2, 3]);
        out.extend((95 + self.data.len() as u16).to_be_bytes());
        out.push(2);
        out.extend(self.info.to_be_bytes());
        // Key length: only the access point states it.
        let length: u16 = if self.info & info::ACK != 0 { 16 } else { 0 };
        out.extend(length.to_be_bytes());
        out.extend(self.replay.to_be_bytes());
        out.extend(self.nonce);
        out.extend([0; 32]); // IV, sequence counter, reserved
        out.extend([0; 16]);
        out.extend((self.data.len() as u16).to_be_bytes());
        out.extend(&self.data);
        if let Some(kck) = kck {
            let mic = crate::crypto::hmac_sha1(kck, &[&out]);
            out[MIC_AT..MIC_AT + 16].copy_from_slice(&mic[..16]);
        }
        out
    }

    /// Check the MIC of a received frame.
    pub fn verify(eapol: &[u8], kck: &[u8; 16]) -> bool {
        let Some(len) = eapol.get(2..4).map(|l| u16::from_be_bytes([l[0], l[1]])) else {
            return false;
        };
        let Some(frame) = eapol.get(..4 + len as usize) else {
            return false;
        };
        let (Some(before), Some(mic), Some(after)) = (
            frame.get(..MIC_AT),
            frame.get(MIC_AT..MIC_AT + 16),
            frame.get(MIC_AT + 16..),
        ) else {
            return false;
        };
        let want = crate::crypto::hmac_sha1(kck, &[before, &[0; 16], after]);
        crate::crypto::equal(&want[..16], mic)
    }
}
