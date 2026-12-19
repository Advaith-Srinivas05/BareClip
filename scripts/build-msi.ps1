# Builds the release app and packages it as dist/BareClip-<version>.msi, with a copy named
# dist/BareClip.msi. GitHub's "latest" download link needs a name that never changes.
# On an ARM PC they are BareClip-<version>-arm64.msi and BareClip-arm64.msi.
# Set CARGO_TARGET_DIR to build beside a copy of the app that is still running.
param(
    [string]$Version,
    [string]$OutDir,
    [switch]$SkipBuild
)
$ErrorActionPreference = 'Stop'

$Root = Split-Path -Parent $PSScriptRoot
& (Join-Path $PSScriptRoot 'setup-ffmpeg.ps1')
& (Join-Path $PSScriptRoot 'setup-wix.ps1')

if (-not $SkipBuild) {
    # The app, and the DLL behind the installer's Browse button.
    & (Join-Path $PSScriptRoot 'cargo.ps1') build --release -p bareclip-app -p bareclip-setup --locked
    if ($LASTEXITCODE -ne 0) { throw 'The release build failed.' }
}
$Target = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { Join-Path $Root 'target' }

$Manifest = Get-Content (Join-Path $Root 'Cargo.toml') -Raw
if ($Manifest -notmatch 'version = "(\d+\.\d+\.\d+)"') { throw 'No version found in Cargo.toml.' }
if (-not $Version) { $Version = $Matches[1] }

# setup-ffmpeg.ps1 picked the build for this kind of processor, and the installer has to match it.
$Arm = (Get-Content (Join-Path $Root 'vendor\ffmpeg\.build-name') -Raw) -match 'winarm64'
$Arch = if ($Arm) { 'arm64' } else { 'x64' }
$Suffix = if ($Arm) { '-arm64' } else { '' }

$Wix = Join-Path $Root 'vendor\wix'
$Dist = if ($OutDir) { $OutDir } else { Join-Path $Root 'dist' }
$Work = Join-Path $Root 'target\msi'
New-Item -ItemType Directory -Force $Dist, $Work | Out-Null

$Object = Join-Path $Work 'bareclip.wixobj'
$Msi = Join-Path $Dist "BareClip-$Version$Suffix.msi"

& (Join-Path $Wix 'candle.exe') -nologo -arch $Arch -ext WixUIExtension -ext WixUtilExtension `
    "-dVersion=$Version" `
    "-dRepoDir=$Root" `
    "-dBrandDir=$(Join-Path $Root 'assets\brand')" `
    "-dInstallerDir=$(Join-Path $Root 'installer')" `
    "-dExePath=$(Join-Path $Target 'release\bareclip.exe')" `
    "-dSetupDll=$(Join-Path $Target 'release\bareclip_browse.dll')" `
    "-dFfmpegDir=$(Join-Path $Root 'vendor\ffmpeg')" `
    "-dFfmpegBin=$(Join-Path $Root 'vendor\ffmpeg\bin')" `
    -out $Object (Join-Path $Root 'installer\bareclip.wxs')
if ($LASTEXITCODE -ne 0) { throw 'WiX could not compile the installer.' }

# ICE38, ICE43 and ICE57 assume an install is for one user or for everyone, never either.
& (Join-Path $Wix 'light.exe') -nologo -ext WixUIExtension -ext WixUtilExtension -cultures:en-us `
    -sice:ICE38 -sice:ICE43 -sice:ICE57 `
    -out $Msi $Object
if ($LASTEXITCODE -ne 0) { throw 'WiX could not link the installer.' }

if (-not $OutDir) { Copy-Item $Msi (Join-Path $Dist "BareClip$Suffix.msi") -Force }

$Size = (Get-Item $Msi).Length / 1MB
Write-Host ("Built {0} ({1:N1} MB)" -f $Msi, $Size)
