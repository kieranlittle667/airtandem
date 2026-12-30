//! The RTSP connection AirPlay is controlled over, which can switch to HomeKit encryption after
//! pairing, and can answer a password challenge with HTTP digest authentication.

use std::{
    collections::HashMap,
    io::{Read, Write},
    net::{IpAddr, SocketAddr, TcpStream},
    time::Duration,
};

use md5::{Digest as _, Md5};

use crate::pairing::HapCipher;

const TIMEOUT: Duration = Duration::from_secs(10);
const MAX_HEAD: usize = 16 * 1024;
const MAX_BODY: usize = 4 * 1024 * 1024;
const USER_AGENT: &str = concat!("AirTandem/", env!("CARGO_PKG_VERSION"));
/// What to call ourselves to an Apple TV. From tvOS 27, and perhaps before, it refuses everything
/// from a sender that doesn't say it's AirPlay. This is the version pyatv gives.
const AIRPLAY_AGENT: &str = "AirPlay/320.20";

#[derive(Debug)]
pub struct Response {
    pub status: u16,
    pub headers: HashMap<String, String>,
    pub body: Vec<u8>,
}

impl Response {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.get(&name.to_ascii_lowercase()).map(String::as_str)
    }
}

struct Challenge {
    realm: String,
    nonce: String,
    password: String,
}

pub struct Rtsp {
    stream: TcpStream,
    user_agent: &'static str,
    cipher: Option<HapCipher>,
    /// Decrypted bytes received but not yet read.
    received: Vec<u8>,
    cseq: u32,
    pub session_id: u32,
    pub dacp_id: String,
    pub active_remote: u32,
    pub local: IpAddr,
    pub remote: IpAddr,
    challenge: Option<Challenge>,
    /// The `Session` header the receiver gave in its SETUP answer.
    pub session: Option<String>,
}

fn md5_hex(text: &str) -> String {
    Md5::digest(text.as_bytes()).iter().map(|b| format!("{b:02x}")).collect()
}

fn random_u32() -> u32 {
    let mut bytes = [0u8; 4];
    let _ = getrandom::fill(&mut bytes);
    u32::from_le_bytes(bytes)
}

/// Reads `name="value"` from a WWW-Authenticate header.
fn quoted(header: &str, name: &str) -> Option<String> {
    let start = header.find(&format!("{name}=\""))? + name.len() + 2;
    let end = header[start..].find('"')? + start;
    Some(header[start..end].to_owned())
}

impl Rtsp {
    pub fn connect(address: SocketAddr) -> std::io::Result<Self> {
        let stream = TcpStream::connect_timeout(&address, TIMEOUT)?;
        stream.set_read_timeout(Some(TIMEOUT))?;
        stream.set_write_timeout(Some(TIMEOUT))?;
        stream.set_nodelay(true)?;
        let local = stream.local_addr()?.ip();
        Ok(Self {
            stream,
            user_agent: USER_AGENT,
            cipher: None,
            received: Vec::new(),
            cseq: 0,
            session_id: random_u32(),
            dacp_id: crate::remote::dacp_id().to_owned(),
            active_remote: random_u32(),
            local,
            remote: address.ip(),
            challenge: None,
            session: None,
        })
    }

    /// From now on, requests say they come from AirPlay rather than AirTandem.
    pub fn call_itself_airplay(&mut self) {
        self.user_agent = AIRPLAY_AGENT;
    }

    /// From now on, everything sent and received is encrypted.
    pub fn encrypt(&mut self, cipher: HapCipher) {
        self.cipher = Some(cipher);
    }

    /// The address RTSP requests are made for.
    pub fn uri(&self) -> String {
        format!("rtsp://{}/{}", self.local, self.session_id)
    }

    /// Remembers a password, for a receiver that asked for one.
    fn answer_challenge(&mut self, response: &Response, password: &str) -> bool {
        let Some(header) = response.header("www-authenticate") else { return false };
        match (quoted(header, "realm"), quoted(header, "nonce")) {
            (Some(realm), Some(nonce)) => {
                self.challenge = Some(Challenge { realm, nonce, password: password.to_owned() });
                true
            }
            _ => false,
        }
    }

    /// Sends a request and waits for its answer. A 401 is answered once with `password`, if
    /// there is one.
    pub fn request(
        &mut self,
        method: &str,
        uri: Option<&str>,
        headers: &[(&str, String)],
        body: Option<(&str, &[u8])>,
        password: Option<&str>,
    ) -> Result<Response, String> {
        let response = self.send_once(method, uri, headers, body)?;
        if response.status == 401
            && let Some(password) = password
            && self.challenge.is_none()
            && self.answer_challenge(&response, password)
        {
            return self.send_once(method, uri, headers, body);
        }
        Ok(response)
    }

    fn send_once(
        &mut self,
        method: &str,
        uri: Option<&str>,
        headers: &[(&str, String)],
        body: Option<(&str, &[u8])>,
    ) -> Result<Response, String> {
        self.cseq += 1;
        let uri = uri.map_or_else(|| self.uri(), str::to_owned);
        // Pairing goes over HTTP on the same connection; everything else, /feedback included, is RTSP.
        let protocol = if uri.starts_with("/pair") { "HTTP/1.1" } else { "RTSP/1.0" };
        let mut text =
            format!("{method} {uri} {protocol}\r\nCSeq: {}\r\nUser-Agent: {}\r\n", self.cseq, self.user_agent);
        text += &format!(
            "DACP-ID: {}\r\nActive-Remote: {}\r\nClient-Instance: {}\r\n",
            self.dacp_id, self.active_remote, self.dacp_id
        );
        if let Some(challenge) = &self.challenge {
            let ha1 = md5_hex(&format!("AirTandem:{}:{}", challenge.realm, challenge.password));
            let ha2 = md5_hex(&format!("{method}:{uri}"));
            let reply = md5_hex(&format!("{ha1}:{}:{ha2}", challenge.nonce));
            text += &format!(
                "Authorization: Digest username=\"AirTandem\", realm=\"{}\", nonce=\"{}\", uri=\"{uri}\", response=\"{reply}\"\r\n",
                challenge.realm, challenge.nonce
            );
        }
        for (name, value) in headers {
            text += &format!("{name}: {value}\r\n");
        }
        let mut data = text.into_bytes();
        match body {
            Some((content_type, body)) => {
                data.extend_from_slice(
                    format!("Content-Type: {content_type}\r\nContent-Length: {}\r\n\r\n", body.len()).as_bytes(),
                );
                data.extend_from_slice(body);
            }
            None => data.extend_from_slice(b"Content-Length: 0\r\n\r\n"),
        }
        let data = match &mut self.cipher {
            Some(cipher) => cipher.encrypt(&data),
            None => data,
        };
        self.stream.write_all(&data).map_err(|e| format!("couldn't send to the receiver: {e}"))?;
        let response = self.read_response();
        // What's in them is left out, as it can hold keys.
        match &response {
            Ok(response) => tracing::debug!("{method} {uri} was answered with {}", response.status),
            Err(error) => tracing::debug!("{method} {uri} failed: {error}"),
        }
        response
    }

    /// Reads more from the connection into `received`.
    fn fill(&mut self) -> Result<(), String> {
        let mut chunk = [0u8; 8192];
        let count = self.stream.read(&mut chunk).map_err(|e| format!("the receiver didn't answer: {e}"))?;
        if count == 0 {
            return Err("the receiver closed the connection".into());
        }
        match &mut self.cipher {
            Some(cipher) => {
                let opened = cipher.decrypt(&chunk[..count])?;
                self.received.extend(opened);
            }
            None => self.received.extend_from_slice(&chunk[..count]),
        }
        Ok(())
    }

    fn read_response(&mut self) -> Result<Response, String> {
        let head_end = loop {
            if let Some(at) = self.received.windows(4).position(|w| w == b"\r\n\r\n") {
                break at;
            }
            if self.received.len() > MAX_HEAD {
                return Err("the receiver's answer was too long".into());
            }
            self.fill()?;
        };
        let head = String::from_utf8_lossy(&self.received[..head_end]).into_owned();
        let mut lines = head.lines();
        let status = lines
            .next()
            .and_then(|l| l.split_whitespace().nth(1))
            .and_then(|s| s.parse().ok())
            .ok_or("the receiver's answer made no sense")?;
        let headers: HashMap<String, String> = lines
            .filter_map(|l| l.split_once(':'))
            .map(|(name, value)| (name.trim().to_ascii_lowercase(), value.trim().to_owned()))
            .collect();
        let length: usize = headers.get("content-length").and_then(|l| l.parse().ok()).unwrap_or(0);
        if length > MAX_BODY {
            return Err("the receiver's answer was too large".into());
        }
        while self.received.len() < head_end + 4 + length {
            self.fill()?;
        }
        let body = self.received[head_end + 4..head_end + 4 + length].to_vec();
        self.received.drain(..head_end + 4 + length);
        Ok(Response { status, headers, body })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn challenges_are_read() {
        let header = r#"Digest realm="raop", nonce="abc123""#;
        assert_eq!(quoted(header, "realm").as_deref(), Some("raop"));
        assert_eq!(quoted(header, "nonce").as_deref(), Some("abc123"));
        assert_eq!(quoted(header, "opaque"), None);
    }

    #[test]
    fn digests_match_the_known_answer() {
        // MD5 of the empty string.
        assert_eq!(md5_hex(""), "d41d8cd98f00b204e9800998ecf8427e");
    }
}
