# Offline checks for the ConPTY search measurement. No debugger or probe.
$ErrorActionPreference = 'Stop'
Add-Type -Path (Join-Path (Split-Path $PSScriptRoot) 'tests/conpty.cs')
. (Join-Path $PSScriptRoot 'test-support/register-search.ps1')

function Assert-Search([bool]$Pass, [string]$Message) {
    if (!$Pass) { throw $Message }
}

$screen = @'
Name · All                       Value         Size  Access│
Total 617  Shown 1  Valid 1                              │
▾ System                                                 │
  ▾ SCB                                                  │
    ▸ SCB.CPUID                = 0x410fc241    32    RO  │
'@
$pattern = Get-RegisterResultPattern 'SCB.CPUID'
$watch = [DebugTuiFrameWatch]::new([regex]'Find:', $pattern)
$watch.Observe($screen.Replace('Name · All','Find: SCB.CPUID▏'), 110)
Assert-Search ($watch.OpenedAt -eq 110 -and !$watch.ReadyAt) 'Warm Find preview counted as complete'
foreach ($partial in @(
    $screen.Replace('Shown 1','Shown 11')
    $screen.Replace('Valid 1','Valid 10')
    $screen.Replace('Valid 1','Valid 0')
    $screen.Replace('Name · All','Name · Core')
    $screen.Replace('SCB.CPUID','SCB.CPUID2')
    $screen.Replace('SCB.CPUID','SCBxCPUID')
    $screen.Replace('0x410fc241','0x410f')
    $screen.Replace('32    RO','32    RW')
    $screen.Replace('32    RO','8     RO')
    $screen.Replace('0x410fc241','Not read')
)) {
    $watch.Observe($partial, 120)
    Assert-Search (!$watch.ReadyAt) "Partial screen counted as complete: $partial"
}
$watch.Observe($screen, 130, 125, 126)
$watch.Observe($screen, 140, 136, 137)
Assert-Search ($watch.ReadyAt -eq 130 -and $watch.Value -eq '0x410fc241') 'Repaint changed the arrival time'
Assert-Search ($watch.ReceivedAt -eq 125 -and $watch.DecodedAt -eq 126) 'Repaint changed the matched chunk'
$watch.Observe($screen.Replace('Valid 1','Valid 0'), 150)
Assert-Search (!$watch.ReadyAt -and !$watch.ReceivedAt -and !$watch.DecodedAt) 'Invalidated chunk retained a completion'
$watch.Observe($screen.Replace('0x410fc241','0x00000000'), 160, 152, 154)
$watch.Observe($screen, 170, 165, 167)
Assert-Search ($watch.ReadyAt -eq 170 -and $watch.Screen -eq $screen) 'Stale partial value retained its timestamp'
Assert-Search ($watch.ReceivedAt -eq 165 -and $watch.DecodedAt -eq 167) 'Stale chunk timestamps survived a value correction'

$packet = [DebugTuiFrameWatch]::new([regex]'Find:', (Get-RegisterResultPattern 'NVIC.IPR90'))
$packet.Observe($screen.Replace('SCB.CPUID','NVIC.IPR90').Replace('0x410fc241    32    RO','0x00          8     RW'), 115)
Assert-Search (!$packet.OpenedAt -and $packet.ReadyAt -eq 115) 'Packet must accept a complete 8-bit row without a Find frame'

$sample = [ordered]@{
    id='search-9';kind='preheated';frequency=10000;separate=$true
    start=100;find=$watch.OpenedAt;sent=115;sent_end=116;finish=$watch.ReadyAt;seen=190;saved=240
}
$result = Get-RegisterTiming $sample
Assert-Search ($result.elapsed_ms -eq 7 -and $result.observed_ms -eq 9 -and $result.poll_ms -eq 2 -and $result.save_ms -eq 5) 'Poll or save time included in elapsed_ms'
Assert-Search ($result.find_open_ms -eq 1 -and $result.find_driver_ms -eq 0.5 -and
    $result.submit_visible_ms -eq 5.5 -and
    ($result.find_open_ms + $result.find_driver_ms + $result.submit_visible_ms) -eq $result.elapsed_ms) 'Missing or duplicated Find interval'
$bulk = Get-RegisterTiming ([ordered]@{
    id='packet-1';kind='packet';frequency=10000;separate=$false
    start=100;find=105;sent=100;sent_end=102;finish=122;seen=131;saved=149
})
Assert-Search ($null -eq $bulk.find_open_ms -and $null -eq $bulk.find_driver_ms -and
    $bulk.submit_visible_ms -eq $bulk.elapsed_ms) 'Intermediate Find counted as a separate wait in a packet'
foreach ($find in 0,99,116) {
    $rejected = $false
    try { $null = Get-RegisterTiming ([ordered]@{
        id='bad-find';frequency=10000;separate=$true
        start=100;find=$find;sent=115;sent_end=116;finish=170;seen=190;saved=240
    }) } catch { $rejected = $true }
    Assert-Search $rejected 'Missing, stale or late opening counted as a valid Find'
}
Write-Output 'PASS separate Find open, driver delay and submit-to-visible times'
$sample.received = $watch.ReceivedAt
$sample.decoded = $watch.DecodedAt
$null = Get-RegisterTiming $sample
foreach ($badDecode in 161,171) {
    $sample.decoded = $badDecode
    $rejected = $false
    try { $null = Get-RegisterTiming $sample } catch { $rejected = $true }
    Assert-Search $rejected 'Decode outside the received/finish interval accepted'
}
$sample.Remove('received')
$sample.Remove('decoded')
$sample.finish = 112
$rejected = $false
try { $null = Get-RegisterTiming $sample } catch { $rejected = $true }
Assert-Search $rejected 'Completion before input accepted'
$cases = @(1..20 | ForEach-Object { @{kind='cold';elapsed_ms=$_} })
$summary = Get-RegisterSearchSummary ($cases + @(@{kind='preheated';elapsed_ms=100}))
Assert-Search ($summary.cold.count -eq 20 -and $summary.cold.p95_ms -eq 19 -and $summary.preheated.count -eq 1) 'Incorrect nearest-rank or warm sample included'
Write-Output 'PASS committed screen, first visible time, separate polling/save, cold nearest-rank P95'

$previous = $env:DEBUGTUI_SEARCH_TIMING_DIR
try {
    $env:DEBUGTUI_SEARCH_TIMING_DIR = 'inherited'
    Invoke-RegisterLaunch $null {
        Assert-Search ($null -eq $env:DEBUGTUI_SEARCH_TIMING_DIR) 'Default launch inherited tracing'
    }
    Assert-Search ($env:DEBUGTUI_SEARCH_TIMING_DIR -eq 'inherited') 'Disabled launch changed parent environment'
    try {
        Invoke-RegisterLaunch $PSScriptRoot {
            Assert-Search ($env:DEBUGTUI_SEARCH_TIMING_DIR -eq $PSScriptRoot) 'Trace directory not applied'
            throw 'synthetic launch failure'
        }
    } catch {
        if ($_.Exception.Message -ne 'synthetic launch failure') { throw }
    }
    Assert-Search ($env:DEBUGTUI_SEARCH_TIMING_DIR -eq 'inherited') 'Failed launch leaked tracing'
} finally {
    $env:DEBUGTUI_SEARCH_TIMING_DIR = $previous
}

$samples = @(
    @{round=1;pid=7;id='burst-1';kind='burst';frequency=10000;start=100;finish=690}
    @{round=1;pid=7;id='packet-1';kind='packet';frequency=10000;start=750;finish=850}
)
$events = ConvertFrom-Csv @'
q,event
90,paint
100,input
101,ring
105,wake
108,dequeue
109,enter
120,enter
450,due
460,request
465,worker
467,tcl
482,tcl_done
490,snapshot
495,caps
506,policy
520,policy_done
540,caps_done
550,caps
570,caps_done
570,accepted
571,paint
600,paint_done
620,paint
690,paint_done
701,request
751,input
752,dequeue
753,ring
756,wake
760,due
770,enter
785,paint
855,paint_done
'@
$rows = @(Get-RegisterStageSummary $samples $events)
Assert-Search ($rows.Count -eq 2 -and $rows[0].available -and $rows[0].id -eq 'burst-1') 'Trace association failed'
Assert-Search ($rows[0].enter_due_ms -eq 33 -and $rows[0].over_30_ms -eq 3) 'Wrong burst merge timing'
Assert-Search ($rows[0].request_worker_ms -eq 0.5 -and $rows[0].tcl_ms -eq 1.5) 'Wrong worker or Tcl timing'
Assert-Search ($rows[0].request_accepted_ms -eq 11 -and $rows[0].accepted_visible_ms -eq 12) 'Incorrect UI result boundary'
Assert-Search ($rows[0].caps_count -eq 2 -and $rows[0].caps_ms -eq 6.5 -and $rows[0].policy_ms -eq 1.4) 'Repeated capability durations lost'
Assert-Search ($rows[0].paint_count -eq 2 -and $rows[0].paint_ms -eq 9.9) 'Out-of-window frame included'
Assert-Search ($null -eq $rows[1].paint_ms -and $rows[1].request_count -eq 0 -and $null -eq $rows[1].over_30_ms) 'Partial span or stale deadline attributed'
Assert-Search ($rows[0].input_dequeue_ms -eq 0.8 -and $rows[0].ring_wake_ms -eq 0.4) 'Wrong UI wake measurement'
Assert-Search ($rows[1].input_dequeue_ms -eq 0.1 -and $null -eq $rows[1].ring_wake_ms) 'Late or unrelated ring counted'
$missing = @(Get-RegisterStageSummary $samples @())
Assert-Search (!$missing[0].available -and $null -eq $missing[0].paint_count -and $null -eq $missing[1].tcl_ms) 'Missing trace reported as zero'
Write-Output 'PASS opt-in trace scope, multi-case QPC windows, repeated and missing spans'

$chunk = @{start=1;received=90;decoded=92;finish=95;frequency=1000}
$outputEvents = ConvertFrom-Csv @'
q,event
5,enter
6,paint
7,diff
8,diff_done
9,empty
10,paint_done
11,paint
15,write
23,write_done
24,paint_done
30,accepted
31,paint
32,diff
34,diff_done
35,encode
38,encode_done
40,write
45,write_done
46,flush
50,flush_done
51,paint_done
'@
$stage = Get-RegisterStageSummary @($chunk) $outputEvents
Assert-Search ($stage.diff_ms -eq 2 -and $stage.encode_ms -eq 3 -and $stage.empty_count -eq 1) 'Mixing output frames'
Assert-Search ($stage.write_ms -eq 5 -and $stage.flush_ms -eq 4) 'Wrong output spans'
Assert-Search ($stage.write_receive_ms -eq 45 -and $stage.flush_receive_ms -eq 40) 'Wrong output to reader interval'
Assert-Search ($stage.decode_ms -eq 2 -and $stage.feed_ms -eq 3) 'Wrong reader intervals'
foreach ($received in 30,39,42,60) {
    $chunk.received = $received
    $extra = @(@{q=55;event='paint'},@{q=57;event='write'},@{q=61;event='write_done'})
    $stage = Get-RegisterStageSummary @($chunk) ($outputEvents + $extra)
    Assert-Search ($null -eq $stage.write_receive_ms -and $null -eq $stage.flush_receive_ms) 'Stale or unfinished output attributed to matched chunk'
}
$chunk.received = 48
$stage = Get-RegisterStageSummary @($chunk) $outputEvents
Assert-Search ($stage.write_receive_ms -eq 3 -and $null -eq $stage.flush_receive_ms) 'Read before flush return attributed incorrectly'
Write-Output 'PASS matching output chunk, final paint, overlapping writes and flushes'

$windows = @(
    @{round=2;pid=9;frequency=1000;start=100;sent=150;finish=200}
    @{round=2;pid=9;frequency=1000;start=220;sent=220;finish=300}
)
$delayed = ConvertFrom-Csv @'
q,event
1,input_read
12,timer_arm
22,timer_timeout
27,timer_arm
80,paint
85,terminal_size
101,timer_timeout
102,timer_condvar
105,input_read_done
106,input_batch
110,input_batch_done
111,input
112,ring
113,wake
114,input_read
116,dequeue
120,terminal_size_done
123,compose
130,paint_done
151,input_read_done
154,input
155,input_read
156,timer_arm
160,timer_event
161,timer_arm
162,timer_elapsed
165,timer_late
166,paint
167,terminal_size_cached
168,compose
170,write
174,write_done
175,flush
195,timer_arm
221,timer_failed
226,input_read_done
227,input
228,dequeue
230,ring
231,input_read
255,flush_done
256,paint_done
260,timer_arm
261,timer_unexpected
270,paint
275,terminal_size
280,write
'@
$win = @(Get-RegisterStageSummary $windows $delayed $true)
Assert-Search ($win[0].send_input_ms -eq 11 -and $win[0].filter_input_ms -eq 4 -and $win[0].ring_dequeue_ms -eq 4) 'Wrong first-key, filter or queue timing'
Assert-Search ($win[0].input_read_ms -eq 5 -and $win[0].input_batch_ms -eq 4) 'Counted an idle or subsequent input read'
Assert-Search ($win[1].input_read_ms -eq 6 -and $null -eq $win[1].input_batch_ms -and $null -eq $win[1].ring_dequeue_ms) 'Borrowed a prior batch, late ring or idle time'
Assert-Search ($win[0].paint_compose_ms -eq 25 -and $win[0].terminal_size_ms -eq 20 -and $win[0].terminal_size_cached_count -eq 1) 'Truncated size or repeated paint delay lost'
Assert-Search ($win[0].all_write_ms -eq 4 -and $win[0].all_flush_ms -eq 25 -and $win[1].all_flush_ms -eq 35) 'Output clipped to the wrong window'
Assert-Search ($null -eq $win[1].terminal_size_ms -and $null -eq $win[1].paint_compose_ms -and $null -eq $win[1].all_write_ms) 'Incomplete span reported as completed'
Write-Output 'PASS first input, terminal size and clipped multi-frame output intervals'

$find = @{separate=$true;frequency=10000;start=10;find=20;sent=40;finish=80}
$findEvents = ConvertFrom-Csv @'
q,event
11,input
12,paint
19,flush
21,flush_done
22,paint_done
24,paint
25,flush
28,flush_done
29,paint_done
30,input
37,paint
41,flush
50,input
58,input
81,flush_done
82,paint_done
'@
$work = Get-RegisterStageSummary @($find) $findEvents
Assert-Search ($work.find_wait_ms -eq 3 -and $work.find_paint_count -eq 2 -and $work.find_flush_count -eq 2) 'Find opening frame counted or wrong filter input selected'
Assert-Search ($work.find_paint_ms -eq 1.8 -and $work.find_flush_ms -eq 1.2) 'Find work extended beyond first filter input or lost a crossing frame'
Assert-Search ($work.all_flush_ms -eq 4.4 -and $work.filter_input_ms -eq 1) 'Find window changed whole-case timing'
$partial = Get-RegisterStageSummary @($find) $findEvents[0..12]
Assert-Search ($partial.find_flush_count -eq 2 -and $null -eq $partial.find_paint_ms -and $null -eq $partial.find_flush_ms) 'Unpaired Find spans given invented durations'
$quiet = Get-RegisterStageSummary @($find) @(@{q=50;event='input'},@{q=50;event='paint'})
Assert-Search ($quiet.find_paint_count -eq 0 -and $quiet.find_flush_ms -eq 0) 'Observed quiet Find window must have zero extra work'
$absent = Get-RegisterStageSummary @($find) $findEvents[0..10]
$find.separate = $false
$packetOnly = Get-RegisterStageSummary @($find) $findEvents
foreach ($invalid in $absent,$packetOnly,$win[0],$missing[0]) {
    Assert-Search ($null -eq $invalid.find_wait_ms -and $null -eq $invalid.find_paint_count -and $null -eq $invalid.find_flush_ms) 'Missing Find boundaries interpreted as a measured interval'
}
Write-Output 'PASS visible Find to first filter input, extra frames, clipped spans and unknown windows'

$flow = @{
    request=@(100); store=@(110); publish=@(125); snapshot_built=@(129)
    snapshot=@(140); snapshot_sent=@(145); snapshot_assigned=@(148); accepted=@(155)
}
$delivery = Get-RegisterDeliveryTiming $flow 1
Assert-Search ($delivery.store_accepted_ms -eq 45 -and $delivery.store_publish_ms -eq 15 -and
    $delivery.publish_snapshot_ms -eq 15 -and $delivery.snapshot_accepted_ms -eq 15 -and
    $delivery.snapshot_build_ms -eq 4 -and $delivery.snapshot_assign_ms -eq 8) 'Incorrect snapshot boundaries'
$flow.snapshot = @(109,140)
$ambiguous = Get-RegisterDeliveryTiming $flow 1
Assert-Search ($null -eq $ambiguous.publish_snapshot_ms -and $ambiguous.store_accepted_ms -eq 45) 'Ambiguous snapshot attributed to a request'
$flow.snapshot = @(140)
$flow.Remove('snapshot_assigned')
$flow.Remove('snapshot_built')
$oldFlow = Get-RegisterDeliveryTiming $flow 1
Assert-Search ($null -eq $oldFlow.snapshot_assign_ms -and $null -eq $oldFlow.snapshot_build_ms) 'Missing legacy timing treated as zero'
$flow.request = @(100,101)
Assert-Search ($null -eq (Get-RegisterDeliveryTiming $flow 1).store_accepted_ms) 'Multiple requests treated as one delivery'
Write-Output 'PASS snapshot delivery, legacy traces and ambiguous requests'

$full = Get-RegisterTimerSummary $windows[0] $delayed $true
Assert-Search ($full.timer_arm_count -eq 6 -and $full.timer_timeout_count -eq 2 -and $null -eq $full.timer_fallback_count) 'Process counts lost startup timeout or mixed legacy marks'
Assert-Search ($win[0].timer_timeout_count -eq 1 -and $win[0].timer_event_count -eq 1 -and $win[0].timer_elapsed_count -eq 1) 'Wrong timer outcome counts'
Assert-Search ($win[0].timer_late_count -eq 1 -and $win[0].timer_condvar_count -eq 1 -and $win[0].timer_failed_count -eq 0) 'Wrong late, condition variable or failed counts'
Assert-Search ($win[1].timer_failed_count -eq 1 -and $win[1].timer_unexpected_count -eq 1 -and $win[1].timer_arm_count -eq 1) 'Lost a return for an earlier arm'
$legacy = Get-RegisterStageSummary @($windows[0]) @(@{q=109;event='timer_fallback'})
Assert-Search ($legacy.timer_fallback_count -eq 1 -and $null -eq $legacy.timer_failed_count -and $null -eq $legacy.timer_timeout_count) 'Legacy result given an unsupported classification'
Assert-Search ($null -eq $missing[0].timer_arm_count -and $null -eq $missing[0].send_input_ms) 'Missing profile replaced with zeros'
Write-Output 'PASS process and per-query timer counts, legacy and absent traces'

if ($IsWindows) {
    $processMask = [Diagnostics.Process]::GetCurrentProcess().ProcessorAffinity.ToInt64()
    $one = $processMask -band (-$processMask)
    $original = [DebugTuiTerminal]::SetCurrentThreadAffinity([IntPtr]$processMask)
    try {
        try {
            Invoke-RegisterDriver $one {
                $active = [DebugTuiTerminal]::SetCurrentThreadAffinity([IntPtr]$one)
                Assert-Search ($active.ToInt64() -eq $one) 'Driver thread was not pinned'
                Assert-Search ([Diagnostics.Process]::GetCurrentProcess().ProcessorAffinity.ToInt64() -eq $processMask) 'Process affinity changed'
                throw 'synthetic driver failure'
            }
            throw 'Driver block did not run'
        } catch {
            if ($_.Exception.Message -ne 'synthetic driver failure') { throw }
        }
        $restored = [DebugTuiTerminal]::SetCurrentThreadAffinity([IntPtr]$processMask)
        Assert-Search ($restored.ToInt64() -eq $processMask) 'Thread affinity leaked after a failed measurement'
    } finally {
        $null = [DebugTuiTerminal]::SetCurrentThreadAffinity($original)
    }
    Write-Output 'PASS driver thread affinity isolation and restoration'

    # Exercise the actual ConPTY reader and waiting thread with no debugger.
    $hostArgs = '-NoLogo -NoProfile -NonInteractive -Command "[void][Console]::ReadLine(); [Console]::Write(''Find:''); [void][Console]::ReadLine()"'
    $terminal = [DebugTuiTerminal]::new((Join-Path $PSHOME 'pwsh.exe'), $hostArgs, $PSScriptRoot, 80, 24)
    try {
        $terminal.Watch([regex]'Find:', $pattern)
        $start = [Diagnostics.Stopwatch]::GetTimestamp()
        Assert-Search (!$terminal.WaitForFind($start, 1)) 'Wait succeeded without a prompt'
        $terminal.Send("s`r")
        Assert-Search ($terminal.WaitForFind($start, 10000)) 'Opening signal missed'
        $opened = $terminal.ReadWatch().OpenedAt
        Assert-Search ($opened -ge $start -and $terminal.WaitForFind($start, 0)) 'Early opening lost before waiter arrived'
        Assert-Search (!$terminal.WaitForFind(($opened + 1), 0)) 'Stale Find reused'
        $terminal.EndWatch()
        Assert-Search (!$terminal.WaitForFind($start, 0)) 'Previous watch survived EndWatch'
        $terminal.Send("done`r")
        Assert-Search ($terminal.WaitForExit(10000) -and $terminal.ExitCode() -eq 0) 'Fixture did not exit normally'
    } finally { $terminal.Dispose() }
    Write-Output 'PASS Find notification, timeout, early arrival and stale signal rejection'
}
