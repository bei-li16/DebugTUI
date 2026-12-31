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
$watch.Observe($screen.Replace('Name · All','Find: SCB.CPUID▏'), 110, 105, 107)
$watch.Observe($screen.Replace('Name · All','Find: SCB.CPUID▏'), 113, 111, 112)
Assert-Search ($watch.OpenedAt -eq 110 -and !$watch.ReadyAt) 'Warm Find preview counted as complete'
Assert-Search ($watch.FindReceivedAt -eq 105 -and $watch.FindDecodedAt -eq 107) 'Repaint changed the opening chunk'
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

$baseline = @(Get-RegisterSearchBursts)
Assert-Search ($baseline.Count -eq 3 -and
    ($baseline[0] -join ',') -eq 'SCB.VTOR,NVIC.ISER1,SCB.CFSR' -and
    ($baseline[1] -join ',') -eq 'SCB.HFSR,NVIC.ISER2,SysTick.LOAD' -and
    ($baseline[2] -join ',') -eq 'SysTick.VAL,SCB.ICSR,NVIC.ICPR2') 'Default burst packets changed'
foreach ($extra in 0..10) {
    $plan = @(Get-RegisterSearchBursts $extra)
    Assert-Search ($plan.Count -eq 3 * ($extra + 1)) 'Incorrect burst sample count'
    $nextIrq = 59
    for ($i = 0; $i -lt $plan.Count; $i++) {
        $keys = $plan[$i]
        $original = $baseline[$i % 3]
        Assert-Search ($keys.Count -eq 3 -and $keys[0] -eq $original[0] -and $keys[1] -eq $original[1]) 'Unexpected intermediate query'
        if ($i -ge $plan.Count - 3 -or $i % 3 -eq 1) {
            Assert-Search ($keys[2] -eq $original[2]) 'Changed cache target or original final triplet'
            continue
        }
        $name = 'NVIC.IPR' + $nextIrq
        Assert-Search ($keys[2] -eq $name -and $nextIrq -le 78) 'Burst cold target duplicated, reserved or out of order'
        $nextIrq++
        $row = $screen.Replace('SCB.CPUID',$name).Replace('0x410fc241    32    RO','0xA0          8     RW')
        $match = Get-RegisterResultPattern $name
        Assert-Search ($match.IsMatch($row) -and !$match.IsMatch($row.Replace('8     RW','8     RO')) -and
            !$match.IsMatch($row.Replace('8     RW','32    RW')) -and !$match.IsMatch($row.Replace('0xA0','0x000000A0'))) 'Wrong priority byte, width or access'
    }
    Assert-Search ($nextIrq -eq (59 + 2 * $extra)) 'Each added burst triplet must have two new targets'
}
foreach ($invalid in -1,11) {
    $rejected = $false
    try { $null = Get-RegisterSearchBursts $invalid }
    catch [System.Management.Automation.ParameterBindingException] { $rejected = $true }
    Assert-Search $rejected 'Invalid burst triplet count accepted'
}
Write-Output 'PASS default and extended burst plans, cold/cache order, priority byte width, range and final preference'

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
$sample.find_received = $watch.FindReceivedAt
$sample.find_decoded = $watch.FindDecodedAt
$null = Get-RegisterTiming $sample
foreach ($badFindRead in 99,108) {
    $sample.find_received = $badFindRead
    $rejected = $false
    try { $null = Get-RegisterTiming $sample } catch { $rejected = $true }
    Assert-Search $rejected 'Stale or reversed Find reader timestamps accepted'
}
$sample.find_received = $watch.FindReceivedAt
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

$split = Get-RegisterTiming ([ordered]@{
    id='repeat-1';kind='repeat';frequency=1000;separate=$true
    start=100;find_received=165;find_decoded=166;find=170;sent=180;sent_end=182
    received=400;decoded=401;finish=405;seen=412;saved=420
})
$splitTrace = ConvertFrom-Csv @'
q,event,batch,keys
102,input,1,1
103,dequeue,1,1
104,open,,
106,paint,,
109,encode,,
110,encode_done,,
112,write,,
117,write_done,,
183,input,2,1
184,dequeue,2,1
190,input,3,8
191,ring,3,8
192,dequeue,3,8
195,input,4,1
200,dequeue,3,8
201,enter,,
201,dequeue,4,1
203,cached,,
205,paint,,
207,encode,,
208,encode_done,,
210,write,,
215,write_done,,
216,flush,,
218,flush_done,,
'@
$row = Get-RegisterStageSummary @($split) $splitTrace
Assert-Search ($row.find_app_write_ms -eq 15 -and $row.find_write_receive_ms -eq 48 -and
    $row.find_reader_visible_ms -eq 5 -and $row.find_driver_ms -eq 10) 'Opening reader delay included in application timing'
Assert-Search ($row.app_ms -eq 24 -and $row.encode_write_ms -eq 8 -and $row.app_write_ms -eq 32 -and
    $row.submit_write_ms -eq 35 -and $row.write_receive_ms -eq 185 -and $row.reader_visible_ms -eq 5 -and
    $row.observer_poll_ms -eq 7) 'Application, terminal output and observer boundaries mixed'
Assert-Search (($row.filter_input_ms + $row.app_ms + $row.encode_write_ms + $row.write_receive_ms +
    $row.reader_visible_ms) -eq $split.submit_visible_ms) 'Submission timeline does not close'
Assert-Search ($row.filter_batch_count -eq 3 -and $row.submit_last_input_ms -eq 15 -and $row.last_input_enter_ms -eq 6) 'Observed filter batches included Find'
Assert-Search ($row.commit_batch -eq 3 -and $row.commit_keys -eq 8 -and $row.commit_batch_count -eq 2 -and
    $row.commit_input_ms -eq 10 -and $row.commit_input_dequeue_ms -eq 10 -and $row.commit_ring_dequeue_ms -eq 9 -and
    $row.commit_dequeue_enter_ms -eq 1) 'Later input or earlier dequeue replaced committing key'
$oldTrace = $splitTrace | Select-Object q,event
$oldRow = Get-RegisterStageSummary @($split) $oldTrace
Assert-Search ($oldRow.app_write_ms -eq 32 -and $oldRow.submit_last_input_ms -eq 15 -and
    $null -eq $oldRow.commit_batch -and $null -eq $oldRow.commit_input_ms) 'Legacy trace assigned invented batch IDs'
$overlap = $split + @{}
$overlap.received = 211
$partialOutput = Get-RegisterStageSummary @($overlap) $splitTrace
Assert-Search ($null -eq $partialOutput.app_write_ms -and $null -eq $partialOutput.submit_write_ms -and
    $null -eq $partialOutput.write_receive_ms -and $partialOutput.reader_visible_ms -eq 194) 'Read preceding write return attributed to prior frame'
$waiting = Get-RegisterStageSummary @($split) ($splitTrace + @(@{q=219;event='request'}))
Assert-Search ($null -eq $waiting.app_write_ms -and $null -eq $waiting.write_receive_ms -and
    $waiting.reader_visible_ms -eq 5) 'Pending frame used as an accepted result on a truncated trace'
($splitTrace | Where-Object q -eq '200').keys = '2'
$mismatch = Get-RegisterStageSummary @($split) $splitTrace
Assert-Search ($null -eq $mismatch.commit_batch -and $mismatch.submit_last_input_ms -eq 15) 'Inconsistent batch size attributed to a key'
$stats = Get-RegisterStagePercentiles @($row,$oldRow,$partialOutput)
Assert-Search ($stats.repeat.samples -eq 3 -and $stats.repeat.app_write_ms.count -eq 2 -and
    $stats.repeat.app_write_ms.p95_ms -eq 32 -and $stats.repeat.reader_visible_ms.p95_ms -eq 194 -and
    $stats.repeat.commit_input_ms.count -eq 2) 'Missing stage treated as zero or wrong coverage'
$unsupported = Get-RegisterStagePercentiles @($oldRow)
Assert-Search ($unsupported.repeat.commit_input_ms.count -eq 0 -and
    $null -eq $unsupported.repeat.commit_input_ms.p95_ms) 'Unsupported stage assigned a percentile'
Write-Output 'PASS application, output, opening, observer and correlated input batch timings'

$queuedTrace = ConvertFrom-Csv @'
q,event,batch,keys
102,input,1,1
103,dequeue,1,1
104,open,,
106,paint,,
109,encode,,
110,encode_done,,
112,frame_submit,1,45
113,paint_done,,
114,frame_begin,1,45
115,write,1,45
117,write_done,1,45
118,flush,1,45
183,input,2,8
184,ring,2,8
192,dequeue,2,8
201,enter,,
205,paint,,
207,encode,,
208,encode_done,,
209,frame_submit,2,54
210,paint_done,,
211,flush_done,1,45
212,frame_done,1,45
220,frame_begin,2,54
221,write,2,54
222,paint,,
223,diff,,
224,diff_done,,
225,empty,,
226,paint_done,,
228,write_done,2,54
229,flush,2,54
230,paint,,
231,encode,,
233,encode_done,,
235,frame_submit,3,49
236,paint_done,,
240,flush_done,2,54
241,frame_done,2,54
242,frame_begin,3,49
410,write,3,49
411,write_done,3,49
'@
$queued = Get-RegisterStageSummary @($split) $queuedTrace
Assert-Search ($queued.find_frame_id -eq 1 -and $queued.find_frame_bytes -eq 45 -and
    $queued.find_output_queue_ms -eq 2 -and $queued.find_output_write_ms -eq 2 -and
    $null -eq $queued.find_output_flush_ms -and $null -eq $queued.find_output_worker_ms -and
    $queued.find_app_write_ms -eq 15 -and $queued.find_write_receive_ms -eq 48) 'Opening flush crossed pipe read or filter boundary'
Assert-Search ($queued.frame_id -eq 2 -and $queued.frame_bytes -eq 54 -and
    $queued.output_queue_ms -eq 11 -and $queued.output_worker_ms -eq 21 -and
    $queued.encode_ms -eq 1 -and $queued.write_ms -eq 7 -and $queued.flush_ms -eq 11 -and
    $queued.app_write_ms -eq 45 -and $queued.write_receive_ms -eq 172 -and
    $queued.all_flush_ms -eq 104 -and $queued.empty_count -eq 1) 'Empty or unwritten frame replaced the actual output'
Assert-Search ($queued.commit_batch -eq 2 -and $queued.commit_keys -eq 8 -and
    $queued.filter_batch_count -eq 1) 'Output frame IDs leaked into keyboard batches'
$queuedStats = Get-RegisterStagePercentiles @($queued,$oldRow)
Assert-Search ($queuedStats.repeat.output_queue_ms.count -eq 1 -and
    $queuedStats.repeat.output_worker_ms.p95_ms -eq 21 -and $null -eq $oldRow.frame_id) 'Legacy frame assigned a queued duration'
$untagged = @($queuedTrace | Where-Object { $_.event -notlike 'frame_*' })
$orphan = Get-RegisterStageSummary @($split) $untagged
Assert-Search ($null -eq $orphan.find_app_write_ms -and $null -eq $orphan.write_ms) 'Orphaned worker records treated as synchronous output'
$accepted = $queuedTrace | Select-Object q,event,batch,keys
($accepted | Where-Object q -eq 225).event = 'accepted'
$pending = Get-RegisterStageSummary @($split) $accepted
Assert-Search ($null -eq $pending.frame_id -and $null -eq $pending.write_ms) 'Pending frame finishing after acceptance counted as the result'
foreach ($at in 214,225,235) {
    $observed = $split + @{}
    $observed.received = $at
    $early = Get-RegisterStageSummary @($observed) $queuedTrace
    Assert-Search ($null -eq $early.flush_ms -and $null -eq $early.output_worker_ms -and
        $early.reader_visible_ms -eq (405-$at)) 'Late worker completion replaced a real reader timestamp'
    if ($at -lt 228) { Assert-Search ($null -eq $early.app_write_ms) 'Submission or unfinished write treated as delivery' }
    if ($at -lt 221) { Assert-Search ($null -eq $early.frame_id) 'Prior flush or queued frame treated as output' }
}
$joinedTrace = @'
q,event,batch,keys
100,paint,,
101,frame_submit,6,25
102,paint_done,,
103,paint,,
104,encode,,
105,encode_done,,
106,frame_join,6,25
107,frame_submit,7,70
108,paint_done,,
109,frame_begin,7,70
110,write,7,70
145,write_done,7,70
'@ | ConvertFrom-Csv
foreach ($boundary in 0,3) {
    $joined = Get-RegisterQueuedFrame $joinedTrace $boundary 130
    $when = Get-RegisterFrameTiming $joined 99 90 130 133 1
    Assert-Search ($when.frame_id -eq 7 -and $when.frame_bytes -eq 70 -and
        $when.output_queue_ms -eq 2 -and $when.app_write_start_ms -eq 11 -and
        $when.write_start_receive_ms -eq 20 -and $when.reader_visible_ms -eq 3 -and
        $null -eq $when.app_write_ms -and $null -eq $when.write_receive_ms) 'Joined busy frame or direct write timing incorrect'
}
($joinedTrace | Where-Object event -eq 'frame_join').keys = '70'
Assert-Search ((Get-RegisterQueuedFrame $joinedTrace 3 130).Count -eq 0) 'Result lost its appended bytes'
Write-Output 'PASS joined busy prefix and ConPTY reception before write completion'
foreach ($fault in 'bytes','id','order','ambiguous') {
    $bad = $queuedTrace | Select-Object q,event,batch,keys
    switch ($fault) {
        bytes { ($bad | Where-Object q -eq 228).keys = '53' }
        id { ($bad | Where-Object q -eq 228).batch = '3' }
        order { ($bad | Where-Object q -eq 220).event = 'write' }
        ambiguous { ($bad | Where-Object q -eq 410).q = '249' }
    }
    $badRow = Get-RegisterStageSummary @($split) $bad
    Assert-Search ($null -eq $badRow.frame_id -and $null -eq $badRow.write_ms -and
        $null -eq $badRow.write_receive_ms -and $badRow.reader_visible_ms -eq 5) "Misattributed queued output ($fault)"
    if ($fault -in 'bytes','id') { Assert-Search ($badRow.all_write_ms -eq 2) 'Mismatched spans included in clipped write duration' }
}
Write-Output 'PASS queued output frame identities, independent input IDs, crossing writes and ambiguous reads'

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

$consoleCases = @(
    @{kind='repeat';frequency=10000;start=100;sent=150;finish=220;separate=$true;find=115}
    @{kind='packet';frequency=10000;start=250;sent=250;finish=300}
)
$consoleTrace = ConvertFrom-Csv @'
q,event
90,console_wait
110,console_wait_done
112,preference_ack
113,input
116,console_wait
140,console_wait_done
142,console_wait
153,console_wait_done
153,console_peek
154,preference_ack
155,console_peek_done
155,console_take
156,console_take_done
156,input_read_done
156,input_read
156,console_wait
160,console_wait_done
161,console_peek
163,console_peek_done
164,console_take
166,console_take_done
166,fallback_read
173,fallback_read_done
174,input
178,console_wait
182,console_wait_done
183,input
188,preference_ack
193,console_wait
260,console_wait_done
261,input
'@
$consoleRows = @(Get-RegisterStageSummary $consoleCases $consoleTrace)
$first = $consoleRows[0]
Assert-Search ($first.console_wait_ms -eq 0.7 -and $first.console_wait_count -eq 2 -and
    $first.console_peek_ms -eq 0.4 -and $first.console_take_ms -eq 0.3 -and
    $first.fallback_read_ms -eq 0.7 -and $first.filter_input_ms -eq 2.4) 'Find, release-only waits or later batches misattributed'
Assert-Search ($first.preference_ack_count -eq 3 -and $first.filter_preference_ack_count -eq 1) 'Preference acknowledgement outside the filter window counted'
Assert-Search ($consoleRows[1].console_wait_ms -eq 1 -and $consoleRows[1].console_wait_count -eq 1 -and
    $consoleRows[1].fallback_read_count -eq 0 -and $null -eq $consoleRows[1].fallback_read_ms -and
    $consoleRows[1].preference_ack_count -eq 0) 'Idle time or absent fallback counted across cases'
$incomplete = Get-RegisterStageSummary @($consoleCases[0]) @(
    @{q=154;event='console_peek_done'}, @{q=155;event='console_wait'}, @{q=160;event='input'}
)
Assert-Search ($null -eq $incomplete.console_wait_ms -and $null -eq $incomplete.console_peek_ms -and
    $null -eq $oldRow.console_wait_count -and $null -eq $oldRow.preference_ack_count) 'Incomplete or legacy trace given invented console stages'
$consoleStats = Get-RegisterStagePercentiles $consoleRows
Assert-Search ($consoleStats.repeat.console_wait_ms.p95_ms -eq 0.7 -and
    $consoleStats.packet.fallback_read_ms.count -eq 0) 'Incorrect console stage percentile or coverage'
Write-Output 'PASS first filter console waits, release retries, preference acknowledgements and legacy traces'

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

$crossing = ConvertFrom-Csv @'
q,event
110,enter
115,wait
151,wake
152,enter
156,wait
165,wake
171,wait
202,timeout
205,due
207,request
210,wait
220,wake
'@
$committed = @(@{kind='burst';frequency=1000;start=100;sent=100;finish=225})
$split = Get-RegisterStageSummary $committed $crossing $true
Assert-Search ($split.deadline_wait_return_ms -eq 20 -and $split.deadline_after_wake_ms -eq 3 -and
    $split.due_dispatch_ms -eq 2 -and $split.over_30_ms -eq 23) 'Stale commit or later wait polluted the split'
$cache = Get-RegisterReadWaitTiming ($crossing | Where-Object event -ne 'request') 1
$unpaired = Get-RegisterReadWaitTiming ($crossing | Where-Object event -ne 'timeout') 1
$multiple = Get-RegisterReadWaitTiming ($crossing + @{q=221;event='request'}) 1
Assert-Search ($null -eq $cache.deadline_wait_return_ms -and $null -eq $cache.due_dispatch_ms -and
    $null -eq $unpaired.deadline_after_wake_ms -and $unpaired.due_dispatch_ms -eq 2 -and
    $null -eq $multiple.due_dispatch_ms) 'Incomplete, cached or ambiguous read reported as a timed request'
Write-Output 'PASS final-commit UI deadline, wake, dispatch and absent wait intervals'

$full = Get-RegisterTimerSummary $windows[0] $delayed $true
$direct = ConvertFrom-Csv @'
q,event,batch,keys
102,timer_input,,
103,ui_console_ready,,
104,input,1,1
105,ui_console_input,1,1
106,dequeue,1,1
107,enter,,
'@
$directRow = Get-RegisterStageSummary @(@{kind='packet';frequency=1000;start=100;sent=100;finish=130}) $direct $true
Assert-Search ($directRow.timer_input_count -eq 1 -and $directRow.timer_unexpected_count -eq 0 -and
    $directRow.filter_input_ms -eq 4 -and $directRow.commit_input_dequeue_ms -eq 2 -and
    $null -eq $directRow.commit_ring_dequeue_ms) 'Console readiness must not invent a worker handoff'
Write-Output 'PASS direct UI input, timed console wake and absent worker handoff'
Assert-Search ($full.timer_arm_count -eq 6 -and $full.timer_timeout_count -eq 2 -and $null -eq $full.timer_fallback_count) 'Process counts lost startup timeout or mixed legacy marks'
Assert-Search ($win[0].timer_timeout_count -eq 1 -and $win[0].timer_event_count -eq 1 -and $win[0].timer_elapsed_count -eq 1) 'Wrong timer outcome counts'
Assert-Search ($win[0].timer_late_count -eq 1 -and $win[0].timer_condvar_count -eq 1 -and $win[0].timer_failed_count -eq 0) 'Wrong late, condition variable or failed counts'
Assert-Search ($win[1].timer_failed_count -eq 1 -and $win[1].timer_unexpected_count -eq 1 -and $win[1].timer_arm_count -eq 1) 'Lost a return for an earlier arm'
$legacy = Get-RegisterStageSummary @($windows[0]) @(@{q=109;event='timer_fallback'})
Assert-Search ($legacy.timer_fallback_count -eq 1 -and $null -eq $legacy.timer_failed_count -and $null -eq $legacy.timer_timeout_count) 'Legacy result given an unsupported classification'
Assert-Search ($null -eq $missing[0].timer_arm_count -and $null -eq $missing[0].send_input_ms) 'Missing profile replaced with zeros'
Write-Output 'PASS process and per-query timer counts, legacy and absent traces'

$queries = @(
    @{round=1;pid=88;id='q1';frequency=2000;start=100;sent=100;finish=120}
    @{round=1;pid=88;id='q2';frequency=2000;start=125;sent=125;finish=150}
)
$prefRows = ConvertFrom-Csv @'
q,event,batch,keys
1,pref_trace,,
95,pref_begin,1,1
96,pref_locked,1,0
97,pref_sync,1,0
98,pref_replace,1,0
100,pref_replace_error,1,5
110,pref_retry_wait,1,2
112,pref_begin,2,2
130,pref_retry_wake,1,1
131,pref_verify_error,1,32
132,pref_retry_wait,1,4
140,pref_retry_wake,1,2
141,pref_replace,1,2
145,pref_saved,1,2
150,pref_locked,2,0
151,pref_sync,2,0
152,pref_replace,2,0
153,pref_replace_error,2,33
154,pref_retry_wait,2,2
169,pref_retry_wake,2,1
170,pref_changed,2,1
171,pref_failed,2,1
172,pref_begin,3,3
173,pref_locked,3,0
174,pref_unchanged,3,0
'@
$prefs = Get-RegisterPreferenceSummary $queries $prefRows | ConvertTo-Json -Depth 9 | ConvertFrom-Json
Assert-Search ($prefs.status -eq 'complete' -and $prefs.supported -and $prefs.pid -eq 88 -and
    $prefs.save_count -eq 3 -and $prefs.saved_count -eq 1 -and $prefs.unchanged_count -eq 1 -and
    $prefs.failed_count -eq 1 -and $prefs.retry_count -eq 3 -and $prefs.retry_wait_ms -eq 21.5 -and
    ($prefs.replace_errors -join ',') -eq '5,33') 'Incorrect per-process preference statistics'
$saved, $blocked, $noChange = $prefs.saves
Assert-Search ($saved.kind -eq 'register' -and $saved.start -eq 95 -and $saved.finish -eq 145 -and
    $saved.elapsed_ms -eq 25 -and $saved.retry_wait_ms -eq 14 -and $saved.verify_errors[0] -eq 32 -and
    ($saved.overlap.id -join ',') -eq 'q1,q2' -and $saved.overlap[1].overlap_ms -eq 10 -and
    $saved.waits[0].planned_ms -eq 2 -and $saved.waits[0].actual_ms -eq 10 -and
    $saved.waits[0].overlap[0].overlap_ms -eq 5 -and $saved.waits[0].overlap[1].overlap_ms -eq 2.5 -and
    $saved.waits[1].overlap.Count -eq 1 -and $saved.waits[1].overlap[0].id -eq 'q2') 'Incorrect retry or query overlap'
Assert-Search ($blocked.kind -eq 'ui' -and $blocked.changed -and $blocked.result -eq 'failed' -and
    $blocked.lock_ms -eq 19 -and !$blocked.waits[0].overlap.Count -and $noChange.kind -eq 'watch' -and
    $noChange.result -eq 'unchanged' -and !$noChange.overlap.Count) 'Lost concurrent or post-query preference save'
Write-Output 'PASS preference save outcomes, native errors, actual retry waits and query overlap'

$oldPrefs = Get-RegisterPreferenceSummary $queries $direct
$emptyPrefs = Get-RegisterPreferenceSummary $queries @()
$idlePrefs = Get-RegisterPreferenceSummary $queries @($prefRows[0])
$partialPrefs = Get-RegisterPreferenceSummary $queries $prefRows[0..6]
$saveOnly = Get-RegisterPreferenceSummary @(@{round=1;pid=88;frequency=2000}) $prefRows
$badTail = ConvertFrom-Csv @'
q,event,batch,keys
130,pref_retry_wake,1,2
140,pref_changed,1,1
150,pref_failed,1,1
'@
$wrongWake = Get-RegisterPreferenceSummary $queries ($prefRows[0..6] + $badTail)
Assert-Search ($oldPrefs.status -eq 'unsupported' -and !$oldPrefs.supported -and $null -eq $oldPrefs.retry_count -and
    $emptyPrefs.status -eq 'missing' -and $null -eq $emptyPrefs.save_count -and
    $idlePrefs.status -eq 'complete' -and $idlePrefs.save_count -eq 0 -and
    $saveOnly.save_count -eq 3 -and !$saveOnly.saves[0].overlap.Count -and
    $partialPrefs.status -eq 'incomplete' -and $null -eq $partialPrefs.save_count -and
    $null -eq $partialPrefs.saves[0].finish -and $wrongWake.status -eq 'incomplete' -and
    $null -eq $wrongWake.retry_wait_ms) 'Missing, legacy or malformed preference trace mistaken for zero retries'
Assert-Search (!((Get-RegisterStageSummary $queries $prefRows).available -contains $true)) 'Preference events alone made search tracing appear complete'
Write-Output 'PASS absent, legacy, idle and clipped preference traces'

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
