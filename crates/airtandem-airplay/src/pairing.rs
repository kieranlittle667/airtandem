//! AirPlay 2 transient pairing: the first half of HomeKit's pairing, with the fixed PIN 3939,
//! which receivers such as Apple TVs accept from anyone on the network when they allow everyone
//! to play to them. The SRP secret it produces keys an encrypted control connection.

use chacha20poly1305::{
    ChaCha20Poly1305, KeyInit,
    aead::{Aead, Payload},
};
use hkdf::Hkdf;
use num_bigint::BigUint;
use sha2::{Digest, Sha512};

pub(crate) const PAIR_USER: &str = "Pair-Setup";
const TRANSIENT_PIN: &str = "3939";

pub mod tlv {
    //! TLV8, HomeKit's type-length-value format. Values over 255 bytes are split into runs of
    //! the same type.

    pub const METHOD: u8 = 0x00;
    pub const IDENTIFIER: u8 = 0x01;
    pub const SALT: u8 = 0x02;
    pub const PUBLIC_KEY: u8 = 0x03;
    pub const PROOF: u8 = 0x04;
    pub const ENCRYPTED: u8 = 0x05;
    pub const SEQUENCE: u8 = 0x06;
    pub const ERROR: u8 = 0x07;
    pub const SIGNATURE: u8 = 0x0a;
    pub const NAME: u8 = 0x11;
    pub const FLAGS: u8 = 0x13;
    /// The flag asking for transient pairing.
    pub const TRANSIENT: u8 = 0x10;

    pub fn write(items: &[(u8, &[u8])]) -> Vec<u8> {
        let mut out = Vec::new();
        for (kind, value) in items {
            if value.is_empty() {
                out.extend_from_slice(&[*kind, 0]);
            }
            for chunk in value.chunks(255) {
                out.push(*kind);
                out.push(chunk.len() as u8);
                out.extend_from_slice(chunk);
            }
        }
        out
    }

    /// The value of each type, with split runs joined again.
    pub fn read(data: &[u8]) -> Vec<(u8, Vec<u8>)> {
        let mut items: Vec<(u8, Vec<u8>)> = Vec::new();
        let mut at = 0;
        let mut last: Option<u8> = None;
        while at + 2 <= data.len() {
            let (kind, length) = (data[at], data[at + 1] as usize);
            let Some(value) = data.get(at + 2..at + 2 + length) else { break };
            at += 2 + length;
            match items.last_mut() {
                Some((previous, joined)) if last == Some(kind) && *previous == kind => joined.extend_from_slice(value),
                _ => items.push((kind, value.to_vec())),
            }
            last = Some(kind);
        }
        items
    }

    pub fn find(items: &[(u8, Vec<u8>)], kind: u8) -> Option<&[u8]> {
        items.iter().find(|(k, _)| *k == kind).map(|(_, v)| v.as_slice())
    }
}

fn sha512(parts: &[&[u8]]) -> Vec<u8> {
    let mut hash = Sha512::new();
    for part in parts {
        hash.update(part);
    }
    hash.finalize().to_vec()
}

/// A number as big-endian bytes, left-padded to `length`.
fn padded(number: &BigUint, length: usize) -> Vec<u8> {
    let bytes = number.to_bytes_be();
    let mut out = vec![0u8; length.saturating_sub(bytes.len())];
    out.extend(bytes);
    out
}

/// The client half of SRP-6a with SHA-512 and the 3072-bit group from RFC 5054, as HomeKit uses.
pub struct SrpClient {
    secret: BigUint,
}

/// What the client sends back: its public key and proof, and the shared session key.
pub struct SrpResult {
    pub public: Vec<u8>,
    pub proof: Vec<u8>,
    pub key: Vec<u8>,
}

impl SrpClient {
    pub fn new(secret: [u8; 32]) -> Self {
        Self { secret: BigUint::from_bytes_be(&secret) }
    }

    pub fn respond(&self, user: &str, password: &str, salt: &[u8], server_public: &[u8]) -> Option<SrpResult> {
        let group = &*srp::groups::G_3072;
        let (n, g) = (&group.n, &group.g);
        let length = n.to_bytes_be().len();
        let b = BigUint::from_bytes_be(server_public);
        // A server key that is a multiple of N would make the secret predictable.
        if (&b % n) == BigUint::ZERO {
            return None;
        }
        let a = &self.secret;
        let big_a = g.modpow(a, n);
        let k = BigUint::from_bytes_be(&sha512(&[&n.to_bytes_be(), &padded(g, length)]));
        let u = BigUint::from_bytes_be(&sha512(&[&padded(&big_a, length), &padded(&b, length)]));
        let inner = sha512(&[format!("{user}:{password}").as_bytes()]);
        let x = BigUint::from_bytes_be(&sha512(&[salt, &inner]));
        let v = g.modpow(&x, n);
        let kv = (k * v) % n;
        let base = ((&b + n) - kv) % n;
        let shared = base.modpow(&(a + u * x), n);
        let key = sha512(&[&shared.to_bytes_be()]);
        let hn = sha512(&[&n.to_bytes_be()]);
        let hg = sha512(&[&g.to_bytes_be()]);
        let xor: Vec<u8> = hn.iter().zip(&hg).map(|(p, q)| p ^ q).collect();
        let proof = sha512(&[&xor, &sha512(&[user.as_bytes()]), salt, &big_a.to_bytes_be(), &b.to_bytes_be(), &key]);
        Some(SrpResult { public: big_a.to_bytes_be(), proof, key })
    }
}

/// Answers the receiver's first pairing reply (its salt and public key) with our public key and
/// proof, using the transient PIN. Returns the body to send and the shared key.
pub fn transient_step(reply: &[u8]) -> Result<(Vec<u8>, Vec<u8>), String> {
    let items = tlv::read(reply);
    if let Some(error) = tlv::find(&items, tlv::ERROR) {
        return Err(format!("the receiver refused to pair (error {})", error.first().copied().unwrap_or(0)));
    }
    let salt = tlv::find(&items, tlv::SALT).ok_or("the receiver didn't send a salt")?;
    let public = tlv::find(&items, tlv::PUBLIC_KEY).ok_or("the receiver didn't send its key")?;
    let mut secret = [0u8; 32];
    getrandom::fill(&mut secret).map_err(|_| "no randomness was available")?;
    let result = SrpClient::new(secret)
        .respond(PAIR_USER, TRANSIENT_PIN, salt, public)
        .ok_or("the receiver sent an unusable key")?;
    let body = tlv::write(&[(tlv::SEQUENCE, &[3]), (tlv::PUBLIC_KEY, &result.public), (tlv::PROOF, &result.proof)]);
    Ok((body, result.key))
}

/// The first pairing message, asking for transient pairing.
pub fn transient_start() -> Vec<u8> {
    tlv::write(&[(tlv::METHOD, &[0]), (tlv::SEQUENCE, &[1]), (tlv::FLAGS, &[tlv::TRANSIENT])])
}

/// A 32-byte key derived from the shared secret, as HomeKit does: HKDF with SHA-512.
pub fn derive_key(shared: &[u8], salt: &str, info: &str) -> [u8; 32] {
    let mut key = [0u8; 32];
    // 32 bytes is always a valid length for HKDF-SHA512.
    let _ = Hkdf::<Sha512>::new(Some(salt.as_bytes()), shared).expand(info.as_bytes(), &mut key);
    key
}

/// The 12-byte nonce HomeKit uses: four zero bytes, then a little-endian counter.
pub fn nonce(counter: u64) -> [u8; 12] {
    let mut nonce = [0u8; 12];
    nonce[4..].copy_from_slice(&counter.to_le_bytes());
    nonce
}

/// Encrypts and decrypts a HomeKit connection: frames of up to 1024 bytes, each with its
/// two-byte little-endian length as associated data and a 16-byte tag.
pub struct HapCipher {
    output: ChaCha20Poly1305,
    input: ChaCha20Poly1305,
    out_counter: u64,
    in_counter: u64,
    pending: Vec<u8>,
}

impl HapCipher {
    pub fn new(output_key: &[u8; 32], input_key: &[u8; 32]) -> Self {
        Self {
            output: ChaCha20Poly1305::new(output_key.into()),
            input: ChaCha20Poly1305::new(input_key.into()),
            out_counter: 0,
            in_counter: 0,
            pending: Vec::new(),
        }
    }

    pub fn encrypt(&mut self, mut data: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(data.len() + 64);
        while !data.is_empty() {
            let (frame, rest) = data.split_at(data.len().min(1024));
            data = rest;
            let length = (frame.len() as u16).to_le_bytes();
            let sealed = self
                .output
                .encrypt(&nonce(self.out_counter).into(), Payload { msg: frame, aad: &length })
                .unwrap_or_default();
            self.out_counter += 1;
            out.extend_from_slice(&length);
            out.extend(sealed);
        }
        out
    }

    /// Takes in received bytes and returns whatever whole frames they complete.
    pub fn decrypt(&mut self, data: &[u8]) -> Result<Vec<u8>, String> {
        self.pending.extend_from_slice(data);
        let mut out = Vec::new();
        loop {
            if self.pending.len() < 2 {
                return Ok(out);
            }
            let length = u16::from_le_bytes([self.pending[0], self.pending[1]]) as usize;
            if self.pending.len() < 2 + length + 16 {
                return Ok(out);
            }
            let aad = [self.pending[0], self.pending[1]];
            let opened = self
                .input
                .decrypt(&nonce(self.in_counter).into(), Payload { msg: &self.pending[2..2 + length + 16], aad: &aad })
                .map_err(|_| "a message from the receiver couldn't be decrypted".to_owned())?;
            self.in_counter += 1;
            self.pending.drain(..2 + length + 16);
            out.extend(opened);
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    #[test]
    fn tlv_splits_and_joins_long_values() {
        let long = vec![7u8; 384];
        let data = tlv::write(&[(tlv::SEQUENCE, &[3]), (tlv::PUBLIC_KEY, &long), (tlv::PROOF, &[1, 2])]);
        // 3, then 255 and 129 for the key, then 4.
        assert_eq!(data.len(), 3 + 257 + 131 + 4);
        let items = tlv::read(&data);
        assert_eq!(tlv::find(&items, tlv::PUBLIC_KEY), Some(long.as_slice()));
        assert_eq!(tlv::find(&items, tlv::PROOF), Some(&[1u8, 2][..]));
    }

    /// The server side of SRP, to check the client agrees with it.
    pub fn server(code: &str, salt: &[u8], b_secret: &BigUint, client_public: &[u8]) -> (Vec<u8>, Vec<u8>) {
        let group = &*srp::groups::G_3072;
        let (n, g) = (&group.n, &group.g);
        let length = n.to_bytes_be().len();
        let inner = sha512(&[format!("{PAIR_USER}:{code}").as_bytes()]);
        let x = BigUint::from_bytes_be(&sha512(&[salt, &inner]));
        let v = g.modpow(&x, n);
        let k = BigUint::from_bytes_be(&sha512(&[&n.to_bytes_be(), &padded(g, length)]));
        let big_b = (k * &v + g.modpow(b_secret, n)) % n;
        let a = BigUint::from_bytes_be(client_public);
        let u = BigUint::from_bytes_be(&sha512(&[&padded(&a, length), &padded(&big_b, length)]));
        let shared = (a * v.modpow(&u, n)).modpow(b_secret, n);
        (big_b.to_bytes_be(), sha512(&[&shared.to_bytes_be()]))
    }

    /// The proof the server expects from a client with the same key.
    pub fn proof(salt: &[u8], client_public: &[u8], server_public: &[u8], key: &[u8]) -> Vec<u8> {
        let group = &*srp::groups::G_3072;
        let (hn, hg) = (sha512(&[&group.n.to_bytes_be()]), sha512(&[&group.g.to_bytes_be()]));
        let mixed: Vec<u8> = hn.iter().zip(&hg).map(|(p, q)| p ^ q).collect();
        sha512(&[&mixed, &sha512(&[PAIR_USER.as_bytes()]), salt, client_public, server_public, key])
    }

    #[test]
    fn client_and_server_reach_the_same_key() {
        let salt = [9u8; 16];
        let b_secret = BigUint::from_bytes_be(&[0x42; 32]);
        let client = SrpClient::new([0x24; 32]);
        // The client's public key doesn't depend on B, so work it out first.
        let group = &*srp::groups::G_3072;
        let client_public = group.g.modpow(&BigUint::from_bytes_be(&[0x24; 32]), &group.n).to_bytes_be();
        let (server_public, server_key) = server(TRANSIENT_PIN, &salt, &b_secret, &client_public);
        let result = client.respond(PAIR_USER, TRANSIENT_PIN, &salt, &server_public).unwrap();
        assert_eq!(result.public, client_public);
        assert_eq!(result.key, server_key);
        assert_eq!(result.proof.len(), 64);
    }

    #[test]
    fn hap_frames_round_trip() {
        let (a, b) = ([1u8; 32], [2u8; 32]);
        let mut sender = HapCipher::new(&a, &b);
        let mut receiver = HapCipher::new(&b, &a);
        let message = vec![0x55u8; 2500];
        let sealed = sender.encrypt(&message);
        // Three frames: 1024, 1024 and 452 bytes, each with 2 bytes of length and a 16-byte tag.
        assert_eq!(sealed.len(), 2500 + 3 * 18);
        let (first, second) = sealed.split_at(700);
        let mut opened = receiver.decrypt(first).unwrap();
        opened.extend(receiver.decrypt(second).unwrap());
        assert_eq!(opened, message);
    }

    #[test]
    fn keys_differ_by_purpose() {
        let write = derive_key(b"secret", "Control-Salt", "Control-Write-Encryption-Key");
        let read = derive_key(b"secret", "Control-Salt", "Control-Read-Encryption-Key");
        assert_ne!(write, read);
    }
}
