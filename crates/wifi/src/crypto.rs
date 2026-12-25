//! WPA2 key derivation, key wrap and CCMP.

use crate::frame::Mac;
use aes::Aes128;
use aes::cipher::{BlockDecrypt, BlockEncrypt, KeyInit, generic_array::GenericArray};
use alloc::vec::Vec;
use ccm::{Ccm, aead::Aead, aead::Payload, consts::U8, consts::U13};
use hmac::{Hmac, Mac as _};
use sha1::Sha1;

/// Pre-shared key from a passphrase and SSID.
pub fn psk(passphrase: &str, ssid: &[u8]) -> [u8; 32] {
    let mut key = [0; 32];
    pbkdf2::pbkdf2_hmac::<Sha1>(passphrase.as_bytes(), ssid, 4096, &mut key);
    key
}

pub fn hmac_sha1(key: &[u8], parts: &[&[u8]]) -> [u8; 20] {
    // HMAC accepts a key of any length.
    let Ok(mut mac) = <Hmac<Sha1> as hmac::Mac>::new_from_slice(key) else {
        return [0; 20];
    };
    for part in parts {
        mac.update(part);
    }
    mac.finalize().into_bytes().into()
}

/// Pairwise keys for one association.
#[derive(Clone)]
pub struct Keys {
    /// Confirms EAPOL-Key frames.
    pub kck: [u8; 16],
    /// Wraps the group key.
    pub kek: [u8; 16],
    /// Encrypts data.
    pub tk: [u8; 16],
}

impl Keys {
    /// PRF-384 over both addresses and nonces.
    pub fn derive(psk: &[u8; 32], a: (Mac, &[u8; 32]), b: (Mac, &[u8; 32])) -> Self {
        let (low, high) = (a.0.min(b.0), a.0.max(b.0));
        let (first, second) = (a.1.min(b.1), a.1.max(b.1));
        let mut out = [0u8; 60];
        for (i, block) in out.chunks_exact_mut(20).enumerate() {
            block.copy_from_slice(&hmac_sha1(
                psk,
                &[
                    b"Pairwise key expansion\0",
                    &low,
                    &high,
                    first,
                    second,
                    &[i as u8],
                ],
            ));
        }
        let part = |at: usize| core::array::from_fn(|i| out[at + i]);
        Keys {
            kck: part(0),
            kek: part(16),
            tk: part(32),
        }
    }
}

const WRAP_CHECK: [u8; 8] = [0xA6; 8];

/// AES key wrap, RFC 3394. `data` must be a multiple of eight bytes.
pub fn wrap(kek: &[u8; 16], data: &[u8]) -> Vec<u8> {
    let cipher = Aes128::new(kek.into());
    let mut check = WRAP_CHECK;
    let mut blocks: Vec<[u8; 8]> = data.as_chunks().0.to_vec();
    let n = blocks.len();
    for round in 0..6 {
        for (i, block) in blocks.iter_mut().enumerate() {
            let mut b = GenericArray::default();
            b[..8].copy_from_slice(&check);
            b[8..].copy_from_slice(block);
            cipher.encrypt_block(&mut b);
            let counter = (n * round + i + 1) as u64;
            for (j, c) in counter.to_be_bytes().iter().enumerate() {
                check[j] = b[j] ^ c;
            }
            block.copy_from_slice(&b[8..]);
        }
    }
    [&check[..], &blocks.concat()].concat()
}

/// Undo [`wrap`]. `None` if the data was not wrapped with this key.
pub fn unwrap(kek: &[u8; 16], data: &[u8]) -> Option<Vec<u8>> {
    let (blocks, rest) = data.as_chunks::<8>();
    if blocks.len() < 2 || !rest.is_empty() {
        return None;
    }
    let cipher = Aes128::new(kek.into());
    let mut check = blocks[0];
    let mut blocks = blocks[1..].to_vec();
    let n = blocks.len();
    for round in (0..6).rev() {
        for (i, block) in blocks.iter_mut().enumerate().rev() {
            let counter = (n * round + i + 1) as u64;
            let mut b = GenericArray::default();
            for (j, c) in counter.to_be_bytes().iter().enumerate() {
                b[j] = check[j] ^ c;
            }
            b[8..].copy_from_slice(block);
            cipher.decrypt_block(&mut b);
            check.copy_from_slice(&b[..8]);
            block.copy_from_slice(&b[8..]);
        }
    }
    (check == WRAP_CHECK).then(|| blocks.concat())
}

type Cipher = Ccm<Aes128, U8, U13>;

/// Nonce and additional data for a three-address data frame.
fn context(header: &[u8; 24], tid: Option<u8>, pn: u64) -> ([u8; 13], Vec<u8>) {
    let mut nonce = [0; 13];
    nonce[0] = tid.unwrap_or(0);
    nonce[1..7].copy_from_slice(&header[10..16]);
    nonce[7..].copy_from_slice(&pn.to_be_bytes()[2..]);
    let mut aad = header.to_vec();
    // Fields that may change on retransmission are masked out.
    aad[0] &= 0x8F;
    aad[1] = aad[1] & 0xC7 | 0x40;
    aad.drain(2..4); // duration
    aad[20] &= 0x0F; // keep the fragment number, drop the sequence number
    aad[21] = 0;
    if let Some(tid) = tid {
        aad.extend([tid, 0]);
    }
    (nonce, aad)
}

/// Encrypt a frame body: CCMP header, ciphertext and tag.
pub fn seal(tk: &[u8; 16], header: &[u8; 24], pn: u64, key_id: u8, body: &[u8]) -> Vec<u8> {
    let (nonce, aad) = context(header, None, pn);
    let p = pn.to_le_bytes();
    let mut out = Vec::from([p[0], p[1], 0, 0x20 | key_id << 6, p[2], p[3], p[4], p[5]]);
    let payload = Payload {
        msg: body,
        aad: &aad,
    };
    // Fails only for bodies far longer than any 802.11 frame.
    if let Ok(sealed) = Cipher::new(tk.into()).encrypt(&nonce.into(), payload) {
        out.extend(sealed);
    }
    out
}

/// Decrypt what [`seal`] produced. Returns the packet number and body.
pub fn open(
    tk: &[u8; 16],
    header: &[u8; 24],
    tid: Option<u8>,
    data: &[u8],
) -> Option<(u64, Vec<u8>)> {
    let h = data.get(..8)?;
    if h[3] & 0x20 == 0 {
        return None;
    }
    let pn = u64::from_le_bytes([h[0], h[1], h[4], h[5], h[6], h[7], 0, 0]);
    let (nonce, aad) = context(header, tid, pn);
    let payload = Payload {
        msg: &data[8..],
        aad: &aad,
    };
    let body = Cipher::new(tk.into())
        .decrypt(&nonce.into(), payload)
        .ok()?;
    Some((pn, body))
}

/// Compare without revealing where the difference is.
pub fn equal(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0, |acc, (x, y)| acc | (x ^ y)) == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(s: &str) -> Vec<u8> {
        let s: Vec<char> = s.chars().filter(|c| !c.is_whitespace()).collect();
        let byte =
            |p: &[char]| u8::from_str_radix(&p.iter().collect::<alloc::string::String>(), 16);
        s.chunks(2).map(|p| byte(p).unwrap()).collect()
    }

    /// IEEE 802.11 annex J.4.
    #[test]
    fn psk_vectors() {
        let want = hex("f42c6fc52df0ebef9ebb4b90b38a5f902e83fe1b135a70e23aed762e9710a12e");
        assert_eq!(psk("password", b"IEEE")[..], want);
        let want = hex("0dc0d6eb90555ed6419756b9a15ec3e3209b63df707dd508d14581f8982721af");
        assert_eq!(psk("ThisIsAPassword", b"ThisIsASSID")[..], want);
    }

    /// RFC 3394 section 4.1.
    #[test]
    fn key_wrap_vector() {
        let kek: [u8; 16] = core::array::from_fn(|i| i as u8);
        let key = hex("00112233445566778899AABBCCDDEEFF");
        let wrapped = hex("1FA68B0A8112B447 AEF34BD8FB5A7B82 9D3E862371D2CFE5");
        assert_eq!(wrap(&kek, &key), wrapped);
        assert_eq!(unwrap(&kek, &wrapped), Some(key));
        let mut bad = wrapped;
        bad[9] ^= 1;
        assert_eq!(unwrap(&kek, &bad), None);
    }

    /// IEEE 802.11 annex J.6.4, CCMP test vector.
    #[test]
    fn ccmp_vector() {
        let tk: [u8; 16] = hex("c97c1f67ce371185514a8a19f2bdd52f").try_into().unwrap();
        let header = hex("0848c32c0fd2e128a57c5030f1844408abaea5b8fcba8033");
        let header: [u8; 24] = header.try_into().unwrap();
        let body = hex("f8ba1a55d02f85ae967bb62fb6cda8eb7e78a050");
        let want =
            hex("0ce70020769703b5 f3d0a2fe9a3dbf2342a643e43246e80c3c04d019 7845ce0b16f97623");
        assert_eq!(seal(&tk, &header, 0xB503_9776_E70C, 0, &body), want);
        assert_eq!(
            open(&tk, &header, None, &want),
            Some((0xB503_9776_E70C, body))
        );
    }
}
