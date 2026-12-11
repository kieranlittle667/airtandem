//! Starts the remote control server, checks it's announced, and sends it one request. Nothing is
//! played or paused: the commands are only printed.

use std::{
    io::{Read, Write},
    net::TcpStream,
    sync::Arc,
    time::Duration,
};

use airtandem_airplay::remote::{Remote, dacp_id};

fn main() {
    let _remote = Remote::start(Arc::new(|command, remote| {
        println!("got {command:?} for session {remote}");
        remote == 42
    }))
    .expect("couldn't start");
    let found = airtandem_mdns::browse("_dacp._tcp.local.", Duration::from_secs(3));
    let name = format!("iTunes_Ctrl_{}", dacp_id());
    let ours = found.iter().find(|f| f.instance == name).expect("not announced");
    println!("announced as {} at {}:{}", ours.instance, ours.address, ours.port);
    for (remote, path) in [(42, "nextitem"), (7, "playpause"), (42, "shuffle_songs")] {
        let mut stream = TcpStream::connect((ours.address, ours.port)).expect("couldn't connect");
        write!(stream, "GET /ctrl-int/1/{path} HTTP/1.1\r\nActive-Remote: {remote}\r\n\r\n").unwrap();
        let mut reply = String::new();
        let _ = stream.read_to_string(&mut reply);
        println!("{path} for {remote}: {}", reply.lines().next().unwrap_or_default());
    }
}
