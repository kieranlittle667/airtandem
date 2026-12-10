use std::{env, path::PathBuf};

use shipfitter::{
    build::{embed_commit_info, target_profile_dir},
    docs::{Page, convert},
    windows::VersionInfo,
};

fn main() -> shipfitter::Result<()> {
    println!("cargo:rerun-if-changed=build.rs");
    // Sets AIRTANDEM_SHORT_HASH and AIRTANDEM_IS_DEV, which the About box shows.
    let commit = embed_commit_info("AIRTANDEM");

    let root = PathBuf::from(env::var("CARGO_MANIFEST_DIR")?).join("../..");
    let guide = root.join("docs/guide.md");
    println!("cargo:rerun-if-changed={}", guide.display());
    // The guide has its own list of contents, so none is generated.
    let page = Page { title: "AirTandem user guide", toc_depth: 0, ..Page::default() };
    convert(&guide, &PathBuf::from(env::var("OUT_DIR")?).join("guide.html"), &page)?;
    if let Some(target) = target_profile_dir() {
        convert(&guide, &target.join("guide.html"), &page)?;
    }

    if env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        shipfitter::windows::embed_manifest("AirTandem")?;
        let version = env::var("CARGO_PKG_VERSION")?;
        let product =
            (commit.is_dev && commit.short_hash != "unknown").then(|| format!("{version} ({})", commit.short_hash));
        VersionInfo {
            product_name: "AirTandem",
            company: "The AirTandem contributors",
            copyright: "Copyright © 2026 The AirTandem contributors",
            original_filename: "airtandem.exe",
            product_version: product.as_deref(),
            ..VersionInfo::default()
        }
        .embed()?;
    }
    Ok(())
}
