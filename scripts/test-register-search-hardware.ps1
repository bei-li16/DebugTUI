# Physical-board ConPTY regression. Supply an isolated project fixture with
# absolute ELF/source/tool paths; UI preferences are saved only in run copies.
# Attaches existing firmware, reads registers, then follows its on_exit policy.
# Does not build, flash, reset, or write system registers.
param(
    [Parameter(Mandatory)][string]$ProjectFixture,
    [string]$Binary = (Join-Path (Split-Path $PSScriptRoot) 'target/debug/debugtui.exe'),
    [string]$WorkingDirectory,
    [string]$ArtifactRoot = (Join-Path (Split-Path $PSScriptRoot) 'artifacts'),
    [ValidateRange(1,20)][int]$Rounds = 5,
    [ValidateRange(1,1000)][int]$PollMilliseconds = 10,
    [ValidateRange(0,[long]::MaxValue)][long]$ProcessorAffinity = 0,
    [ValidateRange(0,[long]::MaxValue)][long]$DriverProcessorAffinity = 0,
    [switch]$DirectFirstRead,
    [switch]$EventDrivenFind,
    [switch]$TraceStages,
    [ValidateRange(0,10)][int]$ContentionThreadsPerCore = 0,
    [ValidateRange(0,10)][int]$ExtraBurstTriplets = 0
)
$ErrorActionPreference = 'Stop'
$repo = Split-Path $PSScriptRoot
. (Join-Path $PSScriptRoot 'test-support/register-search.ps1')
$bursts = @(Get-RegisterSearchBursts $ExtraBurstTriplets)
$Binary = (Resolve-Path -LiteralPath $Binary).Path
$ProjectFixture = (Resolve-Path -LiteralPath $ProjectFixture).Path
$ArtifactRoot = [IO.Path]::GetFullPath($ArtifactRoot)
if (-not $WorkingDirectory) { $WorkingDirectory = Split-Path $ProjectFixture }
$WorkingDirectory = (Resolve-Path -LiteralPath $WorkingDirectory).Path
$fixtureHash = (Get-FileHash -LiteralPath $ProjectFixture).Hash
$out = Join-Path $ArtifactRoot ('register-search-hardware-' + (Get-Date -Format yyyyMMdd-HHmmss) + '-' + [guid]::NewGuid().ToString('N').Substring(0,8))
New-Item -ItemType Directory -Path $out -Force | Out-Null
Add-Type -Path (Join-Path $repo 'tests/conpty.cs')
if ($ContentionThreadsPerCore) {
    if ([Numerics.BitOperations]::PopCount([uint64]$ProcessorAffinity) -ne 2 -or
        !$DriverProcessorAffinity -or ($DriverProcessorAffinity -band $ProcessorAffinity)) {
        throw 'Select exactly two debugger CPUs and a separate driver affinity for contention'
    }
    Add-Type -Path (Join-Path $repo 'tests/search-contention.cs')
}
$terminal = $null
$esc = [char]27
$cases = [Collections.Generic.List[object]]::new()
$exits = [Collections.Generic.List[object]]::new()
$processes = [Collections.Generic.List[object]]::new()
$failure = $null
$roundDirectory = $out
function Wait-Screen([string]$Pattern, [int]$Seconds = 10) {
    $deadline = [DateTime]::UtcNow.AddSeconds($Seconds)
    do {
        $screen = $terminal.Screen()
        if ($screen -match $Pattern) { return $screen }
        Start-Sleep -Milliseconds $PollMilliseconds
    } while ([DateTime]::UtcNow -lt $deadline)
    $screen | Set-Content -LiteralPath (Join-Path $roundDirectory 'failure-screen.txt') -Encoding utf8
    throw "Timed out waiting for '$Pattern'"
}
function Search-Keys([string]$Name) {
    # No wait between Ctrl+U, the filter, Enter and Home. This used to queue
    # register_preferences + registers_read and strand the latter indefinitely.
    return 's' + [char]21 + $Name + "`r${esc}[H"
}
function Invoke-RegisterSearch([string]$Name, [string]$Id, [string]$Kind, [string]$Keys) {
    $separate = !$Keys
    $terminal.Watch([regex]'Find:', (Get-RegisterResultPattern $Name))
    try {
        $start = [Diagnostics.Stopwatch]::GetTimestamp()
        if ($separate) {
            $terminal.Send('s')
            if ($EventDrivenFind) {
                if (!$terminal.WaitForFind($start, 10000)) {
                    $terminal.Screen() | Set-Content -LiteralPath (Join-Path $roundDirectory 'failure-screen.txt') -Encoding utf8
                    throw "No current Find prompt after opening $Id"
                }
            } else {
                $null = Wait-Screen 'Find:'
            }
            $sent = [Diagnostics.Stopwatch]::GetTimestamp()
            $terminal.Send([string][char]21)
            $terminal.Send($Name)
            $terminal.Send("`r")
            $terminal.Send("${esc}[H")
        } else {
            $sent = $start
            $terminal.Send($Keys)
        }
        $sentEnd = [Diagnostics.Stopwatch]::GetTimestamp()
        $deadline = $sentEnd + 10 * [Diagnostics.Stopwatch]::Frequency
        do {
            $frame = $terminal.ReadWatch()
            $seen = [Diagnostics.Stopwatch]::GetTimestamp()
            if ($frame.ReadyAt) { break }
            Start-Sleep -Milliseconds $PollMilliseconds
        } while ($seen -lt $deadline)
        if (!$frame.ReadyAt) {
            $terminal.Screen() | Set-Content -LiteralPath (Join-Path $roundDirectory 'failure-screen.txt') -Encoding utf8
            throw "No committed register value for $Name"
        }
    } finally {
        $terminal.EndWatch()
    }
    if ($Name -eq 'SCB.CPUID' -and $frame.Value -ne '0x410fc241') { throw "Unexpected F429 CPUID: $($frame.Value)" }
    $frame.Screen | Set-Content -LiteralPath (Join-Path $roundDirectory "$Id.txt") -Encoding utf8
    $saved = [Diagnostics.Stopwatch]::GetTimestamp()
    $sample = [ordered]@{
        round=$round;id=$Id;kind=$Kind;register=$Name;value=$frame.Value;status='passed'
        start=$start;find=$frame.OpenedAt;sent=$sent;sent_end=$sentEnd;finish=$frame.ReadyAt;seen=$seen;saved=$saved
        frequency=[Diagnostics.Stopwatch]::Frequency;pid=$terminal.ProcessId;separate=$separate
    }
    if ($TraceStages) {
        $sample.received = $frame.ReceivedAt
        $sample.decoded = $frame.DecodedAt
        if ($separate) {
            $sample.find_received = $frame.FindReceivedAt
            $sample.find_decoded = $frame.FindDecodedAt
        }
    }
    $cases.Add((Get-RegisterTiming $sample))
}
try {
    for ($round=1; $round -le $Rounds; $round++) {
        $roundDirectory = Join-Path $out "round-$round"
        New-Item -ItemType Directory -Path $roundDirectory -Force | Out-Null
        $project = Join-Path $roundDirectory 'debug.toml'
        Copy-Item -LiteralPath $ProjectFixture -Destination $project
        try {
            $logDir = Join-Path $roundDirectory 'debug-logs'
            $traceDirectory = if ($TraceStages) { $roundDirectory }
            $terminal = Invoke-RegisterLaunch $traceDirectory {
                [DebugTuiTerminal]::new($Binary, "--project `"$project`" --log-dir `"$logDir`"", $WorkingDirectory, 120, 36,
                    $DriverProcessorAffinity, $TraceStages.IsPresent)
            }
            $null = Wait-Screen 'STOPPED' 30
            # Startup settling is identical in baseline and fixed runs. Filter
            # input below has no delay; each round uses a new sample cache.
            Start-Sleep -Milliseconds 1500
            $terminal.Send("${esc}5")
            Start-Sleep -Milliseconds 150
            $terminal.Send('z')
            Start-Sleep -Milliseconds 150
            # First observe an actual completed read: the idle marker alone can
            # still describe the frame before visible-register loading starts.
            # Probe is deliberately disabled while that initial read is pending.
            $terminal.Send((Search-Keys 'SCB.CPUID'))
            $warm = Wait-Screen (Get-RegisterResultPattern 'SCB.CPUID')
            if ($warm -notmatch 'SCB\.CPUID += +0x410fc241\b') { throw 'Unexpected warm-up CPUID' }
            $null = Wait-Screen '● STOPPED' 15
            $terminal.Send(":register-probe`r")
            $probe = Wait-Screen 'Capability probe:.*facts' 15
            $probe | Set-Content -LiteralPath (Join-Path $roundDirectory 'probe.txt') -Encoding utf8
            $terminal.Send("${esc}5")
            Start-Sleep -Milliseconds 150
            # Pin only this debugger after its services are running. Sample
            # the actual child class once, outside the timed query interval.
            $client = [Diagnostics.Process]::GetProcessById($terminal.ProcessId)
            try {
                if ($ProcessorAffinity) {
                    if ($client.MainModule.FileName -ne $Binary) { throw 'Unexpected ConPTY process' }
                    $client.ProcessorAffinity = [IntPtr]$ProcessorAffinity
                    if ($client.ProcessorAffinity.ToInt64() -ne $ProcessorAffinity) { throw 'Affinity was not applied' }
                }
                $processes.Add([ordered]@{round=$round;pid=$client.Id;priority_class=$client.PriorityClass.ToString()})
            } finally { $client.Dispose() }
            Invoke-RegisterDriver $DriverProcessorAffinity {
                $load = $null
                try {
                    if ($ContentionThreadsPerCore) {
                        $load = [SearchContention]::new($ProcessorAffinity, $ContentionThreadsPerCore,
                            (Join-Path $roundDirectory 'contention.csv'))
                    }
                    # CPUID is already on screen after warm-up. Put it last and keep it
                    # out of cold-read percentiles. Never search the previous row twice.
                    $names = 'NVIC.ISER0','SysTick.LOAD','SCB.ICSR','NVIC.ISPR0','SysTick.VAL','SCB.CPACR','NVIC.IPR90','SysTick.CALIB','SCB.CPUID'
                    foreach ($group in 'search','repeat','packet') {
                        $index = 0
                        foreach ($name in $names) {
                            $kind = $group
                            if ($group -eq 'search') { $kind = if ($name -eq 'SCB.CPUID') { 'preheated' } else { 'cold' } }
                            $keys = if ($group -eq 'packet' -or ($group -eq 'search' -and $DirectFirstRead)) { Search-Keys $name }
                            Invoke-RegisterSearch $name ($group + '-' + (++$index)) $kind $keys
                        }
                    }
                    $index = 0
                    foreach ($burst in $bursts) {
                        $keys = ($burst | ForEach-Object { Search-Keys $_ }) -join ''
                        Invoke-RegisterSearch $burst[-1] ('burst-' + (++$index)) 'burst' $keys
                    }
                } finally {
                    if ($load) { $load.Dispose() }
                }
                $samples = @($cases | Where-Object { $_.round -eq $round })
                if ($samples.Count -ne (30 + 3 * $ExtraBurstTriplets)) { throw 'Incomplete search round' }
                if ($ContentionThreadsPerCore) {
                    $workers = @(Import-Csv -LiteralPath (Join-Path $roundDirectory 'contention.csv'))
                    if ($workers.Count -ne 2 * $ContentionThreadsPerCore -or
                        @($workers | Where-Object {
                            [long]$_.begin -gt $samples[0].start -or [long]$_.end -lt $samples[-1].finish -or [long]$_.cpu100 -le 0
                        }).Count) {
                        throw 'Contention did not cover the entire measurement window'
                    }
                }
            }
            $terminal.Send([string][char]17)
            if (-not $terminal.WaitForExit(15000)) { throw 'Normal detach timed out' }
            if ($terminal.ExitCode() -ne 0) { throw "Debugger exit code $($terminal.ExitCode())" }
            $exits.Add(@{round=$round;exit_code=0})
            Write-Output "PASS round ${round}: 27 searches, $($bursts.Count) filter bursts, normal detach"
        } finally {
            if ($terminal) {
                if (-not $terminal.WaitForExit(0)) { $terminal.Send([string][char]17); $null=$terminal.WaitForExit(15000) }
                $terminal.Transcript() | Set-Content -LiteralPath (Join-Path $roundDirectory 'transcript.txt') -Encoding utf8
                $terminal.Dispose()
                $terminal = $null
            }
        }
    }
    if ((Get-FileHash -LiteralPath $ProjectFixture).Hash -ne $fixtureHash) { throw 'Input fixture changed' }
    if ($TraceStages) {
        # Process only after all measured sessions have exited and flushed.
        $timers = [Collections.Generic.List[object]]::new()
        $preferences = [Collections.Generic.List[object]]::new()
        $stages = @(
            foreach ($batch in ($cases | Group-Object -Property { $_.round })) {
                $sample = $batch.Group[0]
                $tracePath = Join-Path $out "round-$($sample.round)/stages-$($sample.pid).csv"
                $events = @(if (Test-Path -LiteralPath $tracePath -PathType Leaf) { Import-Csv -LiteralPath $tracePath })
                $waitPath = Join-Path $out "round-$($sample.round)/waits-$($sample.pid).csv"
                $detailed = Test-Path -LiteralPath $waitPath -PathType Leaf
                $timers.Add((Get-RegisterTimerSummary $sample $events $detailed))
                $preferences.Add((Get-RegisterPreferenceSummary $batch.Group $events))
                Get-RegisterStageSummary $batch.Group $events $detailed
            }
        )
        ConvertTo-Json -InputObject $timers.ToArray() -Depth 5 | Set-Content -LiteralPath (Join-Path $out 'timer-summary.json') -Encoding utf8
        ConvertTo-Json -InputObject $preferences.ToArray() -Depth 9 | Set-Content -LiteralPath (Join-Path $out 'preference-summary.json') -Encoding utf8
        ConvertTo-Json -InputObject $stages -Depth 5 | Set-Content -LiteralPath (Join-Path $out 'stages-summary.json') -Encoding utf8
        Get-RegisterStagePercentiles $stages | ConvertTo-Json -Depth 5 | Set-Content -LiteralPath (Join-Path $out 'stages-p95.json') -Encoding utf8
        if ($stages.available -contains $false) { Write-Warning 'Some searches have no trace. Check binary support and trace limits.' }
    }
} catch {
    $failure = $_.ToString()
} finally {
    [ordered]@{
        passed=($null -eq $failure);board_tests_executed=$true;binary=$Binary
        driver_sha256=(Get-FileHash -LiteralPath $PSCommandPath).Hash.ToLowerInvariant()
        binary_sha256=(Get-FileHash -LiteralPath $Binary).Hash.ToLowerInvariant()
        project_fixture=$ProjectFixture;fixture_sha256=$fixtureHash;working_directory=$WorkingDirectory
        rounds_requested=$Rounds;rounds_completed=$exits.Count;filter_input_delay_ms=0
        poll_ms=$PollMilliseconds;processor_affinity=$ProcessorAffinity;driver_processor_affinity=$DriverProcessorAffinity
        contention_threads_per_core=$ContentionThreadsPerCore
        extra_burst_triplets=$ExtraBurstTriplets
        direct_first_read=$DirectFirstRead.IsPresent
        event_driven_find=$EventDrivenFind.IsPresent
        trace_stages=$TraceStages.IsPresent
        timing='Stopwatch ticks. elapsed_ms ends at the committed ConPTY result, before final polling and screenshot save.'
        trace_timing=if ($TraceStages) {
            [ordered]@{
                app_ms='First filter input publication to final frame encoding start, including later input waits.'
                app_write_ms='Same start through write return. submit_write_ms starts at driver submission.'
                write_receive_ms='Write return to matching pipe read, including ConPTY and reader scheduling.'
                reader_visible_ms='Matching pipe read through screen update. observer_poll_ms follows this.'
                preferences='Save and retry intervals use QPC ticks. Overlap with a query does not establish a cause of latency.'
                limits='Frames are correlated by time. Missing or overlapping boundaries are null. Component percentiles can use different samples and cannot be added.'
            }
        }
        summary=(Get-RegisterSearchSummary $cases)
        cases=$cases;processes=$processes;exits=$exits;error=$failure
        limits=@('Read verification only; no reset, flash or system-register writes','Repeated sessions provide fresh register caches; captures are real hardware evidence')
    } | ConvertTo-Json -Depth 8 | Set-Content -LiteralPath (Join-Path $out 'report.json') -Encoding utf8
    Write-Output "Report: $out/report.json"
}
if ($failure) { throw $failure }
