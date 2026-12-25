//! APK Signature Scheme v2 and v3 verification.
//!
//! Reference: <https://source.android.com/docs/security/features/apksigning/v2>

use crate::bytes::{invalid, take_prefixed, u32_at, u64_at, window};
use crate::zip::Zip;
use alloc::vec::Vec;
use p256::ecdsa::signature::hazmat::PrehashVerifier;
use p256::pkcs8::DecodePublicKey;
use rosp_contracts::{Result, RospError};
use rsa::pkcs1v15::Pkcs1v15Sign;
use sha2::{Digest, Sha256, Sha512};

const BLOCK_MAGIC: &[u8; 16] = b"APK Sig Block 42";
const V2_ID: u32 = 0x7109_871a;
const V3_ID: u32 = 0xf053_68c0;
const CHUNK: usize = 1 << 20;

/// Outcome of a successful verification.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Signature {
    /// 2 or 3.
    pub scheme: u8,
    /// SHA-256 of each signer's certificate. This is the app's identity: an
    /// update must carry the same set.
    pub cert_sha256: Vec<[u8; 32]>,
}

#[derive(Clone, Copy)]
enum Algorithm {
    RsaSha256,
    RsaSha512,
    EcdsaSha256,
}

impl Algorithm {
    fn from_id(id: u32) -> Option<Self> {
        match id {
            0x0103 => Some(Self::RsaSha256),
            0x0104 => Some(Self::RsaSha512),
            0x0201 => Some(Self::EcdsaSha256),
            _ => None,
        }
    }

    fn content_digest(self, sections: &[&[u8]]) -> Vec<u8> {
        match self {
            Self::RsaSha512 => chunked::<Sha512>(sections),
            _ => chunked::<Sha256>(sections),
        }
    }

    fn verify(self, spki: &[u8], message: &[u8], sig: &[u8]) -> Result<()> {
        let bad_key = |_| invalid("public_key", "cannot be decoded");
        let bad_sig = invalid("apk_signature", "signature does not verify");
        match self {
            Self::EcdsaSha256 => {
                let key = p256::ecdsa::VerifyingKey::from_public_key_der(spki)
                    .map_err(|_| invalid("public_key", "not a P-256 key"))?;
                let sig = p256::ecdsa::Signature::from_der(sig)
                    .map_err(|_| invalid("apk_signature", "malformed ECDSA signature"))?;
                key.verify_prehash(&Sha256::digest(message), &sig)
                    .map_err(|_| bad_sig)
            }
            Self::RsaSha256 => rsa::RsaPublicKey::from_public_key_der(spki)
                .map_err(bad_key)?
                .verify(Pkcs1v15Sign::new::<Sha256>(), &Sha256::digest(message), sig)
                .map_err(|_| bad_sig),
            Self::RsaSha512 => rsa::RsaPublicKey::from_public_key_der(spki)
                .map_err(bad_key)?
                .verify(Pkcs1v15Sign::new::<Sha512>(), &Sha512::digest(message), sig)
                .map_err(|_| bad_sig),
        }
    }
}

/// Verify the strongest scheme present. Fails if the APK is unsigned, uses only
/// the v1 (JAR) scheme, or was modified after signing.
pub fn verify(apk: &[u8], zip: &Zip) -> Result<Signature> {
    let (block_start, pairs) = signing_block(apk, zip.central_dir)?;
    let (mut v2, mut v3) = (None, None);
    let mut at = 0;
    while at < pairs.len() {
        let len = usize::try_from(u64_at(pairs, at)?)
            .map_err(|_| invalid("signing_block", "pair too long"))?;
        let pair = window(pairs, at + 8, len)?;
        match u32_at(pair, 0)? {
            V2_ID => v2 = Some(&pair[4..]),
            V3_ID => v3 = Some(&pair[4..]),
            _ => {}
        }
        at += 8 + len;
    }
    let (scheme, block) = match (v3, v2) {
        (Some(block), _) => (3, block),
        (None, Some(block)) => (2, block),
        (None, None) => return Err(invalid("apk_signature", "no v2 or v3 signature")),
    };

    // The signature was made before the signing block existed, so the EOCD is
    // hashed with the directory offset it had then.
    let mut eocd = apk[zip.eocd..].to_vec();
    eocd[16..20].copy_from_slice(&(block_start as u32).to_le_bytes());
    let sections = [
        &apk[..block_start],
        &apk[zip.central_dir..zip.eocd],
        &eocd[..],
    ];

    let mut block = block;
    let mut signers = take_prefixed(&mut block)?;
    let mut cert_sha256 = Vec::new();
    while !signers.is_empty() {
        let signer = take_prefixed(&mut signers)?;
        cert_sha256.push(verify_signer(signer, scheme, &sections)?);
    }
    if cert_sha256.is_empty() {
        return Err(invalid("apk_signature", "no signers"));
    }
    Ok(Signature {
        scheme,
        cert_sha256,
    })
}

fn verify_signer(mut signer: &[u8], scheme: u8, sections: &[&[u8]]) -> Result<[u8; 32]> {
    let signed_data = take_prefixed(&mut signer)?;
    if scheme == 3 {
        signer = &signer[window(signer, 0, 8)?.len()..]; // min and max SDK
    }
    let mut signatures = take_prefixed(&mut signer)?;
    let public_key = take_prefixed(&mut signer)?;

    let mut chosen = None;
    while !signatures.is_empty() {
        let item = take_prefixed(&mut signatures)?;
        let id = u32_at(item, 0)?;
        let mut rest = &item[4..];
        let sig = take_prefixed(&mut rest)?;
        if let (None, Some(alg)) = (&chosen, Algorithm::from_id(id)) {
            chosen = Some((id, alg, sig));
        }
    }
    let (id, alg, sig) = chosen.ok_or(RospError::Unsupported {
        subsystem: "apk_signature",
        detail: "signature algorithm",
    })?;
    alg.verify(public_key, signed_data, sig)?;

    // signed_data is authentic from here on.
    let mut signed = signed_data;
    let mut digests = take_prefixed(&mut signed)?;
    let mut certs = take_prefixed(&mut signed)?;
    let mut expected = None;
    while !digests.is_empty() {
        let mut item = take_prefixed(&mut digests)?;
        if u32_at(item, 0)? == id {
            item = &item[4..];
            expected = Some(take_prefixed(&mut item)?);
        }
    }
    let expected = expected.ok_or(invalid("apk_signature", "no digest for the algorithm"))?;
    if alg.content_digest(sections) != expected {
        return Err(invalid("apk_signature", "contents changed after signing"));
    }
    let cert = take_prefixed(&mut certs)?;
    if certificate_key(cert)? != public_key {
        return Err(invalid("certificate", "does not match the signing key"));
    }
    Ok(Sha256::digest(cert).into())
}

/// Locate the APK Signing Block, which ends where the central directory starts.
fn signing_block(apk: &[u8], central_dir: usize) -> Result<(usize, &[u8])> {
    let none = invalid("apk_signature", "no APK signing block");
    let footer = central_dir.checked_sub(24).ok_or(none.clone())?;
    if window(apk, footer + 8, 16)? != BLOCK_MAGIC {
        return Err(none);
    }
    let size = u64_at(apk, footer)?;
    let start = usize::try_from(size)
        .ok()
        .and_then(|s| s.checked_add(8))
        .and_then(|s| central_dir.checked_sub(s))
        .ok_or(invalid("signing_block", "size out of range"))?;
    if size < 24 || u64_at(apk, start)? != size {
        return Err(invalid("signing_block", "sizes disagree"));
    }
    Ok((start, &apk[start + 8..footer]))
}

fn chunked<D: Digest>(sections: &[&[u8]]) -> Vec<u8> {
    let count: usize = sections.iter().map(|s| s.len().div_ceil(CHUNK)).sum();
    let mut top = D::new();
    top.update([0x5a]);
    top.update((count as u32).to_le_bytes());
    for chunk in sections.iter().flat_map(|s| s.chunks(CHUNK)) {
        let mut hash = D::new();
        hash.update([0xa5]);
        hash.update((chunk.len() as u32).to_le_bytes());
        hash.update(chunk);
        top.update(hash.finalize());
    }
    top.finalize().to_vec()
}

struct Der<'a> {
    tag: u8,
    body: &'a [u8],
    whole: &'a [u8],
    rest: &'a [u8],
}

/// Split one DER element off the front of `data`.
fn der(data: &[u8]) -> Result<Der<'_>> {
    let first = window(data, 0, 2)?;
    let (len, head) = if first[1] < 0x80 {
        (first[1] as usize, 2)
    } else {
        let n = (first[1] & 0x7F) as usize;
        if n == 0 || n > 4 {
            return Err(invalid("der", "unsupported length"));
        }
        let len = window(data, 2, n)?
            .iter()
            .fold(0usize, |acc, &b| acc << 8 | b as usize);
        (len, 2 + n)
    };
    let body = window(data, head, len)?;
    let (whole, rest) = data.split_at(head + len);
    Ok(Der {
        tag: first[0],
        body,
        whole,
        rest,
    })
}

/// The SubjectPublicKeyInfo element of an X.509 certificate.
fn certificate_key(cert: &[u8]) -> Result<&[u8]> {
    let mut tbs = der(der(cert)?.body)?.body;
    if der(tbs)?.tag == 0xA0 {
        tbs = der(tbs)?.rest; // explicit version
    }
    // serial, signature algorithm, issuer, validity, subject
    for _ in 0..5 {
        tbs = der(tbs)?.rest;
    }
    Ok(der(tbs)?.whole)
}

/// SHA-256 of a byte string.
pub fn sha256(data: &[u8]) -> [u8; 32] {
    Sha256::digest(data).into()
}
