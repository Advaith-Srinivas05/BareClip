# Checks installing for everyone on this PC: the shared folders and registry, upgrading in place
# and uninstalling. Run scripts/build-msi.ps1 first, on an administrator account but not from an
# elevated window. Each step shows the installer's progress bar and asks for permission, unless
# Windows is set not to. Pass -Released with BareClip 1.3.2's own installer to also check updating a
# copy from before the folder was locked.
param([string]$Released)
$ErrorActionPreference = 'Stop'

$Root = Split-Path -Parent $PSScriptRoot
$Log = Join-Path $env:TEMP 'bareclip-msi-everyone.log'
$Work = Join-Path $Root 'target\msi\everyone'
$UpgradeCode = '{6F2B7C1E-3A94-4D58-9E21-7C0D5A8B4F13}'
$InstallDir = Join-Path $env:ProgramW6432 'BareClip'
$StartMenu = Join-Path $env:ProgramData 'Microsoft\Windows\Start Menu\Programs\BareClip.lnk'
$Desktop = Join-Path $env:PUBLIC 'Desktop\BareClip.lnk'

if (Test-Path $InstallDir) { throw "$InstallDir already exists, so this test will not touch it." }
if (Test-Path 'HKCU:\Software\BareClip') { throw 'BareClip is installed for this user, so this test will not touch it.' }
if (Test-Path 'HKLM:\Software\BareClip') { throw 'BareClip is installed for everyone, so this test will not touch it.' }

function Assert-That([bool]$Condition, [string]$Message) {
    if (-not $Condition) { throw "FAILED: $Message" }
    Write-Host "ok: $Message"
}

function Invoke-Msi([string[]]$Arguments) {
    # Start-Process -Wait can go on waiting after the installer has gone. The handle keeps the exit code.
    $Process = Start-Process msiexec.exe -ArgumentList $Arguments -PassThru
    $null = $Process.Handle
    $Process.WaitForExit()
    return $Process.ExitCode
}

# Asks Windows Installer directly which versions of this app are installed.
function Get-Installed {
    $Installer = New-Object -ComObject WindowsInstaller.Installer
    @($Installer.RelatedProducts($UpgradeCode) | ForEach-Object {
        [pscustomobject]@{ Code = $_; Version = $Installer.ProductInfo($_, 'VersionString') }
    })
}

New-Item -ItemType Directory -Force $Work | Out-Null
foreach ($Version in '0.1.0', '0.1.1') {
    & (Join-Path $PSScriptRoot 'build-msi.ps1') -Version $Version -OutDir $Work -SkipBuild
}
$Old = Join-Path $Work (& (Join-Path $PSScriptRoot 'msi-name.ps1') '0.1.0').Name
$New = Join-Path $Work (& (Join-Path $PSScriptRoot 'msi-name.ps1') '0.1.1').Name

$ExitCode = Invoke-Msi @('/i', "`"$Old`"", '/qb', '/l*v', "`"$Log`"", 'MSIINSTALLPERUSER=""')
Assert-That ($ExitCode -eq 0) "the older version installed for everyone (exit $ExitCode)"
try {
    Assert-That (Test-Path (Join-Path $InstallDir 'bareclip.exe')) 'the app is in Program Files'
    Assert-That (Test-Path $StartMenu) 'the shared Start menu shortcut exists'
    Assert-That (Test-Path $Desktop) 'the shared desktop shortcut exists'
    Assert-That (Test-Path 'HKLM:\Software\BareClip') 'its choices are in the machine registry'
    Assert-That (-not (Test-Path 'HKCU:\Software\BareClip')) 'and not in this user''s'
    # The player is registered in the machine's registry, for every type, without taking one over.
    $Classes = 'HKLM:\Software\Classes'
    $Exe = Join-Path $InstallDir 'bareclip.exe'
    Assert-That ((Get-Item "$Classes\BareClip.Video\shell\open\command").GetValue('') -eq "`"$Exe`" --play `"%1`"") 'videos open with the player for everyone'
    Assert-That ((Get-ItemProperty 'HKLM:\Software\RegisteredApplications').BareClip -eq 'Software\BareClip\Capabilities') 'BareClip is registered for everyone'
    foreach ($Type in 'mp4', 'mkv', 'mov', 'webm', 'avi', 'm4v', 'wmv', 'flv', '3gp', 'mts', 'm2ts') {
        Assert-That ((Get-Item "$Classes\.$Type\OpenWithProgids").GetValueNames() -contains 'BareClip.Video') "  .$Type lists it"
    }
    foreach ($Type in 'mp3', 'wav', 'flac', 'm4a', 'aac', 'ogg', 'opus', 'wma', 'aiff', 'mka') {
        Assert-That ((Get-Item "$Classes\.$Type\OpenWithProgids").GetValueNames() -contains 'BareClip.Audio') "  .$Type lists it"
    }
    Assert-That (-not (Test-Path 'HKCU:\Software\Classes\BareClip.Video')) '  and none of it is in this user''s registry'

    # An unattended upgrade that isn't told it's for everyone gets no administrator permission,
    # so it has to stop before it removes the copy that is there. Silent, as a progress bar would
    # wait on the message for someone to press OK.
    $ExitCode = Invoke-Msi @('/i', "`"$New`"", '/qn', '/l*v', "`"$Log`"")
    Assert-That ($ExitCode -eq 1603) "an upgrade not told it is for everyone was refused (exit $ExitCode)"
    $Logged = Get-Content $Log -Encoding Unicode -Raw
    Assert-That ($Logged -match 'updating it needs administrator permission') 'and it says why'
    $Installed = @(Get-Installed)
    Assert-That ($Installed.Count -eq 1 -and $Installed[0].Version -like '0.1.0*') 'the older version is still installed'
    Assert-That (Test-Path (Join-Path $InstallDir 'bareclip.exe')) 'and still in Program Files'

    # With no pages to work it out on, an unattended upgrade has to be told it's for everyone.
    $ExitCode = Invoke-Msi @('/i', "`"$New`"", '/qb', '/l*v', "`"$Log`"", 'MSIINSTALLPERUSER=""')
    Assert-That ($ExitCode -eq 0) "the newer version installed over it (exit $ExitCode)"
    $Installed = @(Get-Installed)
    Assert-That ($Installed.Count -eq 1) 'there is still only one copy'
    Assert-That ($Installed[0].Version -like '0.1.1*') "it is now 0.1.1, found $($Installed[0].Version)"
    Assert-That (Test-Path (Join-Path $InstallDir 'bareclip.exe')) 'it stayed in Program Files'
    Assert-That (-not (Test-Path 'HKCU:\Software\BareClip')) 'and did not also install for this user'
}
finally {
    foreach ($Product in Get-Installed) {
        $ExitCode = Invoke-Msi @('/x', $Product.Code, '/qb', '/l*v', "`"$Log`"")
    }
}
Assert-That ($ExitCode -eq 0) "it uninstalled (exit $ExitCode)"
Assert-That (@(Get-Installed).Count -eq 0) 'nothing is left installed'
Assert-That (-not (Test-Path $InstallDir)) 'the folder in Program Files is gone'
Assert-That (-not (Test-Path $StartMenu)) 'the shared Start menu shortcut is gone'
Assert-That (-not (Test-Path $Desktop)) 'the shared desktop shortcut is gone'
Assert-That (-not (Test-Path 'HKLM:\Software\BareClip')) 'the registry entries are gone'
Assert-That (-not (Test-Path 'HKLM:\Software\Classes\BareClip.Video')) 'the player''s types are gone'
Assert-That (-not ((Get-ItemProperty 'HKLM:\Software\RegisteredApplications' -ErrorAction SilentlyContinue).BareClip)) '  and so is its registration'

# Outside Program Files, the installer locks the folder itself. A folder on the drive's root lets
# every account change what is in it, which is what this is about.
$Outside = Join-Path "$env:SystemDrive\" "bareclip everyone $PID"
$Chosen = Join-Path $Outside 'BareClip'
$ToChosen = @('MSIINSTALLPERUSER=""', "INSTALLFOLDER=`"$Chosen\`"", 'ADD_DESKTOP=""')

function Test-Writable([string]$Folder) {
    $Probe = Join-Path $Folder 'probe.dll'
    try { [IO.File]::WriteAllText($Probe, 'x') } catch [UnauthorizedAccessException] { return $false }
    Remove-Item $Probe
    return $true
}

# Reads the permissions, then tries to get round them as this account, whose administrator rights
# are off in an ordinary window.
function Assert-Locked([string]$Folder) {
    $Trusted = 'S-1-5-18', 'S-1-5-32-544'
    # Write, append, attributes, delete, permissions and owner, and Windows' two broad writes.
    $Changing = 0x500D0156
    foreach ($Item in @(Get-Item $Folder) + @(Get-ChildItem $Folder -Recurse -Force)) {
        $Rules = (Get-Acl -LiteralPath $Item.FullName).GetAccessRules($true, $true, [Security.Principal.SecurityIdentifier])
        $Loose = @($Rules | Where-Object { ([int]$_.FileSystemRights -band $Changing) -and $_.IdentityReference.Value -notin $Trusted })
        Assert-That ($Rules.Count -gt 0 -and $Loose.Count -eq 0) "only administrators can change $($Item.FullName.Substring($Outside.Length + 1))"
    }
    Assert-That (Get-Acl $Folder).AreAccessRulesProtected '  and it takes nothing from the folder it is in'
    Assert-That (-not (Test-Writable $Folder)) '  a DLL can''t be added'
    Assert-That (-not (Test-Writable (Join-Path $Folder 'licenses'))) '  or put beside the licences'
    $Refused = $false
    try { [IO.File]::Open((Join-Path $Folder 'bareclip.exe'), 'Open', 'Write').Dispose() } catch [UnauthorizedAccessException] { $Refused = $true }
    Assert-That $Refused '  the app can''t be written over'
    $Refused = $false
    try {
        $Open = New-Object Security.AccessControl.DirectorySecurity
        $Open.SetSecurityDescriptorSddlForm('D:P(A;OICI;FA;;;WD)', 'Access')
        [IO.Directory]::SetAccessControl($Folder, $Open)
    }
    catch [UnauthorizedAccessException] { $Refused = $true }
    Assert-That $Refused '  and the permissions can''t be changed back'
    $App = Start-Process (Join-Path $Folder 'bareclip.exe') -ArgumentList '--refresh-file-types' -PassThru
    $null = $App.Handle
    Assert-That ($App.WaitForExit(10000) -and $App.ExitCode -eq 0) '  while the app still runs'
}

# This account makes the folder first, so it owns it, and leaves a file under one of BareClip's names.
New-Item -ItemType Directory $Chosen | Out-Null
$Planted = Join-Path $Chosen 'avcodec-63.dll'
Set-Content $Planted 'not BareClip''s'
$Before = (Get-Acl $Chosen).Sddl
try {
    $ExitCode = Invoke-Msi (@('/i', "`"$Old`"", '/qn', '/l*v', "`"$Log`"") + $ToChosen)
    Assert-That ($ExitCode -eq 1603) "a folder with another file in it was refused (exit $ExitCode)"
    Assert-That ((Get-Content $Log -Encoding Unicode -Raw) -match 'needs a folder with nothing else in it') 'and it says why'
    Assert-That ((Get-Content $Planted) -eq 'not BareClip''s') 'the file was left alone'
    Assert-That ((Get-Acl $Chosen).Sddl -eq $Before) 'and so were the folder''s permissions'
    Remove-Item $Planted

    Assert-That (Test-Writable $Chosen) 'the empty folder starts out open'
    $ExitCode = Invoke-Msi (@('/i', "`"$Old`"", '/qb', '/l*v', "`"$Log`"") + $ToChosen)
    Assert-That ($ExitCode -eq 0) "the older version installed outside Program Files (exit $ExitCode)"
    Assert-Locked $Chosen

    $ExitCode = Invoke-Msi @('/fa', @(Get-Installed)[0].Code, '/qb', '/l*v', "`"$Log`"")
    Assert-That ($ExitCode -eq 0) "it was repaired (exit $ExitCode)"
    Assert-Locked $Chosen

    $ExitCode = Invoke-Msi @('/i', "`"$New`"", '/qb', '/l*v', "`"$Log`"", 'MSIINSTALLPERUSER=""')
    Assert-That ($ExitCode -eq 0) "the newer version installed over it (exit $ExitCode)"
    $Installed = @(Get-Installed)
    Assert-That ($Installed.Count -eq 1 -and $Installed[0].Version -like '0.1.1*') 'there is one copy, and it is the newer one'
    Assert-Locked $Chosen
}
finally {
    foreach ($Product in Get-Installed) {
        $ExitCode = Invoke-Msi @('/x', $Product.Code, '/qb', '/l*v', "`"$Log`"")
    }
}
Assert-That ($ExitCode -eq 0) "it uninstalled (exit $ExitCode)"
Assert-That (-not (Test-Path $Chosen)) 'the locked folder is gone'
Assert-That (Test-Path $Outside) 'the folder it was in was left alone'
Assert-That (-not (Test-Path 'HKLM:\Software\BareClip')) 'the registry entries are gone'

if ($Released) {
    $Released = (Resolve-Path $Released).Path
    & (Join-Path $PSScriptRoot 'build-msi.ps1') -Version '9.9.9' -OutDir $Work -SkipBuild
    $Newest = Join-Path $Work (& (Join-Path $PSScriptRoot 'msi-name.ps1') '9.9.9').Name
    $ExitCode = Invoke-Msi (@('/i', "`"$Released`"", '/qb', '/l*v', "`"$Log`"") + $ToChosen)
    Assert-That ($ExitCode -eq 0) "the released version installed outside Program Files (exit $ExitCode)"
    try {
        Assert-That (Test-Writable $Chosen) 'its folder is open to every account'
        $Planted = Join-Path $Chosen 'version.dll'
        Set-Content $Planted 'planted'
        # With no message to press OK on.
        $ExitCode = Invoke-Msi @('/i', "`"$Newest`"", '/qb-', '/l*v', "`"$Log`"", 'MSIINSTALLPERUSER=""')
        Assert-That ($ExitCode -eq 1603) "an update over a planted file was refused (exit $ExitCode)"
        Assert-That ((Get-Content $Log -Encoding Unicode -Raw) -match 'needs a folder with nothing else in it') 'and it says why'
        Assert-That (@(Get-Installed).Count -eq 1 -and (Test-Path (Join-Path $Chosen 'bareclip.exe'))) 'the released version is still installed'
        Remove-Item $Planted

        $ExitCode = Invoke-Msi @('/i', "`"$Newest`"", '/qb', '/l*v', "`"$Log`"", 'MSIINSTALLPERUSER=""')
        Assert-That ($ExitCode -eq 0) "the update installed once it was gone (exit $ExitCode)"
        Assert-That (@(Get-Installed).Count -eq 1) 'there is still only one copy'
        Assert-Locked $Chosen
    }
    finally {
        foreach ($Product in Get-Installed) {
            $ExitCode = Invoke-Msi @('/x', $Product.Code, '/qb', '/l*v', "`"$Log`"")
        }
    }
    Assert-That ($ExitCode -eq 0) "it uninstalled (exit $ExitCode)"
    Assert-That (-not (Test-Path $Chosen)) 'the locked folder is gone'
}
else {
    Write-Host 'skipped: no -Released installer was given, so updating an unlocked copy was not tried.'
}
Remove-Item -Recurse -Force $Outside
Write-Host 'The install for everyone passed.'
