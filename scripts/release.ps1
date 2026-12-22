# Builds the release zip and signs it for the updater.
# Run from anywhere: pwsh scripts/release.ps1
# With -PackageOnly it stops before signing, which is how the Release workflow uses it.
# The signing key is read from $env:AIRTANDEM_MINISIGN_KEY, or ~/.minisign/airtandem.key.
param([switch]$PackageOnly)
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
Set-Location $root

$version = (Select-String -Path Cargo.toml -Pattern '^version = "(.+)"').Matches[0].Groups[1].Value
cargo build --release --locked -p airtandem
if ($LASTEXITCODE -ne 0) { throw 'The build failed.' }

$out = Join-Path $root 'target\release'
$stage = Join-Path $out 'package'
Remove-Item $stage -Recurse -Force -ErrorAction SilentlyContinue
New-Item -ItemType Directory $stage | Out-Null
Copy-Item (Join-Path $out 'airtandem.exe') (Join-Path $stage 'AirTandem.exe')
Copy-Item LICENSE, README.md $stage

# The updater looks for exactly this name, so don't add the version to it.
$zip = Join-Path $out 'AirTandem-windows-x64.zip'
Remove-Item $zip, "$zip.minisig", "$zip.minisig2" -Force -ErrorAction SilentlyContinue
Compress-Archive -Path (Join-Path $stage '*') -DestinationPath $zip
if ($PackageOnly) {
    Write-Host "Packaged v${version}, not signed: $zip"
    return
}

$key = if ($env:AIRTANDEM_MINISIGN_KEY) { $env:AIRTANDEM_MINISIGN_KEY } else { Join-Path $HOME '.minisign\airtandem.key' }
if (-not (Get-Command minisign -ErrorAction SilentlyContinue)) { throw 'minisign is missing. Install it with: winget install jedisct1.minisign' }
if (-not (Test-Path $key)) { throw "There's no signing key at $key." }
# Asks for the key's password.
minisign -S -s $key -m $zip -t "AirTandem $version"
if ($LASTEXITCODE -ne 0) { throw 'Signing failed.' }
# minisign 2 writes post-quantum signatures to .minisig2, but the updater looks for .minisig.
if (Test-Path "$zip.minisig2") { Move-Item "$zip.minisig2" "$zip.minisig" -Force }
if (-not (Test-Path "$zip.minisig")) { throw "minisign didn't write $zip.minisig." }
$public = Get-Content update/minisign.pub | Where-Object { $_.Trim() -and -not $_.StartsWith('#') -and -not $_.StartsWith('untrusted comment:') } | Select-Object -First 1
if (-not $public) { throw 'update/minisign.pub has no key, so copies built from this would ignore the signature.' }
minisign -V -P $public.Trim() -m $zip -x "$zip.minisig"
if ($LASTEXITCODE -ne 0) { throw "The signature doesn't match update/minisign.pub." }

Write-Host "Ready to upload for v${version}:"
Write-Host "  $zip"
Write-Host "  $zip.minisig"
