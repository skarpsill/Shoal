# Run from an x64 Developer PowerShell with Inno Setup 6.3+ installed.
[CmdletBinding(DefaultParameterSetName = 'Standard')]
param(
    [Parameter(ParameterSetName = 'ASIO', Mandatory = $true)][switch]$Asio,
    [Parameter(ParameterSetName = 'Standard')][switch]$SkipAsio,
    [switch]$Sign
)
Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

function Assert-ExitCode([string]$Tool) {
    if ($LASTEXITCODE -ne 0) { throw "$Tool exited with code $LASTEXITCODE" }
}

function Set-ShoalSignature([string]$File) {
    & signtool.exe sign /s My /sha1 $env:SHOAL_CERT_THUMBPRINT /fd SHA256 /tr $env:SHOAL_TIMESTAMP_URL /td SHA256 $File
    Assert-ExitCode 'signtool sign'
    & signtool.exe verify /pa /v $File
    Assert-ExitCode 'signtool verify'
}

Push-Location (Join-Path $PSScriptRoot '../..')
try {
    $null = Get-Command dumpbin.exe
    $compiler = Get-Command ISCC.exe -ErrorAction SilentlyContinue
    $iscc = if ($compiler) { $compiler.Source } else {
        Join-Path ${env:ProgramFiles(x86)} 'Inno Setup 6\ISCC.exe'
    }
    if (!(Test-Path -LiteralPath $iscc -PathType Leaf)) { throw 'Install Inno Setup 6.3+ or add ISCC.exe to PATH.' }
    if ($Sign) {
        $null = Get-Command signtool.exe
        if ($env:SHOAL_CERT_THUMBPRINT -notmatch '^[a-fA-F0-9]{40}$' -or
            $env:SHOAL_TIMESTAMP_URL -notmatch '^https?://\S+$') {
            throw 'Set SHOAL_CERT_THUMBPRINT and SHOAL_TIMESTAMP_URL in the protected signing environment.'
        }
    }
    $target = 'x86_64-pc-windows-msvc'
    $buildArgs = @('build', '--release', '--locked', '--target', $target)
    $flavor = 'wasapi'
    if ($Asio) {
        if (!$env:CPAL_ASIO_DIR -or !(Test-Path -LiteralPath "$env:CPAL_ASIO_DIR\common\asio.h") -or
            !(Test-Path -LiteralPath "$env:CPAL_ASIO_DIR\host\pc") -or !$env:LIBCLANG_PATH -or
            !(Test-Path -LiteralPath "$env:LIBCLANG_PATH\libclang.dll")) {
            throw 'Check CPAL_ASIO_DIR and LIBCLANG_PATH before building with -Asio.'
        }
        & (Join-Path $PSScriptRoot "asio-env.ps1")
        $buildArgs += @('--features', 'asio')
        $flavor = 'asio'
    }
    $metadata = & cargo metadata --locked --no-deps --format-version 1
    Assert-ExitCode 'cargo metadata'
    $project = $metadata | ConvertFrom-Json
    $baseVersion = ($project.packages | Where-Object name -eq 'shoal').version
    if ($baseVersion -notmatch '^(\d+\.\d+\.\d+)(?:-beta\.(\d+))?$') { throw "Unsupported version: $baseVersion" }
    $packageVersionScript = Join-Path (Split-Path -Parent $PSScriptRoot) 'package-version.ps1'
    $version = (& $packageVersionScript).Trim()
    if ($version -notmatch '^(\d+\.\d+\.\d+)$') { throw "Unsupported package version: $version" }
    $numericVersion = $baseVersion
    $displayVersion = $baseVersion
    if ($baseVersion.StartsWith('0.')) { $displayVersion += 'b' }
    # Link the CRT statically so the installer does not require a separate
    # Microsoft Visual C++ Redistributable x64 installation.
    $env:RUSTFLAGS = (@($env:RUSTFLAGS, '-C target-feature=+crt-static') |
        Where-Object { $_ }) -join ' '
    & cargo @buildArgs
    Assert-ExitCode 'cargo build'

    # Sign a copy, keeping Cargo's cached executable untouched.
    $mode = if ($Sign) { 'signed' } else { 'unsigned' }
    $name = "Shoal-$version-windows-x64-$flavor-$mode"
    $dir = Join-Path $project.target_directory "packages\$name"
    New-Item -ItemType Directory -Force -Path $dir | Out-Null
    $exe = Join-Path $dir 'shoal.exe'
    $setup = Join-Path $dir "$name.exe"
    Copy-Item -LiteralPath (Join-Path $project.target_directory "$target\release\shoal.exe") -Destination $exe -Force
    $info = (Get-Item -LiteralPath $exe).VersionInfo
    if ($info.ProductName -ne 'Shoal' -or $info.ProductVersion -ne $baseVersion -or $info.FileVersion -ne $baseVersion) {
        throw 'Missing or inconsistent version resources in shoal.exe'
    }
    $deps = & dumpbin.exe /nologo /dependents $exe
    Assert-ExitCode 'dumpbin'
    $deps | Set-Content (Join-Path $dir 'dependencies.txt') -Encoding UTF8
    if ($deps -match '(VCRUNTIME|MSVCP)\d+.*\.dll') {
        Write-Warning 'Requires Microsoft Visual C++ Redistributable x64. It is not bundled.'
    }
    if ($Sign) { Set-ShoalSignature $exe }
    $defines = @()
    if ($Asio) { $defines += '/DAsioEnabled' }
    & $iscc @defines "/DAppVersion=$displayVersion" "/DNumericVersion=$numericVersion" "/DStageDir=$dir" "/DSetupName=$name" (Join-Path $PSScriptRoot 'shoal.iss')
    Assert-ExitCode 'Inno Setup'
    if ($Sign) { Set-ShoalSignature $setup }

    $hashes = foreach ($file in @($exe, $setup)) {
        $hash = Get-FileHash -LiteralPath $file -Algorithm SHA256
        '{0}  {1}' -f $hash.Hash.ToLowerInvariant(), (Split-Path $file -Leaf)
    }
    $hashes | Set-Content (Join-Path $dir 'SHA256SUMS') -Encoding ASCII
    Write-Host "Artifacts: $dir"
    $hashes
} finally {
    Pop-Location
}
