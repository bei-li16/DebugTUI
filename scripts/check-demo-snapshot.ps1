param([string]$Snapshot = "$PSScriptRoot\..\tests\demo-snapshot.txt")
# F-00 compatibility gate: regenerate the --demo snapshot and compare it
# against the recorded baseline after masking the wall-clock timestamp column
# in log lines (the demo view stamps log entries with the current time, so raw
# bytes are intentionally nondeterministic). Any drift must be explained by the
# change that introduced it. This script never starts GDB or touches hardware.
$ErrorActionPreference = 'Stop'
$projectRoot = Split-Path $PSScriptRoot
if (Test-Path "$projectRoot\.dev\cargo\bin\cargo.exe") {
    $env:CARGO_HOME = "$projectRoot\.dev\cargo"
    $env:RUSTUP_HOME = "$projectRoot\.dev\rustup"
    $env:PATH = "$env:CARGO_HOME\bin;$env:PATH"
}
function Normalize-Snapshot([string]$Path) {
    # Mask HH:MM:SS.mmm timestamps inside bracketed log prefixes.
    (Get-Content -LiteralPath $Path) -replace '\[\d{2}:\d{2}:\d{2}\.\d{3}\]', '[time]' | Set-Content -LiteralPath "$Path.normalized"
    (Get-FileHash -LiteralPath "$Path.normalized" -Algorithm SHA256).Hash.ToLowerInvariant()
}
Push-Location $projectRoot
try {
    $binary = "$projectRoot\target\debug\debugtui.exe"
    if (-not (Test-Path $binary)) {
        & cargo @('build', '--locked', '--offline')
        if ($LASTEXITCODE -ne 0) { throw "cargo build exited $LASTEXITCODE" }
    }
    $actual = Join-Path ([IO.Path]::GetTempPath()) ("debugtui-snapshot-" + [Guid]::NewGuid().ToString('N') + ".txt")
    & $binary --snapshot $actual
    if ($LASTEXITCODE -ne 0) { throw "debugtui --snapshot exited $LASTEXITCODE" }
    $hash = Normalize-Snapshot $actual
    if (-not (Test-Path $Snapshot)) {
        Copy-Item -LiteralPath $actual -Destination $Snapshot
        throw "Baseline snapshot missing; recorded $Snapshot with normalized hash $hash. Re-run to verify stability."
    }
    $expected = Normalize-Snapshot $Snapshot
    if ($hash -ne $expected) {
        throw "Snapshot drift: expected $expected, got $hash. Explain the change or update the baseline deliberately."
    }
    [pscustomobject]@{ snapshot = $Snapshot; normalized_sha256 = $hash; result = 'match' } | ConvertTo-Json
} finally {
    if (Test-Path variable:actual) {
        Remove-Item -LiteralPath $actual, "$actual.normalized" -ErrorAction SilentlyContinue
    }
    if (Test-Path "$Snapshot.normalized") { Remove-Item -LiteralPath "$Snapshot.normalized" -ErrorAction SilentlyContinue }
    Pop-Location
}
