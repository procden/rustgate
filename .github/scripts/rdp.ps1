# Lets this machine be used over Remote Desktop by two accounts made for the tests, and runs them.
param([Parameter(Mandatory)][string]$Test, [Parameter(Mandatory)][string]$Helper, [string]$Out = "report")
$ErrorActionPreference = "Stop"
$password = "Rg-" + [Guid]::NewGuid().ToString("N") + "!"
function Set-Value($path, $name, $value) { if (-not (Test-Path $path)) { New-Item -Force $path | Out-Null }; Set-ItemProperty $path $name $value -Type DWord }
Set-Value "HKLM:\System\CurrentControlSet\Control\Terminal Server" fDenyTSConnections 0
# No questions at the first sign-in, and no Server Manager in front.
Set-Value "HKLM:\SOFTWARE\Policies\Microsoft\Windows\OOBE" DisablePrivacyExperience 1
Set-Value "HKLM:\SOFTWARE\Microsoft\ServerManager" DoNotOpenServerManagerAtLogon 1
Set-Value "HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\Policies\System" EnableFirstLogonAnimation 0
foreach ($name in "rgone", "rgtwo") {
    New-LocalUser $name -Password (ConvertTo-SecureString $password -AsPlainText -Force) -PasswordNeverExpires | Out-Null
    Add-LocalGroupMember -SID S-1-5-32-544 -Member $name
    Add-LocalGroupMember -SID S-1-5-32-555 -Member $name
}
Start-Service TermService
New-Item -ItemType Directory -Force C:\rgtest\from, C:\rgtest\to, $Out | Out-Null
$data = New-Object byte[] 30000000
(New-Object Random 7).NextBytes($data)
[IO.File]::WriteAllBytes("C:\rgtest\from\big file.bin", $data)
Set-Content C:\rgtest\from\small.txt "hello"
icacls C:\rgtest /grant "*S-1-1-0:(OI)(CI)F" /T | Out-Null
for ($i = 0; $i -lt 30 -and -not (Test-NetConnection 127.0.0.1 -Port 3389 -InformationLevel Quiet -WarningAction SilentlyContinue); $i++) { Start-Sleep 1 }
$env:RUSTGATE_RDP_PASSWORD = $password
$env:RUSTGATE_HELPER = (Resolve-Path $Helper).Path
$env:RUSTGATE_PICTURES = (Resolve-Path $Out).Path
& $Test --ignored --nocapture --test-threads 1
$code = $LASTEXITCODE
Get-ChildItem -Recurse C:\rgtest | Select-Object FullName, Length | Format-Table -AutoSize | Out-String -Width 200
Get-ChildItem -Recurse -Force C:\Users\rg*\AppData\Local\RustGate -ErrorAction SilentlyContinue | Select-Object FullName, Length | Format-Table -AutoSize | Out-String -Width 200
Get-ChildItem C:\Users\rg*\AppData\Local\RustGate\log.txt -ErrorAction SilentlyContinue | ForEach-Object { $_.FullName; Get-Content $_ }
exit $code
