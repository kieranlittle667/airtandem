//! Telling a HomePod what's playing the way Apple's own senders do: MediaRemote messages, posted
//! to `/command` as property lists. The track details other speakers take aren't enough for it.
//! Without these it thinks nothing is playing, so Siri says so, and it doesn't offer next and
//! previous on its touch surface.

use std::time::SystemTime;

use plist::{Dictionary, Value};

use crate::Metadata;

/// MediaRemote's numbers for the commands [`crate::remote`] understands: play, pause, play or
/// pause, stop, next and previous.
const COMMANDS: [u64; 6] = [0, 1, 2, 3, 4, 5];

fn dictionary<const N: usize>(entries: [(&str, Value); N]) -> Value {
    Value::Dictionary(entries.into_iter().map(|(key, value)| (key.to_owned(), value)).collect::<Dictionary>())
}

fn message(kind: &str, params: Value) -> Value {
    dictionary([("type", kind.into()), ("params", params)])
}

fn rate(playing: bool) -> Value {
    Value::Real(if playing { 1.0 } else { 0.0 })
}

/// What to send when a session starts, in order. `session` is its UUID and `sender` the DACP id.
pub fn introduction(session: &str, sender: &str, message_id: &str) -> Vec<Value> {
    let device = dictionary([("data", Value::Data(device_info(session, sender, message_id)))]);
    let commands = COMMANDS.into_iter().filter_map(|command| {
        let info =
            dictionary([("kCommandInfoCommandKey", command.into()), ("kCommandInfoEnabledKey", Value::Boolean(true))]);
        // Each one is a property list of its own inside the message.
        let mut data = Vec::new();
        info.to_writer_binary(&mut data).ok()?;
        Some(Value::Data(data))
    });
    let commands = dictionary([("mrSupportedCommandsFromSender", Value::Array(commands.collect()))]);
    vec![dictionary([("params", device)]), message("updateMRSupportedCommands", commands)]
}

/// What to send when the track changes.
pub fn track(metadata: &Metadata) -> Vec<Value> {
    let playing = metadata.playing.unwrap_or(true);
    let info = dictionary([
        ("kMRMediaRemoteNowPlayingInfoTitle", metadata.title.as_str().into()),
        ("kMRMediaRemoteNowPlayingInfoArtist", metadata.artist.as_str().into()),
        ("kMRMediaRemoteNowPlayingInfoAlbum", metadata.album.as_str().into()),
        ("kMRMediaRemoteNowPlayingInfoMediaType", "MRMediaRemoteMediaTypeMusic".into()),
        ("kMRMediaRemoteNowPlayingInfoElapsedTime", Value::Real(0.0)),
        ("kMRMediaRemoteNowPlayingInfoTimestamp", Value::Date(SystemTime::now().into())),
        ("kMRMediaRemoteNowPlayingInfoDefaultPlaybackRate", Value::Real(1.0)),
        ("kMRMediaRemoteNowPlayingInfoPlaybackRate", rate(playing)),
    ]);
    vec![now_playing("replace", info), state(playing)]
}

/// What to send when the same track is paused or resumed.
pub fn playing(playing: bool) -> Vec<Value> {
    let info = dictionary([("kMRMediaRemoteNowPlayingInfoPlaybackRate", rate(playing))]);
    vec![now_playing("update", info), state(playing)]
}

fn now_playing(policy: &str, info: Value) -> Value {
    let params = dictionary([("type", "npi-text".into()), ("mergePolicy", policy.into()), ("params", info)]);
    message("updateMRNowPlayingInfo", params)
}

fn state(playing: bool) -> Value {
    message("updateMRPlaybackState", dictionary([("mrPlaybackState", (if playing { 1u64 } else { 2 }).into())]))
}

/// A protocol buffer, written field by field.
#[derive(Default)]
struct Fields(Vec<u8>);

impl Fields {
    fn varint(&mut self, mut value: u64) {
        while value > 0x7f {
            self.0.push((value & 0x7f) as u8 | 0x80);
            value >>= 7;
        }
        self.0.push(value as u8);
    }

    fn number(mut self, field: u64, value: u64) -> Self {
        self.varint(field << 3);
        self.varint(value);
        self
    }

    fn bytes(mut self, field: u64, value: &[u8]) -> Self {
        self.varint(field << 3 | 2);
        self.varint(value.len() as u64);
        self.0.extend_from_slice(value);
        self
    }
}

/// The MediaRemote message that introduces the sender, with its length in front. The field numbers
/// are those in pyatv's protocol definitions.
fn device_info(session: &str, sender: &str, message_id: &str) -> Vec<u8> {
    let info = Fields::default()
        .bytes(1, session.as_bytes()) // unique identifier
        .bytes(2, b"AirTandem") // name
        .bytes(3, b"AirTandem") // model
        .bytes(4, env!("CARGO_PKG_VERSION").as_bytes()) // build
        .bytes(5, b"com.apple.mediaremoted") // application, as an iPhone names it
        .number(7, 1) // protocol version
        .number(8, 139) // last message type known
        .number(9, 1) // supports system pairing
        .number(10, 1) // allows pairing
        .bytes(12, b"com.apple.Music") // media application, as an iPhone names it
        .number(13, 1) // supports access control
        .number(14, 1) // supports a shared queue
        .number(17, 2) // shared queue version
        .bytes(19, sender.as_bytes()) // device
        .number(22, 1) // number of devices
        .bytes(41, session.as_bytes()); // routing context
    let message = Fields::default()
        .number(1, 15) // device info
        .bytes(20, &info.0)
        .bytes(85, message_id.as_bytes());
    let mut out = Fields::default();
    out.varint(message.0.len() as u64);
    out.0.extend(message.0);
    out.0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn inside<'a>(value: &'a Value, path: &[&str]) -> &'a Value {
        path.iter().fold(value, |value, key| value.as_dictionary().and_then(|d| d.get(key)).expect("missing"))
    }

    #[test]
    fn fields_are_written_as_protocol_buffers() {
        // The examples from the format's own documentation.
        assert_eq!(Fields::default().number(1, 150).0, [0x08, 0x96, 0x01]);
        assert_eq!(Fields::default().bytes(2, b"testing").0, b"\x12\x07testing");
        // Fields from 16 up need a second byte.
        assert_eq!(Fields::default().number(16, 1).0, [0x80, 0x01, 0x01]);
    }

    #[test]
    fn the_introduction_offers_every_command() {
        let id = crate::uuid();
        let messages = introduction(&id, "0123456789ABCDEF", &id);
        let device = inside(&messages[0], &["params", "data"]).as_data().unwrap();
        // The length covers the rest, and takes two bytes at this size.
        assert_eq!(usize::from(device[0] & 0x7f) + usize::from(device[1]) * 128, device.len() - 2);
        let commands = inside(&messages[1], &["params", "mrSupportedCommandsFromSender"]).as_array().unwrap();
        let numbers: Vec<u64> = commands
            .iter()
            .map(|c| {
                let info: Dictionary = plist::from_bytes(c.as_data().unwrap()).unwrap();
                assert_eq!(info["kCommandInfoEnabledKey"].as_boolean(), Some(true));
                info["kCommandInfoCommandKey"].as_unsigned_integer().unwrap()
            })
            .collect();
        assert_eq!(numbers, COMMANDS);
    }

    #[test]
    fn the_speaker_hears_whether_its_paused() {
        let rate = ["params", "params", "kMRMediaRemoteNowPlayingInfoPlaybackRate"];
        let state = ["params", "mrPlaybackState"];
        let paused = Metadata { title: "Song".into(), playing: Some(false), ..Metadata::default() };
        for (messages, speed, number) in [
            (track(&paused), 0.0, 2),
            // An app that doesn't say is taken to be playing.
            (track(&Metadata::default()), 1.0, 1),
            (playing(false), 0.0, 2),
            (playing(true), 1.0, 1),
        ] {
            assert_eq!(inside(&messages[0], &rate).as_real(), Some(speed));
            assert_eq!(inside(&messages[1], &state).as_unsigned_integer(), Some(number));
        }
        assert_eq!(
            inside(&track(&paused)[0], &["params", "params", "kMRMediaRemoteNowPlayingInfoTitle"]).as_string(),
            Some("Song")
        );
    }
}
