# Starts the program on a real Windows desktop, makes a vault and takes pictures. Fails if the program ends by itself.
param([Parameter(Mandatory)][string]$Program, [string]$Out = "report")
$ErrorActionPreference = "Stop"
New-Item -ItemType Directory -Force $Out | Out-Null
$env:RUSTGATE_DATA = Join-Path ([IO.Path]::GetTempPath()) ("rustgate-" + [Guid]::NewGuid())
New-Item -ItemType Directory $env:RUSTGATE_DATA | Out-Null
Add-Type -AssemblyName System.Drawing, System.Windows.Forms
Add-Type -Namespace Win -Name Api -MemberDefinition '[DllImport("user32.dll")] public static extern bool SetForegroundWindow(System.IntPtr h);'

function Picture($name) {
    $b = [Windows.Forms.SystemInformation]::VirtualScreen
    $image = New-Object Drawing.Bitmap $b.Width, $b.Height
    $g = [Drawing.Graphics]::FromImage($image)
    $g.CopyFromScreen($b.Location, [Drawing.Point]::Empty, $b.Size)
    $image.Save((Join-Path (Resolve-Path $Out) $name), [Drawing.Imaging.ImageFormat]::Png)
}
function Alive { $p.Refresh(); if ($p.HasExited) { throw "RustGate ended by itself with code $($p.ExitCode)" } }

$p = Start-Process -FilePath (Resolve-Path $Program) -PassThru
$null = $p.Handle
try {
    for ($i = 0; $i -lt 60 -and $p.MainWindowHandle -eq 0; $i++) { Start-Sleep 1; Alive }
    if ($p.MainWindowHandle -eq 0) { throw "No window within a minute" }
    "Window '$($p.MainWindowTitle)' after about $i s"
    Start-Sleep 6; Alive
    Picture "windows-1-start.png"
    $null = [Win.Api]::SetForegroundWindow($p.MainWindowHandle)
    Start-Sleep 1
    [Windows.Forms.SendKeys]::SendWait("correct horse battery{TAB}")
    Start-Sleep 1
    [Windows.Forms.SendKeys]::SendWait("correct horse battery{ENTER}")
    Start-Sleep 6; Alive
    Picture "windows-2-vault.png"
    "Vault made: $(Test-Path (Join-Path $env:RUSTGATE_DATA 'vault.rgvault'))"
    [Windows.Forms.SendKeys]::SendWait("/")
    Start-Sleep 2; Alive
    Picture "windows-3-search.png"
    "Memory: $([math]::Round($p.WorkingSet64 / 1MB)) MB"
} catch {
    try { Picture "windows-failed.png" } catch { }
    throw
} finally {
    if (-not $p.HasExited) { $p.Kill() }
}
