use std::{
    env, fs,
    path::{Path, PathBuf},
};

use shipfitter::{
    build::{embed_commit_info, target_profile_dir},
    docs::{Page, convert},
    windows::VersionInfo,
};

/// The one line of a file in `update/` that isn't a comment, or nothing.
fn update_setting(root: &Path, name: &str) -> shipfitter::Result<String> {
    let path = root.join("update").join(name);
    println!("cargo:rerun-if-changed={}", path.display());
    let text = fs::read_to_string(&path)?;
    let mut lines = text
        .lines()
        .map(str::trim)
        // `untrusted comment:` is the first line of a minisign public key file.
        .filter(|line| !line.is_empty() && !line.starts_with('#') && !line.starts_with("untrusted comment:"));
    let value = lines.next().unwrap_or_default().to_owned();
    if lines.next().is_some() {
        return Err(format!("{} holds more than one value", path.display()).into());
    }
    Ok(value)
}

fn is_repository(value: &str) -> bool {
    let part = |text: &str| {
        !text.is_empty() && text.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
    };
    value.split_once('/').is_some_and(|(owner, name)| part(owner) && part(name))
}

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

    let repository = update_setting(&root, "repository")?;
    if !repository.is_empty() && !is_repository(&repository) {
        return Err("update/repository must be owner/name".into());
    }
    println!("cargo:rustc-env=AIRTANDEM_UPDATE_REPOSITORY={repository}");
    println!("cargo:rustc-env=AIRTANDEM_UPDATE_KEY={}", update_setting(&root, "minisign.pub")?);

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
