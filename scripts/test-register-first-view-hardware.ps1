# F429 ConPTY acceptance. Attach the existing firmware using a fresh fixture
# with absolute paths. Never send a key to make a missing first frame appear.
param(
    [Parameter(Mandatory)][string]$ProjectFixture,
    [string]$Binary = (Join-Path (Split-Path $PSScriptRoot) 'target/debug/debugtui.exe'),
    [string]$ArtifactRoot = (Join-Path (Split-Path $PSScriptRoot) 'artifacts'),
    [ValidateRange(1,20)][int]$Rounds = 1,
    # Additional time after the worker creates the temporary preference file.
    [ValidateRange(0,50)][int]$HoldPreferenceMs = 0,
    [switch]$TraceStages
)
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'test-support/register-first-view.ps1')
. (Join-Path $PSScriptRoot 'test-support/register-search.ps1')
if (-not ('DebugTuiTerminal' -as [type])) {
    Add-Type -Path (Join-Path (Split-Path $PSScriptRoot) 'tests/conpty.cs')
}
$Binary = (Resolve-Path -LiteralPath $Binary).Path
$ProjectFixture = (Resolve-Path -LiteralPath $ProjectFixture).Path
$template = Get-Content -Raw -LiteralPath $ProjectFixture
if ($template -notmatch '(?m)^chip *= *"stm32f429"\s*$' -or
    $template -notmatch '(?m)^on_exit *= *"detach"\s*$' -or
    $template -match '(?m)^\s*(?:\[ui\.register_views|query\s*=)' -or
    $template -notmatch '(?m)^elf *= *"([A-Za-z]:/[^"]+\.elf)"\s*$') {
    throw 'Expected an unfiltered F429 detach fixture with an absolute ELF path'
}
if (!(Test-Path -LiteralPath $Matches[1] -PathType Leaf)) { throw 'Missing fixture ELF' }
$out = Join-Path ([IO.Path]::GetFullPath($ArtifactRoot)) ('register-first-view-' + [guid]::NewGuid().ToString('N'))
$null = New-Item -ItemType Directory -Path $out -Force
$report = [ordered]@{
    binary=$Binary; binary_sha256=(Get-FileHash -LiteralPath $Binary).Hash
    fixture=$ProjectFixture; fixture_sha256=(Get-FileHash -LiteralPath $ProjectFixture).Hash
    rounds=$Rounds; runs=@(); passed=$false
    frequency=[Diagnostics.Stopwatch]::Frequency
    hold_preference_ms=$HoldPreferenceMs; trace_stages=$TraceStages.IsPresent
}
$pref = '(?m)^query *= *"SCB\.CPUID"\s*$'

function Invoke-PreferenceReader {
    # Only touch the unique round copy. Allow reads and writes but deny delete
    # sharing, so ordinary reads still work and atomic replacement is blocked.
    $scale = 1000.0 / $report.frequency
    $elapsed = ([Diagnostics.Stopwatch]::GetTimestamp() - $run.submit_q) * $scale
    if ($elapsed -lt 240) { [Threading.Thread]::Sleep([int](240 - $elapsed)) }
    $reader = [IO.File]::Open($project, 'Open', 'Read', 'ReadWrite')
    try {
        $run.open_q = [Diagnostics.Stopwatch]::GetTimestamp()
        $deadline = $watch.ElapsedMilliseconds + 8000
        do {
            $files = [IO.Directory]::GetFiles($dir, 'debug.debugtui-preferences-*-*.tmp')
            if ($files.Count) { break }
            if ($term.WaitForExit(0) -or $watch.ElapsedMilliseconds -ge $deadline) {
                throw 'Did not observe the temporary preference file while holding the reader'
            }
            [Threading.Thread]::Sleep(1)
        } while ($true)
        $run.temporary_q = [Diagnostics.Stopwatch]::GetTimestamp()
        [Threading.Thread]::Sleep($HoldPreferenceMs)
    } finally {
        $run.closing_q = [Diagnostics.Stopwatch]::GetTimestamp()
        $reader.Dispose()
        $run.closed_q = [Diagnostics.Stopwatch]::GetTimestamp()
        $run.held_ms = [Math]::Round(($run.closed_q - $run.open_q) * $scale, 3)
    }
    if ($files.Count -ne 1 -or [IO.Path]::GetFileName($files[0]) -notmatch '^debug\.debugtui-preferences-(\d+)-\d+\.tmp$') {
        throw 'Ambiguous preference writer in the isolated round'
    }
    $run.writer_pid = [int]$Matches[1]
    $run.submit_to_temp_ms = [Math]::Round(($run.temporary_q - $run.submit_q) * $scale, 3)
    $run.temp_to_close_ms = [Math]::Round(($run.closed_q - $run.temporary_q) * $scale, 3)
}

function Wait-FirstRegisterFrame([string]$Name, [string]$Expected) {
    $deadline = $watch.ElapsedMilliseconds + 30000
    do {
        $screen = $term.Screen()
        if ($screen -match '● STOPPED') {
            $value = Get-FirstRegisterValue -Screen $screen -Phase $Expected
            if ($value) {
                $run[$Name + '_ms'] = $watch.ElapsedMilliseconds
                $screen | Set-Content -LiteralPath "$folder/$Name.txt" -Encoding utf8
                return $value
            }
        }
        if ($term.WaitForExit(0)) { throw "Early exit waiting for $Name in $phase" }
        Start-Sleep -Milliseconds 15
    } while ($watch.ElapsedMilliseconds -lt $deadline)
    throw "Missing $Expected register frame at $Name in $phase"
}

function Invoke-FirstRegisterSession([string]$Phase) {
    if (Get-Process debugtui,openocd,arm-none-eabi-gdb -ErrorAction SilentlyContinue) { throw 'Debugger already active' }
    $folder = Join-Path $dir $Phase
    $null = New-Item -ItemType Directory -Path $folder
    Copy-Item -LiteralPath $project -Destination "$folder/before.toml"
    if (((Get-Content -Raw -LiteralPath $project) -match $pref) -ne ($Phase -eq 'restored')) {
        throw "Unexpected preference before $Phase"
    }
    $run = [ordered]@{round=$round; phase=$Phase; passed=$false}
    $report.runs += $run
    $argsText = '--project "' + $project + '" --log-dir "' + $folder + '\logs"'
    $watch = [Diagnostics.Stopwatch]::StartNew()
    $traceDirectory = if ($TraceStages) { $folder }
    $term = Invoke-RegisterLaunch $traceDirectory {
        [DebugTuiTerminal]::new($Binary, $argsText, $dir, 212, 62)
    }
    try {
        $run.pid = $term.ProcessId
        $run.value = Wait-FirstRegisterFrame 'automatic' $Phase
        # Snapshot this process's log before any input, including focus or zoom.
        $deadline = $watch.ElapsedMilliseconds + 5000
        do {
            $logs = @(Get-ChildItem -LiteralPath "$folder/logs/core-0" -File -Filter '*.log')
            $lines = @(foreach ($file in $logs) { Get-Content -LiteralPath $file.FullName })
            if (Test-FirstRegisterRead -Lines $lines -Value $run.value -Phase $Phase) { break }
            if ($watch.ElapsedMilliseconds -ge $deadline) { throw "Missing $Phase read before input" }
            Start-Sleep -Milliseconds 25
        } while ($true)
        $lines | Set-Content -LiteralPath "$folder/before-input.log" -Encoding utf8
        $run.first_input_ms = $watch.ElapsedMilliseconds
        if ($Phase -eq 'fresh') {
            # Observing the file through a read handle can block the worker's
            # atomic rename on Windows. Poll metadata until it has changed.
            $original = [IO.FileInfo]::new($project)
            $stamp = $original.LastWriteTimeUtc
            $length = $original.Length
            $term.Send(([string][char]27 + '5'))
            $run.submit_q = [Diagnostics.Stopwatch]::GetTimestamp()
            $term.Send(('s' + [char]21 + 'SCB.CPUID' + [char]13))
            if ($HoldPreferenceMs) { Invoke-PreferenceReader }
            $null = Wait-FirstRegisterFrame 'committed' 'restored'
            $deadline = $watch.ElapsedMilliseconds + 8000
            do {
                $now = [IO.FileInfo]::new($project)
                if ($now.Exists -and ($now.LastWriteTimeUtc -ne $stamp -or $now.Length -ne $length)) {
                    $stamp = $now.LastWriteTimeUtc
                    $length = $now.Length
                    $cfg = Get-Content -LiteralPath $project -Raw
                    if ($cfg -match $pref -and $cfg -match '\[ui\.register_views\..*stm32f429\.toml') { break }
                }
                if ($term.Screen() -match 'display settings were not saved|Cannot save register display preferences') {
                    throw 'The UI reported a failed preference save'
                }
                if ($watch.ElapsedMilliseconds -gt $deadline) { throw 'Preference missing before exit' }
                Start-Sleep -Milliseconds 25
            } while ($true)
            $run.saved_ms = $watch.ElapsedMilliseconds
            Copy-Item -LiteralPath $project -Destination "$folder/saved-live.toml"
        }
        $run.quit_q = [Diagnostics.Stopwatch]::GetTimestamp()
        $term.Send([string][char]17)
        if (!$term.WaitForExit(20000) -or $term.ExitCode() -ne 0) { throw "Detach failed in $Phase" }
        if ($term.Transcript() -match 'display settings were not saved|Cannot save register display preferences') {
            throw "Preference error in $Phase transcript"
        }
        if ((Get-FileHash -LiteralPath $project).Hash -ne (Get-FileHash -LiteralPath "$dir/fresh/saved-live.toml").Hash) {
            throw "Live preference changed during $Phase detach or restore"
        }
        if ($Phase -eq 'fresh' -and $TraceStages) {
            $writer = if ($run.writer_pid) { $run.writer_pid } else { $run.pid }
            $events = Import-Csv -LiteralPath "$folder/stages-$writer.csv"
            $uiEvents = if ($writer -ne $run.pid) { Import-Csv -LiteralPath "$folder/stages-$($run.pid).csv" } else { $events }
            $run.trace = Get-FirstRegisterSaveTrace $events $run $report.frequency $uiEvents
        }
        $run.passed = $true
    } finally {
        try {
            if (!$term.WaitForExit(0)) {
                $term.Screen() | Set-Content -LiteralPath "$folder/failure.txt"
                $term.Send([string][char]17)
                $null = $term.WaitForExit(20000)
            }
            $term.Transcript() | Set-Content -LiteralPath "$folder/transcript.txt" -Encoding utf8
        } finally { $term.Dispose() }
    }
}

try {
    for ($round = 1; $round -le $Rounds; $round++) {
        $dir = Join-Path $out "round-$round"
        $null = New-Item -ItemType Directory -Path $dir
        $project = Join-Path $dir 'debug.toml'
        Copy-Item -LiteralPath $ProjectFixture -Destination $project
        Invoke-FirstRegisterSession 'fresh'
        Invoke-FirstRegisterSession 'restored'
    }
    if ((Get-FileHash -LiteralPath $ProjectFixture).Hash -ne $report.fixture_sha256) { throw 'Fixture changed' }
    $report.passed = $true
} catch {
    $report.error = $_.Exception.Message
    throw
} finally {
    $report | ConvertTo-Json -Depth 5 | Set-Content -LiteralPath "$out/report.json" -Encoding utf8
    Write-Output "FIRST VIEW passed=$($report.passed) $out"
}
