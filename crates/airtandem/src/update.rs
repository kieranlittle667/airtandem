//! Updates, through `ship-shape`: it reads the releases of one public GitHub repository, and
//! installs nothing whose minisign signature doesn't match the key built in here.

use std::{rc::Rc, sync::Arc};

use ship_shape::{
    InstallKind, UpdateChannel, UpdaterConfig,
    ui::{self, CheckTrigger},
};

use crate::app::App;

/// From `update/repository` and `update/minisign.pub`, by way of the build script.
const REPOSITORY: &str = env!("AIRTANDEM_UPDATE_REPOSITORY");
const PUBLIC_KEY: &str = env!("AIRTANDEM_UPDATE_KEY");

/// A release's download is `AirTandem-windows-x64.zip`, with `AirTandem-windows-x64.zip.minisig`
/// beside it.
const ASSET_SUFFIX: &str = "-windows-x64";

fn config_for(repository: &str, public_key: &str) -> UpdaterConfig {
    // AirTandem is only published as a zip, so every copy updates by unpacking the new one over
    // its own folder, where the settings are left alone.
    UpdaterConfig::new(repository, "AirTandem", "AirTandem", public_key, env!("CARGO_PKG_VERSION"))
        .with_asset_suffix(ASSET_SUFFIX)
        .with_install_kind(InstallKind::Portable)
}

/// `None` when the build wasn't given somewhere to look and a key to check against.
fn config() -> Option<Arc<UpdaterConfig>> {
    available().then(|| Arc::new(config_for(REPOSITORY, PUBLIC_KEY)))
}

pub fn available() -> bool {
    !REPOSITORY.is_empty() && !PUBLIC_KEY.is_empty()
}

/// The check from the Help menu, which always says what it found.
pub fn check_now(app: &Rc<App>) {
    match config() {
        Some(config) => {
            app.say("Checking for updates.");
            ui::run_update_check(config, &app.frame, UpdateChannel::Stable, CheckTrigger::Manual);
        }
        None => app.alert("This copy of AirTandem was built without updates, so it can't check for them."),
    }
}

/// Run once the window is up. Only an update worth offering says anything.
pub fn at_startup(app: &Rc<App>) {
    ui::bring_to_front_after_update(&app.frame);
    if app.state.borrow().settings.updates_off {
        return;
    }
    if let Some(config) = config() {
        ui::run_update_check(config, &app.frame, UpdateChannel::Stable, CheckTrigger::Automatic);
    }
}

#[cfg(test)]
mod tests {
    use std::{
        io::{BufRead, BufReader, Cursor, Write},
        net::TcpListener,
        sync::atomic::AtomicBool,
        thread,
    };

    use ship_shape::{UpdateError, download_update_file};

    use super::*;

    /// Serves `file` at one address and `signature` at any ending in `.minisig`.
    fn serve(file: Vec<u8>, signature: String) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        thread::spawn(move || {
            for stream in listener.incoming() {
                let mut stream = stream.unwrap();
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut request = String::new();
                reader.read_line(&mut request).unwrap();
                let mut line = String::new();
                while reader.read_line(&mut line).unwrap() > 2 {
                    line.clear();
                }
                let body = if request.contains(".minisig") { signature.as_bytes() } else { &file };
                let head = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
                let _ = stream.write_all(head.as_bytes()).and_then(|()| stream.write_all(body));
            }
        });
        address
    }

    /// The promise the updater makes: a file is kept only if our key signed exactly those bytes.
    /// Minisign 2 makes post-quantum keys unless asked for the older kind, so both are checked.
    #[test]
    fn only_a_file_signed_with_our_key_is_accepted() {
        for algorithm in [minisign::KeyAlgorithm::SlhDsa, minisign::KeyAlgorithm::Ed25519] {
            check_signatures(algorithm);
        }
    }

    fn check_signatures(algorithm: minisign::KeyAlgorithm) {
        let ours = minisign::KeyPair::generate_unencrypted_keypair(algorithm).unwrap();
        let theirs = minisign::KeyPair::generate_unencrypted_keypair(algorithm).unwrap();
        let release = b"a new version".to_vec();
        let sign = |key: &minisign::SecretKey| {
            minisign::sign(None, key, Cursor::new(&release), Some("test"), None).unwrap().into_string()
        };
        let fetch = |served: &[u8], signature: String, name: &str| {
            let address = serve(served.to_vec(), signature);
            let config = config_for("owner/name", &ours.pk.to_base64());
            // A portable update downloads beside the program, here the test program.
            let name = format!("airtandem-test-{}-{algorithm:?}-{name}", std::process::id());
            download_update_file(
                &config,
                &format!("{address}/{name}"),
                &format!("{address}/{name}.minisig"),
                &AtomicBool::new(false),
                |_, _| {},
            )
        };

        let accepted = fetch(&release, sign(&ours.sk), "good").unwrap();
        assert_eq!(std::fs::read(&accepted).unwrap(), release);
        std::fs::remove_file(accepted).unwrap();

        let tampered = fetch(b"a bad version", sign(&ours.sk), "tampered");
        assert!(matches!(tampered, Err(UpdateError::Verification(_))), "{tampered:?}");
        let wrong_key = fetch(&release, sign(&theirs.sk), "wrong-key");
        assert!(matches!(wrong_key, Err(UpdateError::Verification(_))), "{wrong_key:?}");
    }
}
