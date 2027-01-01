# Invoked only after explicit confirmation in Shoal. Never retry a cancelled install.
$ErrorActionPreference = 'Stop'
$winget = Join-Path $env:LOCALAPPDATA 'Microsoft\WindowsApps\winget.exe'
$available = $false
if ($env:SHOAL_ASIO_DIRECT -ne '1' -and (Test-Path -LiteralPath $winget)) {
    try {
        & $winget --version | Out-Null
        $available = $LASTEXITCODE -eq 0
    } catch { $available = $false }
}
if ($available) {
    $argsList = 'install -e --source winget --id MichaelTippach.ASIO4ALL --interactive --accept-package-agreements --accept-source-agreements'
    $p = Start-Process -FilePath $winget -ArgumentList $argsList -Wait -PassThru
    if ($p.ExitCode -in @(1223, 1602, 0x800704C7, 0x80004004, 0x8A15010C)) { exit 1223 }
    if ($p.ExitCode -eq 0) { exit 0 }
    exit 1
}

# microsoft/winget-pkgs: manifests/m/MichaelTippach/ASIO4ALL/2.16
$url = 'https://asio4all.org/downloads/ASIO4ALL_2_16.exe'
$expected = 'C6B2F621A53584C581A9F5CE288D6D88562A062E2859DE787C5E5D9453B75C50'
$file = Join-Path ([IO.Path]::GetTempPath()) ([guid]::NewGuid().ToString() + '.exe')
$lock = $null
try {
    Invoke-WebRequest -Uri $url -UseBasicParsing -OutFile $file -TimeoutSec 120
    $lock = [IO.File]::OpenRead($file)
    $signature = Get-AuthenticodeSignature -LiteralPath $file
    if ((Get-FileHash -LiteralPath $file -Algorithm SHA256).Hash -ne $expected -or
        $signature.Status -ne 'Valid' -or
        $signature.SignerCertificate.GetNameInfo([System.Security.Cryptography.X509Certificates.X509NameType]::SimpleName, $false) -ne 'Michael Tippach') { exit 10 }
    $p = Start-Process -FilePath $file -Verb RunAs -PassThru -Wait
    if ($p.ExitCode -in @(1, 1223, 1602)) { exit 1223 }
    if ($p.ExitCode -ne 0) { exit 1 }
} catch {
    if ($_.Exception.NativeErrorCode -eq 1223 -or $_.Exception.InnerException.NativeErrorCode -eq 1223) { exit 1223 }
    exit 1
} finally {
    if ($lock) { $lock.Dispose() }
    Remove-Item -LiteralPath $file -Force -ErrorAction SilentlyContinue
}
exit 0
