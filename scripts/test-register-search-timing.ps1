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
}
