//! Pairing with a code shown on the receiver's screen, as an Apple TV may insist on. This is all of
//! HomeKit's pairing: the code is used once to swap long-term keys, and from then on each
//! connection proves it holds them. The details follow pyatv.

use std::{fmt, str::FromStr};

use chacha20poly1305::{ChaCha20Poly1305, KeyInit, aead::Aead};
use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};
use x25519_dalek::{PublicKey, StaticSecret};

use crate::{
    AirPlayDevice, Error, Result,
    pairing::{PAIR_USER, SrpClient, derive_key, tlv},
    reach,
    rtsp::Rtsp,
    uuid,
};

/// The error a receiver gives for a wrong code.
const WRONG_CODE: u8 = 2;
/// The errors for too many wrong codes: wait a while, or no more at all.
const TOO_MANY: [u8; 2] = [3, 5];
/// The name the receiver lists AirTandem under: a dictionary holding `name`, in Apple's OPACK format.
const NAME: &[u8] = b"\xe1\x44name\x49AirTandem";

/// What's in a pairing message: each value and its type.
type Items = Vec<(u8, Vec<u8>)>;

/// What's kept from pairing with a receiver. It lets anyone who has it play to the receiver, so
/// it's as private as a password. Written as text to save it.
#[derive(Clone, PartialEq, Eq)]
pub struct Credentials {
    our_key: [u8; 32],
    our_id: Vec<u8>,
    their_key: [u8; 32],
    their_id: Vec<u8>,
}

impl fmt::Debug for Credentials {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Credentials").finish_non_exhaustive()
    }
}

impl fmt::Display for Credentials {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let parts: [&[u8]; 4] = [&self.our_key, &self.our_id, &self.their_key, &self.their_id];
        for (at, part) in parts.into_iter().enumerate() {
            if at > 0 {
                f.write_str(":")?;
            }
            for byte in part {
                write!(f, "{byte:02x}")?;
            }
        }
        Ok(())
    }
}

impl FromStr for Credentials {
    type Err = ();

    fn from_str(text: &str) -> std::result::Result<Self, ()> {
        let bytes = |hex: &str| -> Option<Vec<u8>> {
            if !hex.len().is_multiple_of(2) {
                return None;
            }
            (0..hex.len()).step_by(2).map(|at| u8::from_str_radix(hex.get(at..at + 2)?, 16).ok()).collect()
        };
        let parts: Vec<Vec<u8>> = text.split(':').map(bytes).collect::<Option<_>>().ok_or(())?;
        let [our_key, our_id, their_key, their_id] = <[Vec<u8>; 4]>::try_from(parts).map_err(|_| ())?;
        Ok(Self {
            our_key: our_key.try_into().map_err(|_| ())?,
            our_id,
            their_key: their_key.try_into().map_err(|_| ())?,
            their_id,
        })
    }
}

fn random() -> Result<[u8; 32]> {
    let mut bytes = [0; 32];
    getrandom::fill(&mut bytes).map_err(|_| "no randomness was available")?;
    Ok(bytes)
}

/// A message's nonce is its name, such as `PS-Msg05`.
fn nonce(name: [u8; 8]) -> [u8; 12] {
    let mut nonce = [0; 12];
    nonce[4..].copy_from_slice(&name);
    nonce
}

fn seal(key: &[u8; 32], name: [u8; 8], items: &[(u8, &[u8])]) -> Result<Vec<u8>> {
    ChaCha20Poly1305::new(key.into())
        .encrypt(&nonce(name).into(), tlv::write(items).as_slice())
        .map_err(|_| "a pairing message couldn't be encrypted".into())
}

fn open(key: &[u8; 32], name: [u8; 8], sealed: &[u8]) -> Option<Items> {
    ChaCha20Poly1305::new(key.into()).decrypt(&nonce(name).into(), sealed).ok().map(|data| tlv::read(&data))
}

fn find(items: &[(u8, Vec<u8>)], kind: u8) -> Result<&[u8]> {
    tlv::find(items, kind).ok_or_else(|| "the receiver left something out while pairing".into())
}

/// Sends a pairing message and reads the answer: its status, any error, and what's in it.
fn send(rtsp: &mut Rtsp, address: &str, items: &[(u8, &[u8])]) -> Result<(u16, Option<u8>, Items)> {
    let headers = [("X-Apple-HKP", "3".to_owned()), ("Connection", "keep-alive".to_owned())];
    let body = tlv::write(items);
    let response = rtsp.request("POST", Some(address), &headers, Some(("application/octet-stream", &body)), None)?;
    let items = tlv::read(&response.body);
    let error = tlv::find(&items, tlv::ERROR).map(|error| error.first().copied().unwrap_or(0));
    Ok((response.status, error, items))
}

/// Takes the next step of pairing with a code.
fn set_up(rtsp: &mut Rtsp, items: &[(u8, &[u8])]) -> Result<Items> {
    let (status, error, items) = send(rtsp, "/pair-setup", items)?;
    match (status, error) {
        (_, Some(WRONG_CODE)) => Err(Error::WrongCode),
        (_, Some(error)) if TOO_MANY.contains(&error) => {
            Err("it's had too many wrong codes. Wait a few minutes, or restart it, then try again".into())
        }
        (_, Some(error)) => Err(Error::Failed(format!("it refused to pair (error {error})"))),
        (200..=299, None) => Ok(items),
        (401 | 403 | 470, None) => Err(Error::PairingNeeded),
        (status, None) => Err(Error::Failed(format!("it refused to pair ({status})"))),
    }
}

/// Takes the next step of showing a receiver that it knows us. However it refuses, pairing again is
/// what helps.
fn recognise(rtsp: &mut Rtsp, items: &[(u8, &[u8])]) -> Result<Items> {
    match send(rtsp, "/pair-verify", items)? {
        (200..=299, None, items) => Ok(items),
        (500.., None, _) => Err("the receiver couldn't check its pairing".into()),
        _ => Err(Error::PairingNeeded),
    }
}

/// A receiver that's showing its code and waiting for it.
pub struct Pairing {
    rtsp: Rtsp,
    salt: Vec<u8>,
    public: Vec<u8>,
}

impl Pairing {
    /// Has the receiver show a code.
    pub fn start(device: &AirPlayDevice) -> Result<Self> {
        let mut rtsp = reach(device).map_err(|e| Error::Failed(format!("it couldn't be reached: {e}")))?;
        let headers = [("X-Apple-HKP", "3".to_owned()), ("Connection", "keep-alive".to_owned())];
        let response = rtsp.request("POST", Some("/pair-pin-start"), &headers, None, None)?;
        if !(200..300).contains(&response.status) {
            return Err(Error::Failed(format!("it wouldn't show a code ({})", response.status)));
        }
        let items = set_up(&mut rtsp, &[(tlv::METHOD, &[0]), (tlv::SEQUENCE, &[1])])?;
        let (salt, public) = (find(&items, tlv::SALT)?.to_vec(), find(&items, tlv::PUBLIC_KEY)?.to_vec());
        Ok(Self { rtsp, salt, public })
    }

    /// Pairs using the code on the screen. Another try after [`Error::WrongCode`] needs a new code.
    pub fn finish(mut self, code: &str) -> Result<Credentials> {
        let srp = SrpClient::new(random()?)
            .respond(PAIR_USER, code, &self.salt, &self.public)
            .ok_or("the receiver sent an unusable key")?;
        let proof = [(tlv::SEQUENCE, &[3][..]), (tlv::PUBLIC_KEY, &srp.public), (tlv::PROOF, &srp.proof)];
        set_up(&mut self.rtsp, &proof)?;

        let signing = SigningKey::from_bytes(&random()?);
        let our_id = uuid().into_bytes();
        let public = signing.verifying_key().to_bytes();
        let signed = derive_key(&srp.key, "Pair-Setup-Controller-Sign-Salt", "Pair-Setup-Controller-Sign-Info");
        let signature = signing.sign(&[&signed[..], &our_id, &public].concat()).to_bytes();
        let key = derive_key(&srp.key, "Pair-Setup-Encrypt-Salt", "Pair-Setup-Encrypt-Info");
        let ours = [
            (tlv::IDENTIFIER, our_id.as_slice()),
            (tlv::PUBLIC_KEY, &public),
            (tlv::SIGNATURE, &signature),
            (tlv::NAME, NAME),
        ];
        let sealed = seal(&key, *b"PS-Msg05", &ours)?;
        let reply = set_up(&mut self.rtsp, &[(tlv::SEQUENCE, &[5]), (tlv::ENCRYPTED, &sealed)])?;
        // Only a receiver that knows the code has this key, so what it sends can be trusted.
        let theirs = open(&key, *b"PS-Msg06", find(&reply, tlv::ENCRYPTED)?)
            .ok_or("the receiver's pairing answer couldn't be decrypted")?;
        let their_key = find(&theirs, tlv::PUBLIC_KEY)?.try_into().map_err(|_| "the receiver sent an unusable key")?;
        let their_id = find(&theirs, tlv::IDENTIFIER)?.to_vec();
        Ok(Credentials { our_key: signing.to_bytes(), our_id, their_key, their_id })
    }
}

/// Shows a receiver that it has been paired with, and checks it's the same one. Returns the shared
/// secret that keys the connection. [`Error::PairingNeeded`] means it has to be paired with again.
pub(crate) fn verify(rtsp: &mut Rtsp, credentials: &Credentials) -> Result<Vec<u8>> {
    let secret = StaticSecret::from(random()?);
    let public = PublicKey::from(&secret).to_bytes();
    let reply = recognise(rtsp, &[(tlv::SEQUENCE, &[1]), (tlv::PUBLIC_KEY, &public)])?;
    let session: [u8; 32] =
        find(&reply, tlv::PUBLIC_KEY)?.try_into().map_err(|_| "the receiver sent an unusable key")?;
    let shared = secret.diffie_hellman(&PublicKey::from(session));
    let key = derive_key(shared.as_bytes(), "Pair-Verify-Encrypt-Salt", "Pair-Verify-Encrypt-Info");
    let known = open(&key, *b"PV-Msg02", find(&reply, tlv::ENCRYPTED)?).is_some_and(|theirs| {
        let (Ok(id), Ok(signature)) = (find(&theirs, tlv::IDENTIFIER), find(&theirs, tlv::SIGNATURE)) else {
            return false;
        };
        let (Ok(their_key), Ok(signature)) =
            (VerifyingKey::from_bytes(&credentials.their_key), Signature::from_slice(signature))
        else {
            return false;
        };
        id == credentials.their_id && their_key.verify_strict(&[&session[..], id, &public].concat(), &signature).is_ok()
    });
    if !known {
        return Err(Error::PairingNeeded);
    }
    let signing = SigningKey::from_bytes(&credentials.our_key);
    let signature = signing.sign(&[&public[..], &credentials.our_id, &session].concat()).to_bytes();
    let ours = [(tlv::IDENTIFIER, credentials.our_id.as_slice()), (tlv::SIGNATURE, &signature)];
    let sealed = seal(&key, *b"PV-Msg03", &ours)?;
    recognise(rtsp, &[(tlv::SEQUENCE, &[3]), (tlv::ENCRYPTED, &sealed)])?;
    Ok(shared.as_bytes().to_vec())
}

#[cfg(test)]
mod tests {
    use std::{
        io::{BufRead, BufReader, Read, Write},
        net::{Ipv4Addr, TcpListener},
        thread,
    };

    use num_bigint::BigUint;

    use super::*;
    use crate::pairing::tests::server;

    const CODE: &str = "4821";

    /// The receiver's half of pairing, written from the HomeKit specification rather than from the
    /// code above.
    struct Receiver {
        signing: SigningKey,
        /// The id and key of whoever has paired.
        paired: Option<(Vec<u8>, VerifyingKey)>,
        setup_key: Vec<u8>,
        /// Both halves of the exchange, and its key.
        exchange: Option<([u8; 32], [u8; 32], [u8; 32])>,
    }

    impl Receiver {
        const ID: &'static [u8] = b"AA:BB:CC:DD:EE:FF";
        const SALT: [u8; 16] = [7; 16];

        fn answer(&mut self, address: &str, body: &[u8]) -> Vec<u8> {
            let items = tlv::read(body);
            let get = |kind| tlv::find(&items, kind).unwrap_or_default();
            let error = |state: u8| tlv::write(&[(tlv::SEQUENCE, &[state]), (tlv::ERROR, &[WRONG_CODE])]);
            let secret = BigUint::from_bytes_be(&[0x42; 32]);
            match (address, get(tlv::SEQUENCE)) {
                ("/pair-setup", [1]) => {
                    let (public, _) = server(CODE, &Self::SALT, &secret, &[1]);
                    tlv::write(&[(tlv::SEQUENCE, &[2]), (tlv::SALT, &Self::SALT), (tlv::PUBLIC_KEY, &public)])
                }
                ("/pair-setup", [3]) => {
                    let (public, key) = server(CODE, &Self::SALT, &secret, get(tlv::PUBLIC_KEY));
                    self.setup_key.clone_from(&key);
                    // Whoever doesn't have the same key used another code.
                    let expected = crate::pairing::tests::proof(&Self::SALT, get(tlv::PUBLIC_KEY), &public, &key);
                    if get(tlv::PROOF) == expected { tlv::write(&[(tlv::SEQUENCE, &[4])]) } else { error(4) }
                }
                ("/pair-setup", [5]) => {
                    let key = derive_key(&self.setup_key, "Pair-Setup-Encrypt-Salt", "Pair-Setup-Encrypt-Info");
                    let theirs = open(&key, *b"PS-Msg05", get(tlv::ENCRYPTED)).expect("not encrypted");
                    let id = tlv::find(&theirs, tlv::IDENTIFIER).unwrap();
                    let public: [u8; 32] = tlv::find(&theirs, tlv::PUBLIC_KEY).unwrap().try_into().unwrap();
                    let signed = derive_key(
                        &self.setup_key,
                        "Pair-Setup-Controller-Sign-Salt",
                        "Pair-Setup-Controller-Sign-Info",
                    );
                    let signature = Signature::from_slice(tlv::find(&theirs, tlv::SIGNATURE).unwrap()).unwrap();
                    let verifying = VerifyingKey::from_bytes(&public).unwrap();
                    verifying.verify_strict(&[&signed[..], id, &public].concat(), &signature).expect("badly signed");
                    self.paired = Some((id.to_vec(), verifying));
                    let ours = self.signing.verifying_key().to_bytes();
                    let sealed =
                        seal(&key, *b"PS-Msg06", &[(tlv::IDENTIFIER, Self::ID), (tlv::PUBLIC_KEY, &ours)]).unwrap();
                    tlv::write(&[(tlv::SEQUENCE, &[6]), (tlv::ENCRYPTED, &sealed)])
                }
                ("/pair-verify", [1]) => {
                    let theirs: [u8; 32] = get(tlv::PUBLIC_KEY).try_into().unwrap();
                    let secret = StaticSecret::from([9; 32]);
                    let ours = PublicKey::from(&secret).to_bytes();
                    let shared = secret.diffie_hellman(&PublicKey::from(theirs));
                    let key = derive_key(shared.as_bytes(), "Pair-Verify-Encrypt-Salt", "Pair-Verify-Encrypt-Info");
                    let signature = self.signing.sign(&[&ours[..], Self::ID, &theirs].concat()).to_bytes();
                    let sealed =
                        seal(&key, *b"PV-Msg02", &[(tlv::IDENTIFIER, Self::ID), (tlv::SIGNATURE, &signature)]).unwrap();
                    self.exchange = Some((theirs, ours, key));
                    tlv::write(&[(tlv::SEQUENCE, &[2]), (tlv::PUBLIC_KEY, &ours), (tlv::ENCRYPTED, &sealed)])
                }
                ("/pair-verify", [3]) => {
                    let (theirs, ours, key) = self.exchange.take().unwrap();
                    let proof = open(&key, *b"PV-Msg03", get(tlv::ENCRYPTED)).expect("not encrypted");
                    let id = tlv::find(&proof, tlv::IDENTIFIER).unwrap();
                    let signature = Signature::from_slice(tlv::find(&proof, tlv::SIGNATURE).unwrap()).unwrap();
                    let known = self.paired.as_ref().is_some_and(|(paired, key)| {
                        paired == id && key.verify_strict(&[&theirs[..], id, &ours].concat(), &signature).is_ok()
                    });
                    if known { tlv::write(&[(tlv::SEQUENCE, &[4])]) } else { error(4) }
                }
                _ => Vec::new(),
            }
        }

        /// Answers connections one after another. `forgets` drops each pairing once it's made.
        fn start(forgets: bool) -> AirPlayDevice {
            let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
            let port = listener.local_addr().unwrap().port();
            thread::spawn(move || {
                let mut receiver = Self {
                    signing: SigningKey::from_bytes(&[5; 32]),
                    paired: None,
                    setup_key: Vec::new(),
                    exchange: None,
                };
                for stream in listener.incoming().map_while(std::result::Result::ok) {
                    let mut reader = BufReader::new(stream);
                    loop {
                        let (mut head, mut line) = (String::new(), String::new());
                        while reader.read_line(&mut line).is_ok_and(|n| n > 2) {
                            head += &std::mem::take(&mut line);
                        }
                        let Some(address) = head.split(' ').nth(1).map(str::to_owned) else { break };
                        let length =
                            crate::header_value(&head, "content-length").and_then(|v| v.parse().ok()).unwrap_or(0);
                        let mut body = vec![0; length];
                        reader.read_exact(&mut body).unwrap();
                        // As tvOS 27 does, it only listens to senders that say they're AirPlay.
                        let agent = crate::header_value(&head, "user-agent").unwrap_or_default();
                        let (status, reply) = if agent.starts_with("AirPlay/") {
                            ("200 OK", receiver.answer(&address, &body))
                        } else {
                            ("403 Forbidden", Vec::new())
                        };
                        let head = format!("HTTP/1.1 {status}\r\nContent-Length: {}\r\n\r\n", reply.len());
                        if reader.get_mut().write_all(&[head.as_bytes(), &reply].concat()).is_err() {
                            break;
                        }
                    }
                    if forgets {
                        receiver.paired = None;
                    }
                }
            });
            AirPlayDevice {
                name: "Living Room".into(),
                id: "AA".into(),
                model: "AppleTV14,1".into(),
                address: Ipv4Addr::LOCALHOST,
                port,
                needs_password: false,
                plain_audio: false,
                airplay2: true,
                owner_only: false,
                partner: None,
                sonos: false,
            }
        }
    }

    fn connect(device: &AirPlayDevice) -> Rtsp {
        reach(device).unwrap()
    }

    #[test]
    fn a_code_pairs_once_and_is_remembered() {
        let device = Receiver::start(false);
        let credentials = Pairing::start(&device).unwrap().finish(CODE).unwrap();
        // As they are after being saved and read back.
        let credentials: Credentials = credentials.to_string().parse().unwrap();
        for _ in 0..2 {
            assert_eq!(verify(&mut connect(&device), &credentials).unwrap().len(), 32);
        }
    }

    #[test]
    fn a_wrong_code_can_be_tried_again() {
        let device = Receiver::start(false);
        assert!(matches!(Pairing::start(&device).unwrap().finish("0000"), Err(Error::WrongCode)));
        assert!(Pairing::start(&device).unwrap().finish(CODE).is_ok());
    }

    #[test]
    fn a_receiver_that_forgot_or_isnt_the_same_needs_pairing_again() {
        let device = Receiver::start(true);
        let credentials = Pairing::start(&device).unwrap().finish(CODE).unwrap();
        assert!(matches!(verify(&mut connect(&device), &credentials), Err(Error::PairingNeeded)));
        let another =
            Credentials { their_key: SigningKey::from_bytes(&[6; 32]).verifying_key().to_bytes(), ..credentials };
        assert!(matches!(verify(&mut connect(&device), &another), Err(Error::PairingNeeded)));
    }

    #[test]
    fn credentials_are_read_back_and_never_printed_by_accident() {
        let credentials =
            Credentials { our_key: [0xab; 32], our_id: b"us".to_vec(), their_key: [2; 32], their_id: b"tv".to_vec() };
        assert_eq!(credentials.to_string().parse(), Ok(credentials.clone()));
        assert!(!format!("{credentials:?}").contains("ab"));
        for bad in ["", "00", "zz:00:00:00", "00:00:00:00", "é:00:00:00"] {
            assert!(bad.parse::<Credentials>().is_err(), "{bad}");
        }
    }
}
