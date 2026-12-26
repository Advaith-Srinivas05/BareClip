# Builds the release app and packages it as dist/BareClip-<version>-x64.msi, or
# dist/BareClip-<version>-arm64.msi on an ARM PC. README.md has to link to that file first.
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

$Installer = & (Join-Path $PSScriptRoot 'msi-name.ps1') $Version
# The README's links name the version, so a new version can't be packaged until they do too.
$Link = "/releases/download/v$($Installer.Version)/$($Installer.Name)"
if (-not $Version -and -not (Get-Content (Join-Path $Root 'README.md') -Raw).Contains($Link)) {
    throw "README.md has no download link ending in $Link. Update its links to this version."
}

if (-not $SkipBuild) {
    # The app, and the DLL behind the installer's Browse button.
    & (Join-Path $PSScriptRoot 'cargo.ps1') build --release -p bareclip-app -p bareclip-setup --locked
    if ($LASTEXITCODE -ne 0) { throw 'The release build failed.' }
}
$Target = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { Join-Path $Root 'target' }

$Wix = Join-Path $Root 'vendor\wix'
$Dist = if ($OutDir) { $OutDir } else { Join-Path $Root 'dist' }
$Work = Join-Path $Root 'target\msi'
New-Item -ItemType Directory -Force $Dist, $Work | Out-Null

$Object = Join-Path $Work 'bareclip.wixobj'
$Msi = Join-Path $Dist $Installer.Name

& (Join-Path $Wix 'candle.exe') -nologo -arch $Installer.Arch -ext WixUIExtension -ext WixUtilExtension `
    "-dVersion=$($Installer.Version)" `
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

$Size = (Get-Item $Msi).Length / 1MB
Write-Host ("Built {0} ({1:N1} MB)" -f $Msi, $Size)
