# Installs RustGate, updates it the way the program itself does, and removes it again. Fails if anything is not as it should be.
param([Parameter(Mandatory)][string]$Setup, [Parameter(Mandatory)][string]$Version, [string]$Out = "report")
$ErrorActionPreference = "Stop"
New-Item -ItemType Directory -Force $Out | Out-Null
$Setup = (Resolve-Path $Setup).Path
$dir = Join-Path $env:LOCALAPPDATA "Programs\RustGate"
$program = Join-Path $dir "RustGate.exe"
$menu = Join-Path $env:APPDATA "Microsoft\Windows\Start Menu\Programs\RustGate.lnk"
$key = "HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\{B0D6D7E2-3C0E-4C5B-9A55-52B1F0C7A6E4}_is1"
$env:RUSTGATE_DATA = Join-Path ([IO.Path]::GetTempPath()) ("rustgate-" + [Guid]::NewGuid())
New-Item -ItemType Directory $env:RUSTGATE_DATA | Out-Null
$kept = Join-Path $env:APPDATA "RustGate\kept.txt"
New-Item -ItemType Directory -Force (Split-Path $kept) | Out-Null
Set-Content $kept "stays"

function Must($ok, $what) { if (-not $ok) { throw "Not so: $what" }; "ok: $what" }
function Run($file, $with) {
    $p = Start-Process -FilePath $file -ArgumentList $with -PassThru
    if (-not $p.WaitForExit(180000)) { $p.Kill(); throw "$file did not end" }
    if ($p.ExitCode -ne 0) { throw "$file ended with $($p.ExitCode)" }
}
function Picture($name) {
    try {
        Add-Type -AssemblyName System.Drawing, System.Windows.Forms
        $b = [Windows.Forms.SystemInformation]::VirtualScreen
        $image = New-Object Drawing.Bitmap $b.Width, $b.Height
        [Drawing.Graphics]::FromImage($image).CopyFromScreen($b.Location, [Drawing.Point]::Empty, $b.Size)
        $image.Save((Join-Path (Resolve-Path $Out) $name), [Drawing.Imaging.ImageFormat]::Png)
    } catch { "no picture: $_" }
}
function Installed { Get-Process RustGate -ErrorAction SilentlyContinue | Where-Object { $_.Path -eq $program } }

# What a user sees first.
$p = Start-Process -FilePath $Setup -PassThru
Start-Sleep 6
Picture "windows-setup.png"
Get-Process | Where-Object { $_.ProcessName -like "RustGate-Setup*" } | Stop-Process -Force
Start-Sleep 1

Run $Setup @("/VERYSILENT", "/SUPPRESSMSGBOXES", "/NORESTART")
Must (Test-Path $program) "the program is installed"
Must (Test-Path $menu) "it is in the start menu"
Must ((Get-ItemProperty $key).DisplayVersion -eq $Version) "Windows lists version $Version"
Must ((Get-Item $program).VersionInfo.FileVersion -eq $Version) "the program is version $Version"
Must (-not (Installed)) "a silent installation starts nothing"

# The same arguments as in crates/app/src/update.rs. The program still runs when the setup starts, and ends a little later.
Set-Content (Join-Path $dir "NOTICE") "old"
$old = Start-Process -FilePath $program -PassThru
Start-Sleep 5
$wait = Start-Process -FilePath $Setup -ArgumentList "/SILENT", "/SP-", "/NORESTART", "/UPDATE=1" -PassThru
Start-Sleep 2
$old.Kill()
if (-not $wait.WaitForExit(180000)) { Picture "windows-update-stuck.png"; $wait.Kill(); throw "the update did not end" }
Must ($wait.ExitCode -eq 0) "the update ends well"
Must ((Get-Content (Join-Path $dir "NOTICE") -Raw) -notlike "old*") "files are replaced"
for ($i = 0; $i -lt 30 -and -not ((Installed) | Where-Object { $_.MainWindowHandle -ne 0 }); $i++) { Start-Sleep 1 }
$new = @(Installed)
Must ($new.Count -eq 1 -and $new[0].Id -ne $old.Id) "RustGate is open again after the update"
Start-Sleep 4
Picture "windows-updated.png"
$new | Stop-Process -Force
Start-Sleep 2

Run (Join-Path $dir "unins000.exe") @("/VERYSILENT", "/SUPPRESSMSGBOXES", "/NORESTART")
# The uninstaller goes on in a copy of itself.
for ($i = 0; $i -lt 30 -and (Test-Path $program); $i++) { Start-Sleep 1 }
Must (-not (Test-Path $program)) "the program is removed"
Must (-not (Test-Path $menu)) "it is gone from the start menu"
Must (-not (Test-Path $key)) "Windows no longer lists it"
Must ((Get-Content $kept) -eq "stays") "the folder of the vault is untouched"
Remove-Item $kept
