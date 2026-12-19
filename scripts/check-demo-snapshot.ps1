param([string]$Snapshot = "$PSScriptRoot\..\tests\demo-snapshot.txt")
# F-00: keep the entire original frame, including alignment. Check the live
# version separately rather than treating every change in the title as cosmetic.
$ErrorActionPreference = 'Stop'
$projectRoot = Split-Path $PSScriptRoot
if (Test-Path "$projectRoot\.dev\cargo\bin\cargo.exe") {
    $env:CARGO_HOME = "$projectRoot\.dev\cargo"
    $env:RUSTUP_HOME = "$projectRoot\.dev\rustup"
    $env:PATH = "$env:CARGO_HOME\bin;$env:PATH"
}
function Get-FrameHash([string[]]$Lines) {
    # Reproduce the original Windows Set-Content UTF-8/CRLF fingerprint in memory.
    # Only the clock at the start of a demo log entry varies between runs.
    $masked = $Lines -creplace '^ \[(?:[01]\d|2[0-3]):[0-5]\d:[0-5]\d\.\d{3}\](?= \[demo\] )', ' [time]'
    $bytes = [Text.Encoding]::UTF8.GetBytes(($masked -join "`r`n") + "`r`n")
    [Convert]::ToHexString([Security.Cryptography.SHA256]::HashData($bytes)).ToLowerInvariant()
}
$baseline = [IO.File]::ReadAllLines((Resolve-Path -LiteralPath $Snapshot).Path)
if (!$baseline.Length -or $baseline[0] -cnotmatch '^ ◈ DebugTUI v(\d+\.\d+\.\d+)  /  PREVIEW ') {
    throw 'Missing or unrecognized baseline title; review the reference frame manually.'
}
$referenceVersion = $Matches[1]
$version = (Get-Content -LiteralPath "$projectRoot\package.json" -Raw | ConvertFrom-Json).version
$prefix = " ◈ DebugTUI v$version  /  PREVIEW "
$actual = Join-Path ([IO.Path]::GetTempPath()) ('debugtui-snapshot-' + [Guid]::NewGuid().ToString('N') + '.txt')
Push-Location $projectRoot
try {
    # Cargo's incremental check prevents testing a stale binary left by an earlier run.
    & cargo run --locked --offline --bin debugtui -- --snapshot $actual
    if ($LASTEXITCODE -ne 0) { throw "cargo run --snapshot exited $LASTEXITCODE" }
    $frame = [IO.File]::ReadAllLines($actual)
    if (!$frame.Length -or !$frame[0].StartsWith($prefix, [StringComparison]::Ordinal)) {
        throw "Snapshot title does not match package version $version"
    }
    $versionedHash = Get-FrameHash $frame
    # Keep the position of the right-aligned status even as version length changes.
    $referencePrefix = " ◈ DebugTUI v$referenceVersion  /  PREVIEW "
    $status = $frame[0].Substring($prefix.Length).TrimStart(' ')
    $remaining = $frame[0].Length - $referencePrefix.Length
    if ($remaining -lt $status.Length) { throw 'Snapshot drift: version overlaps status' }
    $frame[0] = $referencePrefix + $status.PadLeft($remaining)
    $hash = Get-FrameHash $frame
    $expected = Get-FrameHash $baseline
    if ($hash -ne $expected) {
        throw "Snapshot drift: expected $expected, got $hash. Explain the change or update the baseline deliberately."
    }
    [pscustomobject]@{ snapshot = $Snapshot; version = $version; versioned_sha256 = $versionedHash; normalized_sha256 = $hash; result = 'match' } | ConvertTo-Json
} finally {
    Remove-Item -LiteralPath $actual -ErrorAction SilentlyContinue
    Pop-Location
}
