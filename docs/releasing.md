# Publishing releases

This is for maintainers publishing AirTandem releases. For ordinary builds, see [building and testing](building.md).

## Setting up the signing key

The updater installs a download only if its Minisign signature matches the public key in `update/minisign.pub`, which is built into the app. Copies built while that file is empty can't update.

1. Install Minisign:

   ```powershell
   winget install jedisct1.minisign
   ```

2. Make a key, choosing a strong password when asked:

   ```powershell
   New-Item -ItemType Directory -Force "$HOME\.minisign"
   minisign -G -s "$HOME\.minisign\airtandem.key" -p "$HOME\.minisign\airtandem.pub"
   ```

3. Put the second line of `airtandem.pub` in `update/minisign.pub`, below the comments, and commit it.

Whoever has the secret key and its password can send code to every copy of AirTandem. Never put it in the repository, and keep a backup somewhere safe. If it's lost, existing copies can't be updated, and everyone has to download a new version by hand. Making a new key has the same effect.

## Release checklist

1. Raise `version` in the root `Cargo.toml`, run `cargo build` to update `Cargo.lock`, and commit.
2. Build, package and sign:

   ```powershell
   pwsh scripts/release.ps1
   ```

   It asks for the key's password, then checks the signature against `update/minisign.pub`.

3. Push, tag the commit with the version, such as `v0.2.0`, and push the tag.
4. Make a GitHub release for the tag. Attach `target\release\AirTandem-windows-x64.zip` **and** `AirTandem-windows-x64.zip.minisig`, without renaming them. The updater looks for those names in the latest release.

The release notes are what people see before they update, so write them for people using AirTandem.

The updater reads releases from the repository in `update/repository` without signing in, so that repository must stay public.
