Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
$root = (Resolve-Path (Join-Path $PSScriptRoot '..')).Path
$version = (Get-Content -LiteralPath (Join-Path $root 'Cargo.toml') |
    Where-Object { $_ -match '^version = ".*"$' } |
    Select-Object -First 1) -replace '^version = "|"$', ''
if ($version -notmatch '^\d+\.\d+\.\d+$') { throw "Invalid package version: $version" }
$display = $version
if ($version.StartsWith('0.')) { $display += 'b' }
if ($env:GITHUB_REF_TYPE -eq 'tag' -and $env:GITHUB_REF_NAME -cne "v$display") {
    throw "Expected tag v$display"
}
Write-Output $version
