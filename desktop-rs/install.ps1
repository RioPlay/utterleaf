# Installs a staged Utterleaf folder for the current user, or removes it with -Uninstall.
# No administrator rights. Settings and models in %APPDATA%\Utterleaf are never touched.
#   .\install.ps1 -From .\target\share\Utterleaf
param(
    [string]$From,
    [switch]$Uninstall,
    [switch]$NoStartAtSignIn
)
$ErrorActionPreference = 'Stop'

$dir = Join-Path $env:LOCALAPPDATA 'Programs\Utterleaf\app'
$exe = Join-Path $dir 'utterleaf-rs.exe'
$link = Join-Path ([Environment]::GetFolderPath('Programs')) 'Utterleaf.lnk'
$run = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Run'
$entry = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\UtterleafRust'

if (Get-Process -Name 'utterleaf-rs' -ErrorAction SilentlyContinue) {
    throw 'Utterleaf is running. Quit it from its tray icon, then run this again.'
}

if ($Uninstall) {
    if (Test-Path -LiteralPath $link) { Remove-Item -LiteralPath $link }
    Remove-ItemProperty -Path $run -Name 'Utterleaf' -ErrorAction SilentlyContinue
    if (Test-Path -LiteralPath $entry) { Remove-Item -LiteralPath $entry }
    if (Test-Path -LiteralPath $dir) { Remove-Item -LiteralPath $dir -Recurse -Force }
    'Utterleaf removed. Your settings and models were kept.'
    return
}

if (-not $From -or -not (Test-Path -LiteralPath (Join-Path $From 'utterleaf-rs.exe'))) {
    throw '-From must name a folder that contains utterleaf-rs.exe.'
}

# Copy beside the old install first, so a failed copy leaves it working.
$new = "$dir.new"
$old = "$dir.old"
foreach ($stale in $new, $old) {
    if (Test-Path -LiteralPath $stale) { Remove-Item -LiteralPath $stale -Recurse -Force }
}
New-Item -ItemType Directory -Force -Path $new | Out-Null
Copy-Item -Path (Join-Path $From '*') -Destination $new -Recurse
Copy-Item -LiteralPath $PSCommandPath -Destination (Join-Path $new 'install.ps1') -Force
if (Test-Path -LiteralPath $dir) { Rename-Item -LiteralPath $dir -NewName (Split-Path $old -Leaf) }
Rename-Item -LiteralPath $new -NewName (Split-Path $dir -Leaf)
if (Test-Path -LiteralPath $old) { Remove-Item -LiteralPath $old -Recurse -Force }

$shortcut = (New-Object -ComObject WScript.Shell).CreateShortcut($link)
$shortcut.TargetPath = $exe
$shortcut.Arguments = ''
$shortcut.WorkingDirectory = $dir
$shortcut.IconLocation = "$exe,0"
$shortcut.Description = 'Utterleaf local dictation'
$shortcut.Save()

# Same value name the Settings toggle reads and writes.
if (-not $NoStartAtSignIn) {
    Set-ItemProperty -Path $run -Name 'Utterleaf' -Value "`"$exe`""
}

New-Item -Path $entry -Force | Out-Null
$values = @{
    DisplayName     = 'Utterleaf'
    DisplayIcon     = $exe
    InstallLocation = $dir
    Publisher       = 'Utterleaf'
    UninstallString = "powershell.exe -NoProfile -ExecutionPolicy Bypass -File `"$dir\install.ps1`" -Uninstall"
}
foreach ($name in $values.Keys) { Set-ItemProperty -Path $entry -Name $name -Value $values[$name] }
foreach ($name in 'NoModify', 'NoRepair') { Set-ItemProperty -Path $entry -Name $name -Value 1 -Type DWord }

"Installed to $dir"
