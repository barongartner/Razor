<#
Razor per-user uninstall. Removes exactly what install.ps1 recorded in
install.json: the app files, the Start menu shortcut, the .razorproj association,
App Paths and the Apps & features entry. Projects, media, proxies and
settings are never touched.

  powershell -NoProfile -ExecutionPolicy Bypass -File uninstall.ps1
  powershell -NoProfile -ExecutionPolicy Bypass -File uninstall.ps1 -InstallDir "F:\Space\Razor\App"

-NoNotify skips telling Explorer that associations changed (for test runs).
#>
[CmdletBinding()]
param(
    [string]$InstallDir = '',
    [switch]$NoNotify
)
$ErrorActionPreference = 'Stop'

# $PSScriptRoot is empty inside param() defaults on Windows PowerShell 5.1, so default it here.
if (-not $InstallDir) { $InstallDir = Split-Path -Parent $MyInvocation.MyCommand.Path }
$InstallDir = [IO.Path]::GetFullPath($InstallDir).TrimEnd('\')
$recordPath = Join-Path $InstallDir 'install.json'
if (-not (Test-Path -LiteralPath $recordPath)) {
    throw "No install.json in $InstallDir, so there is no record of what to remove. Nothing was changed."
}
$record = Get-Content -LiteralPath $recordPath -Raw | ConvertFrom-Json
$exe = Join-Path $InstallDir 'Razor.exe'

$running = Get-Process -Name Razor -ErrorAction SilentlyContinue | Where-Object { $_.Path -eq $exe }
if ($running) { throw "Razor is running from $InstallDir. Close it, then uninstall." }

# Registry. Only keys install.ps1 made. The extension key is shared (Blazor and PowerToys
# use .razor too), so only Razor's own values come out of it, and the key itself only if
# nothing else is left in it.
$hkcu = [Microsoft.Win32.Registry]::CurrentUser
$root = $record.registryRoot
$extName = if ($record.extension) { $record.extension } else { '.razorproj' }
$extKey = "$root\Classes\$extName"
foreach ($path in $record.keys) {
    if ($path -eq $extKey -or $path.StartsWith("$extKey\")) { continue }
    if ($hkcu.OpenSubKey($path)) { $hkcu.DeleteSubKeyTree($path, $false) }
}
$ext = $hkcu.OpenSubKey($extKey, $true)
if ($ext) {
    $progids = $ext.OpenSubKey('OpenWithProgids', $true)
    if ($progids) {
        $progids.DeleteValue('Razor.Project', $false)
        $left = $progids.ValueCount + $progids.SubKeyCount
        $progids.Close()
        if ($left -eq 0) { $ext.DeleteSubKey('OpenWithProgids', $false) }
    }
    if ($ext.GetValue('') -eq 'Razor.Project') {
        $ext.DeleteValue('', $false)
        $ext.DeleteValue('Content Type', $false)
    }
    $left = $ext.ValueCount + $ext.SubKeyCount
    $ext.Close()
    if ($left -eq 0) { $hkcu.DeleteSubKey($extKey, $false) }
}

# Start menu shortcut, if it still points at this install.
if ($record.shortcut -and (Test-Path -LiteralPath $record.shortcut)) {
    $target = (New-Object -ComObject WScript.Shell).CreateShortcut($record.shortcut).TargetPath
    if ($target -eq $exe) { Remove-Item -LiteralPath $record.shortcut -Force }
}

# Files. PowerShell has already read this script, so deleting it mid-run is fine.
Set-Location -LiteralPath ([IO.Path]::GetTempPath())
foreach ($rel in $record.files) {
    $f = Join-Path $InstallDir $rel
    if (Test-Path -LiteralPath $f) { Remove-Item -LiteralPath $f -Force }
}
Remove-Item -LiteralPath $recordPath -Force
# Empty folders left behind, deepest first. Anything else in them stays.
Get-ChildItem -LiteralPath $InstallDir -Recurse -Directory |
    Sort-Object { $_.FullName.Length } -Descending |
    Where-Object { -not (Get-ChildItem -LiteralPath $_.FullName -Force) } |
    ForEach-Object { Remove-Item -LiteralPath $_.FullName -Force }
if (-not (Get-ChildItem -LiteralPath $InstallDir -Force)) { Remove-Item -LiteralPath $InstallDir -Force }

if (-not $NoNotify) {
    Add-Type -Namespace RazorSetup -Name Shell -MemberDefinition '[DllImport("shell32.dll")] public static extern void SHChangeNotify(int e, uint f, System.IntPtr a, System.IntPtr b);'
    [RazorSetup.Shell]::SHChangeNotify(0x08000000, 0, [IntPtr]::Zero, [IntPtr]::Zero)
}

Write-Host "Razor removed from $InstallDir"
