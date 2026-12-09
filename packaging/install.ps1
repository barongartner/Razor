<#
Razor per-user install. No admin: everything goes under HKCU and the user's own
Start menu, and the app goes to F: because C: is full.

  powershell -NoProfile -ExecutionPolicy Bypass -File install.ps1
  powershell -NoProfile -ExecutionPolicy Bypass -File install.ps1 -InstallDir "D:\Apps\Razor"

Run it from the portable folder that packaging/build-release.sh makes (the one
with Razor.exe in it), or pass -Source.

What it does:
  1. Copies the portable folder (Razor.exe, its DLLs, uninstall.ps1) to -InstallDir.
  2. Start menu shortcut: <Start menu>\Programs\Razor.lnk
  3. .razorproj files open in Razor and get the project icon (HKCU\Software\Classes).
  4. App Paths entry, so Win+R "razor" starts it.
  5. Apps & features entry that runs uninstall.ps1.
  6. Writes install.json in the install folder listing every file, key and
     shortcut it made. uninstall.ps1 removes exactly those and nothing else.

Test switches, for trying it without touching the real association:
  -RegistryRoot "Software\RazorInstallTest"   (HKCU subkey used instead of "Software")
  -StartMenuDir <folder>                      (instead of the real Start menu Programs folder)
  -NoNotify                                   (don't tell Explorer that associations changed)
#>
[CmdletBinding()]
param(
    [string]$InstallDir = 'F:\Space\Razor\App',
    [string]$Source = '',
    [string]$RegistryRoot = 'Software',
    [string]$StartMenuDir = [Environment]::GetFolderPath('Programs'),
    [switch]$NoNotify
)
$ErrorActionPreference = 'Stop'

# $PSScriptRoot is empty inside param() defaults on Windows PowerShell 5.1, so default it here.
if (-not $Source) { $Source = Split-Path -Parent $MyInvocation.MyCommand.Path }
$Source = (Resolve-Path -LiteralPath $Source).Path.TrimEnd('\')
if (-not (Test-Path -LiteralPath (Join-Path $Source 'Razor.exe'))) {
    throw "No Razor.exe in $Source. Run this from the portable folder, or pass -Source."
}
$InstallDir = [IO.Path]::GetFullPath($InstallDir).TrimEnd('\')
$exe = Join-Path $InstallDir 'Razor.exe'

# Must match razor_core::PROJECT_EXT. Blazor uses .razor for its component files too
# (PowerToys registers a preview handler for it); the installer only sets the default
# app and leaves anything else under the extension's key alone.
$Ext = '.razor'

# Never overwrite a running copy.
$running = Get-Process -Name Razor -ErrorAction SilentlyContinue | Where-Object { $_.Path -eq $exe }
if ($running) { throw "Razor is running from $InstallDir. Close it, then run the installer again." }

# 1. Files
New-Item -ItemType Directory -Path $InstallDir -Force | Out-Null
$files = @()
foreach ($item in Get-ChildItem -LiteralPath $Source -Recurse -File) {
    $rel = $item.FullName.Substring($Source.Length + 1)
    if ($rel -eq 'install.json') { continue }
    $dest = Join-Path $InstallDir $rel
    if ($Source -ne $InstallDir) {
        New-Item -ItemType Directory -Path (Split-Path $dest -Parent) -Force | Out-Null
        Copy-Item -LiteralPath $item.FullName -Destination $dest -Force
    }
    $files += $rel
}
$version = (Get-Item -LiteralPath $exe).VersionInfo.ProductVersion
if (-not $version) { $version = '0.0.0' }

# 2. Start menu shortcut
New-Item -ItemType Directory -Path $StartMenuDir -Force | Out-Null
$lnk = Join-Path $StartMenuDir 'Razor.lnk'
$shell = New-Object -ComObject WScript.Shell
$sc = $shell.CreateShortcut($lnk)
$sc.TargetPath = $exe
$sc.WorkingDirectory = $InstallDir
$sc.IconLocation = "$exe,0"
$sc.Description = 'Razor video editor'
$sc.Save()

# 3 to 5. Registry. CreateSubKey opens a key that already exists without wiping it.
$hkcu = [Microsoft.Win32.Registry]::CurrentUser
$keys = @()
function Set-Key([string]$sub, [hashtable]$values) {
    $path = "$RegistryRoot\$sub"
    $k = $hkcu.CreateSubKey($path)
    foreach ($name in $values.Keys) {
        $v = $values[$name]
        if ($v -is [int]) { $k.SetValue($name, $v, [Microsoft.Win32.RegistryValueKind]::DWord) }
        else { $k.SetValue($name, [string]$v, [Microsoft.Win32.RegistryValueKind]::String) }
    }
    $k.Close()
    $script:keys += $path
}

Set-Key 'Classes\Razor.Project' @{ '' = 'Razor Project'; 'FriendlyTypeName' = 'Razor Project' }
Set-Key 'Classes\Razor.Project\DefaultIcon' @{ '' = "$exe,-2" }
Set-Key 'Classes\Razor.Project\shell\open\command' @{ '' = "`"$exe`" `"%1`"" }
Set-Key "Classes\$Ext" @{ '' = 'Razor.Project'; 'Content Type' = 'application/x-razor-project' }
Set-Key "Classes\$Ext\OpenWithProgids" @{ 'Razor.Project' = '' }
Set-Key 'Classes\Applications\Razor.exe' @{ 'FriendlyAppName' = 'Razor' }
Set-Key 'Classes\Applications\Razor.exe\SupportedTypes' @{ $Ext = '' }
Set-Key 'Microsoft\Windows\CurrentVersion\App Paths\Razor.exe' @{ '' = $exe; 'Path' = $InstallDir }

$sizeKb = [int]((Get-ChildItem -LiteralPath $InstallDir -Recurse -File | Measure-Object Length -Sum).Sum / 1KB)
Set-Key 'Microsoft\Windows\CurrentVersion\Uninstall\Razor' @{
    'DisplayName'     = 'Razor'
    'DisplayVersion'  = $version
    'Publisher'       = 'Baron Gartner'
    'DisplayIcon'     = "$exe,0"
    'InstallLocation' = $InstallDir
    'UninstallString' = "powershell.exe -NoProfile -ExecutionPolicy Bypass -File `"$InstallDir\uninstall.ps1`""
    'NoModify'        = 1
    'NoRepair'        = 1
    'EstimatedSize'   = $sizeKb
}

# 6. Record what was made.
$record = [ordered]@{
    version      = $version
    installDir   = $InstallDir
    registryRoot = $RegistryRoot
    extension    = $Ext
    keys         = $keys
    shortcut     = $lnk
    files        = $files
}
$record | ConvertTo-Json -Depth 4 | Set-Content -LiteralPath (Join-Path $InstallDir 'install.json') -Encoding UTF8

if (-not $NoNotify) {
    # SHCNE_ASSOCCHANGED: Explorer re-reads associations and icons now instead of after a sign-out.
    Add-Type -Namespace RazorSetup -Name Shell -MemberDefinition '[DllImport("shell32.dll")] public static extern void SHChangeNotify(int e, uint f, System.IntPtr a, System.IntPtr b);'
    [RazorSetup.Shell]::SHChangeNotify(0x08000000, 0, [IntPtr]::Zero, [IntPtr]::Zero)
}

Write-Host "Razor $version installed to $InstallDir"
Write-Host "  Start menu: $lnk"
Write-Host "  $Ext files open in Razor"
Write-Host "  Uninstall: Apps & features, or $InstallDir\uninstall.ps1"
