# Downloads the pinned LGPL shared build of FFmpeg into vendor/ffmpeg, for the same kind of
# processor as Rust builds for here.
$ErrorActionPreference = 'Stop'

$Tag = 'autobuild-2026-12-31-12-43'
$env:PATH = "$env:PATH;$env:USERPROFILE\.cargo\bin"
$RustHost = (& rustc -vV) -match '^host: '
if (-not $RustHost) { throw 'Rust is not installed. Get it from https://rustup.rs' }
if ($RustHost -match 'aarch64') {
    $Name = 'ffmpeg-n9.1-70-g8012bd6348-winarm64-lgpl-shared-9.1'
    $Sha256 = '27fcc40eea87bc665a53b9447f34e33322fc0d212438fe50939d7bccfaa923f4'
}
else {
    $Name = 'ffmpeg-n9.1-70-g8012bd6348-win64-lgpl-shared-9.1'
    $Sha256 = 'c673ee8c24b61fcbbd7dba23e7f18a30dd4087f995c728b647ad2e4f2faab6bb'
}

$Root = Split-Path -Parent $PSScriptRoot
$Vendor = Join-Path $Root 'vendor'
$Target = Join-Path $Vendor 'ffmpeg'
$Marker = Join-Path $Target '.build-name'

if ((Test-Path $Marker) -and ((Get-Content $Marker -Raw).Trim() -eq $Name)) {
    Write-Host "FFmpeg $Name is already set up."
    return
}

New-Item -ItemType Directory -Force $Vendor | Out-Null
$Zip = Join-Path $Vendor "$Name.zip"
$Extracted = Join-Path $Vendor $Name

try {
    Invoke-WebRequest "https://github.com/FFmpeg-Builds/FFmpeg-Builds/releases/download/$Tag/$Name.zip" -OutFile $Zip

    $Actual = (Get-FileHash $Zip -Algorithm SHA256).Hash.ToLowerInvariant()
    if ($Actual -ne $Sha256) {
        throw "Checksum mismatch: expected $Sha256, got $Actual"
    }

    if (Test-Path $Extracted) { Remove-Item -Recurse -Force $Extracted }
    Expand-Archive $Zip -DestinationPath $Vendor

    if (Test-Path $Target) { Remove-Item -Recurse -Force $Target }
    Move-Item $Extracted $Target
    Set-Content $Marker $Name
    Write-Host "FFmpeg $Name is ready in $Target."
}
finally {
    if (Test-Path $Zip) { Remove-Item -Force $Zip }
}
