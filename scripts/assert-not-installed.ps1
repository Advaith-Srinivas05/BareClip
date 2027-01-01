# Stops an installer test before it starts if BareClip is installed on this PC, in any folder. The
# tests end by uninstalling, which would take that copy with them. This only reads.
$ErrorActionPreference = 'Stop'

$Installer = New-Object -ComObject WindowsInstaller.Installer
foreach ($Product in $Installer.RelatedProducts('{6F2B7C1E-3A94-4D58-9E21-7C0D5A8B4F13}')) {
    $Version = $Installer.ProductInfo($Product, 'VersionString')
    throw "BareClip $Version is installed, so this test will not run. Uninstall it first."
}
foreach ($Key in 'HKCU:\Software\BareClip', 'HKLM:\Software\BareClip') {
    if (Test-Path $Key) { throw "$Key already exists, so this test will not touch it." }
}
