Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

if ($env:SHOAL_PACKAGE_VERSION) {
    if ($env:SHOAL_PACKAGE_VERSION -notmatch '^[0-9]+\.[0-9]+\.[0-9]+$') {
        throw "Invalid SHOAL_PACKAGE_VERSION: $env:SHOAL_PACKAGE_VERSION"
    }
    Write-Output $env:SHOAL_PACKAGE_VERSION
    exit 0
}

$root = (Resolve-Path (Join-Path $PSScriptRoot '..')).Path
$cargoVersion = (Get-Content -LiteralPath (Join-Path $root 'Cargo.toml') |
    Where-Object { $_ -match '^version = ".*"$' } |
    Select-Object -First 1) -replace '^version = "|"$', ''
$base = ($cargoVersion -split '-')[0]
$parts = $base.Split('.')
$series = "$($parts[0]).$($parts[1])"

if ($env:GITHUB_REF_TYPE -eq 'tag' -and $env:GITHUB_REF_NAME -match '^v(\d+\.\d+\.\d+)$') {
    $tagVersion = $Matches[1]
    if (-not $tagVersion.StartsWith("$series.")) {
        throw "Tag $($env:GITHUB_REF_NAME) does not match Cargo.toml series $series"
    }
    Write-Output $tagVersion
    exit 0
}

if ($env:SHOAL_BUILD_NUMBER) {
    if ($env:SHOAL_BUILD_NUMBER -notmatch '^[1-9][0-9]*$') {
        throw "Invalid SHOAL_BUILD_NUMBER: $env:SHOAL_BUILD_NUMBER"
    }
    $n = [int]$env:SHOAL_BUILD_NUMBER
} else {
    $counter = if ($env:SHOAL_PACKAGE_COUNTER) { $env:SHOAL_PACKAGE_COUNTER } else { Join-Path $root '.package-build-number' }
    $savedSeries = ''
    $n = 0
    if (Test-Path -LiteralPath $counter) {
        $line = Get-Content -LiteralPath $counter -ErrorAction SilentlyContinue | Select-Object -First 1
        if ($line -and $line -match '^(\d+\.\d+) (\d+)$') {
            $savedSeries = $Matches[1]
            $n = [int]$Matches[2]
        }
    }
    if ($savedSeries -ne $series) { $n = 0 }
    $n++
    Set-Content -LiteralPath $counter -Value "$series $n" -Encoding ASCII
}

Write-Output "$series.$n"
