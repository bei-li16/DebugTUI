param(
    [string]$Binary = "$PSScriptRoot\..\target\debug\debugtui.exe",
    [string]$Output = "$PSScriptRoot\..\artifacts\runtime-baseline.json",
    [ValidateRange(5, 120)][int]$DemoSeconds = 15,
    [ValidateRange(1, 20)][int]$ReplayRepetitions = 3
)
# F-16R runtime resource baseline. Measures two scenarios:
#  1) demo snapshot render: wall time + peak memory of --snapshot (deterministic
#     workload, single process, no GDB);
#  2) headless JSONL replay: CPU time of a scripted session against the mock
#     GDB fixture (exercises the full session worker).
# This script never touches hardware; it only starts the local binary and
# tests/mock-gdb.cjs (node). Results are the comparison basis for every
# F-16R optimization claim ("improved X%" must cite this output).
$ErrorActionPreference = 'Stop'
$projectRoot = Split-Path $PSScriptRoot
$binary = (Resolve-Path $Binary).Path
if (-not (Test-Path $binary)) { throw "Binary not found: $binary" }
$binaryHash = (Get-FileHash -LiteralPath $binary -Algorithm SHA256).Hash.ToLowerInvariant()
$transcript = Join-Path ([IO.Path]::GetTempPath()) ("debugtui-baseline-" + [Guid]::NewGuid().ToString('N') + '.mi.txt')

# --- Scenario 1: snapshot render (peak working set via job object sample) ---
$snapshot = Join-Path ([IO.Path]::GetTempPath()) ("debugtui-baseline-" + [Guid]::NewGuid().ToString('N') + '.txt')
$render = [ordered]@{}
for ($attempt = 1; $attempt -le 3; $attempt++) {
    $sw = [Diagnostics.Stopwatch]::StartNew()
    $proc = Start-Process -FilePath $binary -ArgumentList @('--snapshot', $snapshot) -PassThru -WindowStyle Hidden
    $peakWs = 0L
    while (-not $proc.HasExited) {
        $proc.Refresh()
        if ($proc.WorkingSet64 -gt $peakWs) { $peakWs = $proc.WorkingSet64 }
        Start-Sleep -Milliseconds 5
    }
    $proc.Refresh()
    if ($proc.WorkingSet64 -gt $peakWs) { $peakWs = $proc.WorkingSet64 }
    $sw.Stop()
    $render["run_$attempt"] = [ordered]@{
        wall_ms = [math]::Round($sw.Elapsed.TotalMilliseconds, 1)
        peak_working_set_bytes = $peakWs
    }
    if ($proc.ExitCode -ne 0) { throw "--snapshot exited $($proc.ExitCode)" }
}

# --- Scenario 2: headless replay against mock GDB (CPU time of the TUI process) ---
$project = Join-Path ([IO.Path]::GetTempPath()) ("debugtui-baseline-" + [Guid]::NewGuid().ToString('N') + '.toml')
$gdb = (Get-Command node).Source
$mock = Join-Path $projectRoot 'tests\mock-gdb.cjs'
$script = Join-Path ([IO.Path]::GetTempPath()) ("debugtui-baseline-" + [Guid]::NewGuid().ToString('N') + '.jsonl')
Set-Content -LiteralPath $project -Encoding utf8 -Value @"
version=2
watch=[]
[gdb]
executable='$($gdb.Replace('\','/'))'
args=["$($mock.Replace('\','/'))"]
[gdb.env]
DEBUGTUI_TEST_REGISTERS='["pc","sp"]'
DEBUGTUI_TEST_TRANSCRIPT='$($transcript.Replace('\','/'))'
[target]
mode='remote'
endpoint='localhost:1234'
[actions]
download=['load']
[session]
on_exit='detach'
"@
# Repeat connect/refresh/breakpoint/download/quit a few times per replay so the
# worker does measurable work; includes the F-01 download progress path.
$lines = @()
$lines += '{"id":10,"method":"connect"}'
$lines += '{"id":101,"method":"status"}'
$lines += '{"id":102,"method":"refresh"}'
$lines += '{"id":104,"method":"download"}'
$lines += '{"id":105,"method":"disconnect"}'
$lines += '{"id":106,"method":"connect"}'
$lines += '{"id":107,"method":"status"}'
$lines += '{"id":108,"method":"refresh"}'
$lines += '{"id":109,"method":"quit"}'
Set-Content -LiteralPath $script -Encoding utf8 -Value ($lines -join "`n")
$replays = [ordered]@{}
for ($attempt = 1; $attempt -le $ReplayRepetitions; $attempt++) {
    $sw = [Diagnostics.Stopwatch]::StartNew()
    $proc = Start-Process -FilePath $binary -ArgumentList @('--project', $project, '--script', $script) -PassThru -WindowStyle Hidden -RedirectStandardOutput ($env:TEMP + "\debugtui-baseline-out-$attempt.txt") -RedirectStandardError ($env:TEMP + "\debugtui-baseline-err-$attempt.txt")
    $peakWs = 0L; $cpuSample = $null
    while (-not $proc.HasExited) {
        $proc.Refresh()
        if ($proc.WorkingSet64 -gt $peakWs) { $peakWs = $proc.WorkingSet64 }
        $cpuSample = $proc.TotalProcessorTime
        Start-Sleep -Milliseconds 10
    }
    $proc.Refresh()
    $sw.Stop()
    if ($proc.ExitCode -ne 0) {
        throw "headless replay exited $($proc.ExitCode): " + (Get-Content ($env:TEMP + "\debugtui-baseline-err-$attempt.txt") -Raw)
    }
    $replays["run_$attempt"] = [ordered]@{
        wall_ms = [math]::Round($sw.Elapsed.TotalMilliseconds, 1)
        cpu_seconds = [math]::Round($cpuSample.TotalSeconds, 3)
        peak_working_set_bytes = $peakWs
    }
}

$report = [ordered]@{
    schema = 'debugtui-runtime-baseline-1'
    purpose = 'F-16R optimization comparison basis'
    timestamp_utc = [DateTime]::UtcNow.ToString('o')
    board_tests_executed = $false
    machine_note = 'single-user Windows workstation; numbers are machine-relative, compare runs of the same machine only'
    binary = $binary
    binary_sha256 = $binaryHash
    os_version = [Environment]::OSVersion.VersionString
    snapshot_render = $render
    headless_replay = $replays
}
New-Item -ItemType Directory -Path (Split-Path $Output) -Force | Out-Null
$report | ConvertTo-Json -Depth 6 | Set-Content -LiteralPath $Output -Encoding utf8
Remove-Item -LiteralPath $snapshot, $project, $script, $transcript -ErrorAction SilentlyContinue
for ($attempt = 1; $attempt -le $ReplayRepetitions; $attempt++) {
    Remove-Item -LiteralPath ($env:TEMP + "\debugtui-baseline-out-$attempt.txt"), ($env:TEMP + "\debugtui-baseline-err-$attempt.txt") -ErrorAction SilentlyContinue
}
$summary = [pscustomobject]@{
    output = $Output
    snapshot_render_wall_ms = ($render.Values | ForEach-Object { $_.wall_ms }) -join '/'
    replay_cpu_seconds = ($replays.Values | ForEach-Object { $_.cpu_seconds }) -join '/'
    replay_peak_ws_mib = (($replays.Values | ForEach-Object { [math]::Round($_.peak_working_set_bytes / 1MB, 1) }) -join '/')
}
$summary | ConvertTo-Json
