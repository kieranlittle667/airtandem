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

## Setting up GitHub Actions

The Release workflow reads the signing key from an environment called `release`, under **Settings, Environments**. Only the `main` branch can use it, so pull requests and other branches can't reach the key.

It needs two secrets:

| Secret | Value |
|---|---|
| `MINISIGN_KEY` | The contents of the secret key file |
| `MINISIGN_PASSWORD` | The key's password |

To add them, sign in with the GitHub CLI and run these in PowerShell. The first sends the key file straight to GitHub. The second asks for the password without showing it.

```powershell
Get-Content -Raw "$HOME\.minisign\airtandem.key" | gh secret set MINISIGN_KEY --env release --repo kieranlittle667/airtandem
```

```powershell
gh secret set MINISIGN_PASSWORD --env release --repo kieranlittle667/airtandem
```

## Making a release

1. Raise `version` in the root `Cargo.toml` and run `cargo build` to update `Cargo.lock`.
2. Write the release notes in `docs/release-notes/<version>.md`, for example `docs/release-notes/0.1.6.md`. They're what people see before they update, so write them for people using AirTandem.
3. Get both onto `main`.
4. On GitHub, choose **Actions, Release, Run workflow** on `main`.

The workflow stops straight away if the notes are missing or the version is already released. It then runs the checks, builds the zip, signs it, checks the signature against `update/minisign.pub` and publishes `v<version>` as the latest release.

If a job fails, nothing is published. Fix the problem and run the workflow again, or use **Re-run failed jobs**.

The release has two files, `AirTandem-windows-x64.zip` and `AirTandem-windows-x64.zip.minisig`. The updater looks for exactly those names, so don't change them.

## Releasing from your own computer

Use this if GitHub Actions isn't available.

1. Follow the first three steps above, then check out `main`.
2. Build, package and sign:

   ```powershell
   pwsh scripts/release.ps1
   ```

   It asks for the key's password, then checks the signature against `update/minisign.pub`.

3. Tag the commit with the version, such as `v0.2.0`, and push the tag.
4. Make a GitHub release for the tag with the release notes. Attach both files from `target\release` without renaming them.

The updater reads releases from the repository in `update/repository` without signing in, so that repository must stay public.
