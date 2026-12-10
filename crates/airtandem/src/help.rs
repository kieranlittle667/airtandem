//! The user guide, the settings folder and the About box.

use std::process::Command;

use wx_utils::AboutBoxBuilder;

use crate::app::App;

/// Built from `docs/guide.md`, so the guide is always the one for this version.
const GUIDE: &str = include_str!(concat!(env!("OUT_DIR"), "/guide.html"));

/// Opens a file or folder of ours with whatever Windows uses for it.
fn open_path(app: &App, path: &std::path::Path) {
    // The path is passed as one argument; no shell is involved.
    if let Err(error) = Command::new("explorer.exe").arg(path).spawn() {
        app.alert(&format!("Couldn't open {}: {error}", path.display()));
    }
}

/// Writes the guide to the settings folder and opens it in the browser.
pub fn show_guide(app: &App) {
    let path = app.state.borrow().dir.join("guide.html");
    match std::fs::write(&path, GUIDE) {
        Ok(()) => open_path(app, &path),
        Err(error) => app.alert(&format!("Couldn't write the guide: {error}")),
    }
}

pub fn open_folder(app: &App) {
    let dir = app.state.borrow().dir.clone();
    open_path(app, &dir);
}

/// The version, with the commit for a build that isn't a release.
fn version() -> String {
    let version = env!("CARGO_PKG_VERSION");
    match (env!("AIRTANDEM_IS_DEV"), env!("AIRTANDEM_SHORT_HASH")) {
        ("1", hash) if !hash.is_empty() && hash != "unknown" => format!("{version} ({hash})"),
        _ => version.to_owned(),
    }
}

pub fn about(app: &App) {
    AboutBoxBuilder::new(&app.frame)
        .name("AirTandem")
        .version(version())
        .description(
            "Sends audio from any Windows app to speakers around the house. \
             Written with substantial help from an AI model.",
        )
        .copyright("Copyright 2026 the AirTandem contributors")
        .licence("MIT licence")
        .show();
}
