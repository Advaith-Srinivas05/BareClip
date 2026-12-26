# Gives the version, processor and file name of the installer for this kind of processor, so
# that build-msi.ps1 and the installer tests always mean the same file.
param([string]$Version)
$ErrorActionPreference = 'Stop'

$Root = Split-Path -Parent $PSScriptRoot
if (-not $Version) {
    $Manifest = Get-Content (Join-Path $Root 'Cargo.toml') -Raw
    if ($Manifest -notmatch 'version = "(\d+\.\d+\.\d+)"') { throw 'No version found in Cargo.toml.' }
    $Version = $Matches[1]
}

# setup-ffmpeg.ps1 picked the build for this kind of processor, and the installer has to match it.
$Arm = (Get-Content (Join-Path $Root 'vendor\ffmpeg\.build-name') -Raw) -match 'winarm64'
$Arch = if ($Arm) { 'arm64' } else { 'x64' }
[pscustomobject]@{ Version = $Version; Arch = $Arch; Name = "BareClip-$Version-$Arch.msi" }
