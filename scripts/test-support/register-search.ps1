# Screen and timing contract shared by the F429 probe and offline regression.
function Get-RegisterSearchBursts([ValidateRange(0,10)][int]$ExtraBurstTriplets = 0) {
    # Each array is one uninterrupted input packet. A new pair of F429 IRQ
    # priority bytes per triplet keeps two cold targets and one warm one.
    # IRQ 79 is reserved. Retain the original final filter for preference checks.
    for ($i = 0; $i -le $ExtraBurstTriplets; $i++) {
        $original = $i -eq $ExtraBurstTriplets
        $first = if ($original) { 'SCB.CFSR' } else { 'NVIC.IPR' + (59 + 2 * $i) }
        $last = if ($original) { 'NVIC.ICPR2' } else { 'NVIC.IPR' + (60 + 2 * $i) }
        ,('SCB.VTOR','NVIC.ISER1',$first)
        ,('SCB.HFSR','NVIC.ISER2','SysTick.LOAD')
        ,('SysTick.VAL','SCB.ICSR',$last)
    }
}

function Get-RegisterResultPattern([string]$Name) {
    $bits = if ($Name -match '^NVIC\.IPR[0-9]+$') { 8 } else { 32 }
    $access = if ($Name -in @('SysTick.CALIB','SCB.CPUID')) { 'RO' } else { 'RW' }
    # Require the full row and count under a committed header on ONE screen.
    # A Find preview may already show a valid sample from the current stop.
    $header = '(?ms)\A(?!.*Find:).*?^Name · All +Value +Size +Access\b[^\n]*\n'
    $counts = '^Total +\d+ +Shown +1 +Valid +1\b[^\n]*\n'
    $row = '(?:^ *▾ [^\n]*\n)*^ *(?:▸|▾)? *' + [regex]::Escape($Name) + ' += +(?<value>0x[0-9a-fA-F]{' + ($bits / 4) + '}) +'
    return [regex]::new($header + $counts + $row + $bits + ' +' + $access + '\b')
}

function Get-RegisterTiming($Sample) {
    $frequency = $Sample.frequency
    if ($frequency -le 0 -or $Sample.start -gt $Sample.sent -or $Sample.sent -gt $Sample.sent_end -or
        $Sample.finish -lt $Sample.sent -or $Sample.seen -lt [Math]::Max($Sample.finish,$Sample.sent_end) -or
        $Sample.saved -lt $Sample.seen -or
        (($null -ne $Sample.received -or $null -ne $Sample.decoded) -and
            ($Sample.received -lt $Sample.sent -or $Sample.decoded -lt $Sample.received -or $Sample.decoded -gt $Sample.finish)) -or
        (($null -ne $Sample.find_received -or $null -ne $Sample.find_decoded) -and
            (!$Sample.separate -or $Sample.find_received -lt $Sample.start -or
             $Sample.find_decoded -lt $Sample.find_received -or $Sample.find_decoded -gt $Sample.find)) -or
        ($Sample.separate -and (!$Sample.find -or $Sample.find -lt $Sample.start -or $Sample.find -gt $Sample.sent))) {
        throw "Invalid clock sequence for $($Sample.id)"
    }
    $ms = 1000.0 / $frequency
    # Preserve end-to-end time. The driver may wake late after the opening
    # frame, even with a notification. A packet has no separate Find wait.
    $Sample.find_open_ms = if ($Sample.separate) { [Math]::Round(($Sample.find - $Sample.start) * $ms, 4) }
    $Sample.find_driver_ms = if ($Sample.separate) { [Math]::Round(($Sample.sent - $Sample.find) * $ms, 4) }
    $Sample.submit_visible_ms = [Math]::Round(($Sample.finish - $Sample.sent) * $ms, 4)
    $Sample.elapsed_ms = [Math]::Round(($Sample.finish - $Sample.start) * $ms, 4)
    $Sample.observed_ms = [Math]::Round(($Sample.seen - $Sample.start) * $ms, 4)
    $Sample.poll_ms = [Math]::Round(($Sample.seen - $Sample.finish) * $ms, 4)
    $Sample.save_ms = [Math]::Round(($Sample.saved - $Sample.seen) * $ms, 4)
    return $Sample
}

function Get-RegisterSearchSummary($Cases) {
    $summary = [ordered]@{}
    foreach ($kind in 'cold','preheated','repeat','packet','burst') {
        $times = @($Cases | Where-Object { $_.kind -eq $kind } | ForEach-Object { $_.elapsed_ms } | Sort-Object)
        if ($times.Count) {
            $summary[$kind] = [ordered]@{
                count=$times.Count
                p95_ms=$times[[Math]::Ceiling(0.95 * $times.Count) - 1]
                max_ms=$times[-1]
            }
        }
    }
    return $summary
}

# Report coverage per metric. A prior executable may lack batch IDs, and
# ConPTY may return a result before the application returns from write.
function Get-RegisterStagePercentiles($Stages) {
    $summary = [ordered]@{}
    foreach ($group in ($Stages | Group-Object -Property { $_.kind })) {
        $row = [ordered]@{ samples=$group.Count }
        foreach ($name in 'find_app_write_ms','find_write_receive_ms','find_reader_visible_ms','find_driver_ms',
                'find_app_write_start_ms','find_write_start_receive_ms','app_write_start_ms','write_start_receive_ms',
                'find_output_queue_ms','find_output_worker_ms','find_output_write_ms','find_output_flush_ms',
                'output_queue_ms','output_worker_ms',
                'deadline_wait_return_ms','deadline_after_wake_ms','due_dispatch_ms',
                'filter_input_ms','submit_last_input_ms','last_input_enter_ms','commit_input_ms',
                'console_wait_ms','console_peek_ms','console_take_ms','fallback_read_ms',
                'commit_input_dequeue_ms','commit_ring_dequeue_ms','commit_dequeue_enter_ms',
                'app_ms','encode_ms','write_ms','flush_ms','encode_write_ms','app_write_ms',
                'submit_write_ms','write_receive_ms','flush_receive_ms',
                'reader_visible_ms','decode_ms','feed_ms','observer_poll_ms') {
            [double[]]$times = @(foreach ($stage in $group.Group) {
                if ($null -ne $stage[$name]) { $stage[$name] }
            })
            [array]::Sort($times)
            $row[$name] = [ordered]@{
                count=$times.Count
                p95_ms=if ($times.Count) { $times[[Math]::Ceiling(0.95 * $times.Count) - 1] }
            }
        }
        $summary[$group.Name] = $row
    }
    return $summary
}

# CreateProcess inherits the parent environment only at launch. Always clear
# an inherited setting for ordinary measurements, even when running in CI.
function Invoke-RegisterLaunch($TraceDirectory, [scriptblock]$Launch) {
    $previous = $env:DEBUGTUI_SEARCH_TIMING_DIR
    try {
        $env:DEBUGTUI_SEARCH_TIMING_DIR = $TraceDirectory
        & $Launch
    } finally {
        $env:DEBUGTUI_SEARCH_TIMING_DIR = $previous
    }
}

# Bind only the synchronous input driver, never its process, sibling CPU
# load threads, the debugger or the debugger's service processes.
function Invoke-RegisterDriver([long]$Mask, [scriptblock]$Measure) {
    if (!$Mask) { & $Measure; return }
    $oldMask = [DebugTuiTerminal]::SetCurrentThreadAffinity([IntPtr]$Mask)
    try { & $Measure }
    finally { $null = [DebugTuiTerminal]::SetCurrentThreadAffinity($oldMask) }
}

# An event pair can be cut by either end of a case. Leave such timings null
# rather than attributing partial work or another query's span to this case.
function Get-RegisterStageDuration([long[]]$Starts, [long[]]$Ends, [double]$MillisecondsPerTick) {
    if ($null -eq $Starts -or $null -eq $Ends -or !$Starts.Count -or $Starts.Count -ne $Ends.Count) { return $null }
    $ticks = 0L
    for ($i = 0; $i -lt $Starts.Count; $i++) {
        if ($Ends[$i] -lt $Starts[$i] -or ($i -and $Starts[$i] -lt $Ends[$i-1])) { return $null }
        $ticks += $Ends[$i] - $Starts[$i]
    }
    return [Math]::Round($ticks * $MillisecondsPerTick, 4)
}

# Pair on the full QPC timeline before clipping. A size query, write or flush
# can straddle two searches, or finish after the reader sees the result.
# Never invent the end of a span truncated by the trace limit.
function Get-RegisterStageWindows($Samples, $Events) {
    $windows = @(foreach ($sample in $Samples) { @{} })
    if (!$windows.Count) { return }
    $pairs = @{ paint='compose'; terminal_size='terminal_size_done'; write='write_done'; flush='flush_done' }
    $open = @{}
    $index = 0
    foreach ($event in $Events) {
        $name = $event.event
        if ($pairs.ContainsKey($name)) {
            $open[$pairs[$name]] = $event
            if ($name -eq 'paint') { $open.paint_done = $event }
        } elseif ($open.ContainsKey($name)) {
            $startEvent = $open[$name]
            $open.Remove($name)
            if ($name -in 'write_done','flush_done' -and
                ([string]$startEvent.batch -ne [string]$event.batch -or
                 [string]$startEvent.keys -ne [string]$event.keys)) { continue }
            $from = [long]$startEvent.q
            $to = [long]$event.q
            while ($index + 1 -lt $Samples.Count -and $Samples[$index+1].start -le $to) { $index++ }
            for ($i = $index; $i -ge 0 -and $Samples[$i].finish -ge $from; $i--) {
                $left = [Math]::Max([long]$Samples[$i].start, $from)
                $right = [Math]::Min([long]$Samples[$i].finish, $to)
                if ($right -ge $left) {
                    $windows[$i][$name] += [Math]::Round(($right - $left) * 1000.0 / $Samples[$i].frequency, 4)
                    # Keep the actual ends, even for frames extending beyond the
                    # result. The first filter input is identified in the next pass.
                    if ($Samples[$i].separate -and $name -in 'paint_done','flush_done') {
                        $key = $name + '_ends'
                        if (!$windows[$i][$key]) { $windows[$i][$key] = @{} }
                        $windows[$i][$key][$from] = $to
                    }
                }
            }
        }
    }
    return $windows
}

# Exclude the opening frame. Count only work started strictly between
# first visible Find and the first input after the filter send began.
function Get-RegisterFindWork($Sample, $Marks, $Window, $FilterAt) {
    $stats = @{find_wait_ms=$null; find_paint_count=$null; find_flush_count=$null; find_paint_ms=$null; find_flush_ms=$null}
    if (!$Sample.separate -or !$Sample.find -or !$Sample.sent -or $null -eq $FilterAt -or
        $Sample.find -lt $Sample.start -or $Sample.find -gt $Sample.sent -or
        $FilterAt -lt $Sample.sent -or $FilterAt -gt $Sample.finish) { return $stats }
    $ms = 1000.0 / $Sample.frequency
    $stats.find_wait_ms = [Math]::Round(($FilterAt - $Sample.find) * $ms, 4)
    foreach ($name in 'paint','flush') {
        $ends = $Window[$name + '_done_ends']
        $count = 0
        $ticks = 0L
        $complete = $true
        foreach ($start in $Marks[$name]) {
            if ($start -le $Sample.find -or $start -ge $FilterAt) { continue }
            $count++
            if (!$ends -or !$ends.ContainsKey($start)) { $complete = $false; continue }
            $ticks += [Math]::Min([long]$FilterAt, [long]$ends[$start]) - $start
        }
        $stats["find_${name}_count"] = $count
        if ($complete) { $stats["find_${name}_ms"] = [Math]::Round($ticks * $ms, 4) }
    }
    return $stats
}

# Split only a wait that crosses the final commit's deadline. These are UI
# loop boundaries. A late return alone cannot establish OS thread readiness.
function Get-RegisterReadWaitTiming($Events, [double]$MillisecondsPerTick) {
    $row = [ordered]@{deadline_wait_return_ms=$null; deadline_after_wake_ms=$null; due_dispatch_ms=$null}
    $deadline = $wait = $crossing = $due = $request = $null
    foreach ($event in $Events) {
        $q = [long]$event.q
        switch ($event.event) {
            enter {
                if ($null -ne $request) { return $row }
                $deadline = $q + [Math]::Round(30.0 / $MillisecondsPerTick)
                $wait = $crossing = $due = $null
            }
            wait { $wait = $q }
            { $_ -in 'timeout','wake' } {
                if ($null -ne $deadline -and $null -ne $wait -and $wait -le $deadline -and
                    $deadline -lt $q -and $null -eq $due) {
                    $crossing = $q
                }
                $wait = $null
            }
            due {
                if ($null -ne $deadline -and $null -eq $request) { $due = $q }
            }
            request {
                if ($null -ne $request -or $null -eq $due -or $due -lt $deadline -or $q -lt $due) { return $row }
                $request = $q
            }
        }
    }
    if ($null -ne $request) {
        $row.due_dispatch_ms = Get-RegisterStageDuration $due $request $MillisecondsPerTick
        if ($null -ne $crossing -and $crossing -le $due) {
            $row.deadline_wait_return_ms = Get-RegisterStageDuration $deadline $crossing $MillisecondsPerTick
            $row.deadline_after_wake_ms = Get-RegisterStageDuration $crossing $due $MillisecondsPerTick
        }
    }
    return $row
}

# A save may span multiple queries, or happen entirely after the final frame.
# Intersect half-open QPC intervals. Overlap does not imply a blocked UI.
function Get-RegisterPreferenceOverlap($Samples, [long]$Start, [long]$Finish) {
    foreach ($sample in $Samples) {
        # A save-only test passes process metadata without any search interval.
        if (!([pscustomobject]$sample).psobject.Properties['start']) { continue }
        $left = [Math]::Max($Start, [long]$sample.start)
        $right = [Math]::Min($Finish, [long]$sample.finish)
        if ($right -gt $left) {
            [ordered]@{id=$sample.id; overlap_ms=[Math]::Round(($right-$left)*1000.0/$sample.frequency, 4)}
        }
    }
}

# Rows are grouped by save ID, independent of input batch and frame IDs.
# Do not close a clipped save using the end of a query or a later save.
function Get-RegisterPreferenceSave($Samples, $Rows) {
    $ms = 1000.0 / $Samples[0].frequency
    $save = [ordered]@{
        id=[long]$Rows[0].batch; kind=$null; result='incomplete'
        start=$null; finish=$null; elapsed_ms=$null; lock_ms=$null
        retry_count=$null; retry_wait_ms=$null; replace_errors=@(); verify_errors=@()
        changed=$false; waits=@(); overlap=@()
    }
    $pending = $null
    $waitTicks = 0L
    $last = ''
    $q = 0L
    foreach ($event in $Rows) {
        $previous = $q
        $value = 0L
        if (![long]::TryParse($event.q, [ref]$q) -or $q -lt $previous -or
            ![long]::TryParse($event.keys, [ref]$value) -or $value -lt 0) { return $save }
        switch ($event.event) {
            pref_begin {
                if ($last -or $value -notin 1,2,3) { return $save }
                $save.kind = ('register','ui','watch')[$value-1]
                $save.start = $q
            }
            pref_locked {
                if ($last -ne 'pref_begin') { return $save }
                $save.lock_ms = [Math]::Round(($q-$save.start)*$ms, 4)
            }
            pref_sync {
                if ($last -ne 'pref_locked') { return $save }
            }
            pref_replace {
                if ($last -notin 'pref_sync','pref_retry_wake' -or $value -ne $save.waits.Count) { return $save }
            }
            pref_replace_error {
                if ($last -ne 'pref_replace') { return $save }
                $save.replace_errors += $value
            }
            pref_retry_wait {
                if ($last -notin 'pref_replace_error','pref_verify_error') { return $save }
                $pending = [ordered]@{retry=$save.waits.Count+1; start=$q; planned_ms=$value}
            }
            pref_retry_wake {
                if ($last -ne 'pref_retry_wait' -or $value -ne $pending.retry) { return $save }
                $pending.finish = $q
                $waitTicks += $q - $pending.start
                $pending.actual_ms = [Math]::Round(($q-$pending.start)*$ms, 4)
                $pending.overlap = @(Get-RegisterPreferenceOverlap $Samples $pending.start $q)
                $save.waits += $pending
                $pending = $null
            }
            pref_verify_error {
                if ($last -ne 'pref_retry_wake') { return $save }
                $save.verify_errors += $value
            }
            pref_changed {
                if ($last -ne 'pref_retry_wake') { return $save }
                $save.changed = $true
            }
            pref_saved { if ($last -ne 'pref_replace') { return $save } }
            pref_unchanged { if ($last -ne 'pref_locked') { return $save } }
            pref_failed {
                if ($last -notin 'pref_begin','pref_locked','pref_sync','pref_replace_error','pref_verify_error','pref_changed') { return $save }
            }
            default { return $save }
        }
        $last = $event.event
    }
    if ($last -in 'pref_saved','pref_unchanged','pref_failed' -and $value -eq $save.waits.Count) {
        $save.result = $last.Substring(5)
        $save.finish = $q
        $save.elapsed_ms = [Math]::Round(($q-$save.start)*$ms, 4)
        $save.retry_count = $save.waits.Count
        $save.retry_wait_ms = [Math]::Round($waitTicks*$ms, 4)
        $save.overlap = @(Get-RegisterPreferenceOverlap $Samples $save.start $q)
    }
    return $save
}

function Get-RegisterPreferenceSummary([object[]]$Samples, $Events) {
    $first = $Samples[0]
    if ($first.frequency -le 0) { throw 'Missing preference timing frequency' }
    $summary = [ordered]@{
        round=$first.round; pid=$first.pid; frequency=$first.frequency
        status='missing'; supported=$false; save_count=$null; saved_count=$null
        unchanged_count=$null; failed_count=$null; retry_count=$null; retry_wait_ms=$null
        replace_errors=$null; saves=@()
    }
    if (!$Events.Count) { return $summary }
    $batches = [ordered]@{}
    $complete = $Events.Count -lt 65536
    foreach ($e in $Events) {
        if ($e.event -eq 'pref_trace') {
            $summary.supported = $true
        } elseif ($e.event -like 'pref_*') {
            $id = [string]$e.batch
            if ($id -notmatch '^[1-9]\d*$') { $complete = $false; continue }
            $batches[$id] += @($e)
        }
    }
    if (!$summary.supported) { $summary.status = 'unsupported'; return $summary }
    $summary.status = 'incomplete'
    $summary.saves = @(foreach ($batch in $batches.Values) { Get-RegisterPreferenceSave $Samples $batch })
    if (!$complete -or ($summary.saves.Count -and $summary.saves.result -contains 'incomplete')) { return $summary }
    $summary.status = 'complete'
    $summary.save_count = $summary.saves.Count
    $summary.saved_count = $summary.unchanged_count = $summary.failed_count = $summary.retry_count = 0
    $summary.replace_errors = @()
    $waitTicks = 0L
    foreach ($save in $summary.saves) {
        $summary[$save.result + '_count']++
        $summary.retry_count += $save.retry_count
        $summary.replace_errors += $save.replace_errors
        foreach ($wait in $save.waits) { $waitTicks += $wait.finish - $wait.start }
    }
    $summary.retry_wait_ms = [Math]::Round($waitTicks*1000.0/$first.frequency, 4)
    return $summary
}

# A legacy trace combines WAIT_TIMEOUT, WAIT_FAILED and unrecognised return
# codes as timer_fallback. Do not report those as identified timeouts.
function Get-RegisterTimerCounts($Marks, [bool]$Detailed) {
    $counts = [ordered]@{}
    foreach ($kind in 'arm','event','elapsed','input','timeout','failed','unexpected','condvar','late','fallback') {
        $name = "timer_$kind"
        $supported = $kind -in 'arm','event','elapsed' -or
            ($Detailed -and $kind -ne 'fallback') -or (!$Detailed -and $kind -eq 'fallback')
        $counts[$name + '_count'] = if ($Marks.Count -and $supported) {
            if ($Marks[$name] -is [int]) { $Marks[$name] } else { $Marks[$name].Count }
        }
    }
    return $counts
}

# Include startup and inter-query waits. A wait armed before a search can
# return during it, so do not sum the per-query counts.
function Get-RegisterTimerSummary($Sample, $Events, [bool]$Detailed) {
    $counts = @{}
    foreach ($event in $Events) {
        if ($event.event -like 'timer_*') { $counts[$event.event] += 1 }
    }
    [ordered]@{
        round=$Sample.round; pid=$Sample.pid; wait_details=$Detailed
    } + (Get-RegisterTimerCounts $counts $Detailed)
}

# Measure a single ordered delivery. Notification and send completion can be
# recorded after the receiver has started; those are not causal boundaries.
function Get-RegisterDeliveryTiming($Marks, [double]$MillisecondsPerTick) {
    $result = [ordered]@{
        store_accepted_ms=$null; store_publish_ms=$null; publish_snapshot_ms=$null
        snapshot_accepted_ms=$null; snapshot_build_ms=$null; snapshot_assign_ms=$null
    }
    if ($Marks.request.Count -ne 1 -or $Marks.store.Count -ne 1 -or $Marks.accepted.Count -ne 1) {
        return $result
    }
    $start = $Marks.store[0]
    $end = $Marks.accepted[0]
    if ($Marks.request[0] -gt $start -or $start -gt $end) { return $result }
    $result.store_accepted_ms = Get-RegisterStageDuration $start $end $MillisecondsPerTick
    if ($Marks.publish.Count -ne 1 -or $Marks.snapshot.Count -ne 1) { return $result }
    $publish = $Marks.publish[0]
    $snapshot = $Marks.snapshot[0]
    if ($publish -lt $start -or $snapshot -lt $publish -or $end -lt $snapshot) { return $result }
    $result.store_publish_ms = Get-RegisterStageDuration $start $publish $MillisecondsPerTick
    $result.publish_snapshot_ms = Get-RegisterStageDuration $publish $snapshot $MillisecondsPerTick
    $result.snapshot_accepted_ms = Get-RegisterStageDuration $snapshot $end $MillisecondsPerTick
    if ($Marks.snapshot_built.Count -eq 1 -and $Marks.snapshot_built[0] -le $snapshot) {
        $result.snapshot_build_ms = Get-RegisterStageDuration $publish $Marks.snapshot_built $MillisecondsPerTick
    }
    if ($Marks.snapshot_assigned.Count -eq 1 -and $Marks.snapshot_assigned[0] -le $end) {
        $result.snapshot_assign_ms = Get-RegisterStageDuration $snapshot $Marks.snapshot_assigned $MillisecondsPerTick
    }
    return $result
}

# The time window also works with older binaries. It may include a later
# batch (e.g. Home) already queued before the UI commits Enter. Only the ID
# of the key dequeued immediately before Enter can identify its own batch.
function Get-RegisterInputTiming($Sample, $Inputs, $Enter, $Ms) {
    $row = [ordered]@{
        filter_batch_count=$null; submit_last_input_ms=$null; last_input_enter_ms=$null
        commit_batch=$null; commit_keys=$null; commit_batch_count=$null; commit_input_ms=$null
        commit_input_dequeue_ms=$null; commit_ring_dequeue_ms=$null; commit_dequeue_enter_ms=$null
    }
    if (!$Sample.sent -or !$Enter) { return $row }
    $published = @{}
    $last = $key = $null
    $count = 0
    # QPC can tie across adjacent events. Stop at the actual last Enter
    # record and exclude keys consumed later, even with the same tick.
    $end = $Inputs.Count - 1
    while ($end -ge 0 -and $Inputs[$end].event -ne 'enter') { $end-- }
    for ($i=0; $i -lt $end; $i++) {
        $event = $Inputs[$i]
        $at = [long]$event.q
        if ($at -lt $Sample.sent -or $at -gt $Enter) { continue }
        $id = [uint64]$event.batch
        switch ($event.event) {
            input {
                $last = $at
                $count++
                if ($id) { $published[$id] = @{ at=$at; keys=[int]$event.keys; number=$count } }
            }
            ring {
                if ($published[$id]) { $published[$id].ring = $at }
            }
            dequeue { $key = $event }
            enter { $key = $null }
        }
    }
    if (!$count) { return $row }
    $row.filter_batch_count = $count
    $row.submit_last_input_ms = Get-RegisterStageDuration $Sample.sent $last $Ms
    $row.last_input_enter_ms = Get-RegisterStageDuration $last $Enter $Ms
    if (!$key) { return $row }
    $batch = $published[[uint64]$key.batch]
    if (!$batch -or !$batch.keys -or $batch.keys -ne [int]$key.keys -or $batch.at -gt [long]$key.q) { return $row }
    $row.commit_batch = [uint64]$key.batch
    $row.commit_keys = $batch.keys
    $row.commit_batch_count = $batch.number
    $row.commit_input_ms = Get-RegisterStageDuration $Sample.sent $batch.at $Ms
    $row.commit_input_dequeue_ms = Get-RegisterStageDuration $batch.at $key.q $Ms
    $row.commit_dequeue_enter_ms = Get-RegisterStageDuration $key.q $Enter $Ms
    if ($batch.ring) { $row.commit_ring_dequeue_ms = Get-RegisterStageDuration $batch.ring $key.q $Ms }
    return $row
}

# The writer can still be flushing an older diff when the UI submits another.
# Associate a paint with its output solely via the tagged submission. A later
# empty paint or queued frame cannot replace a write that reached ConPTY.
# Multiple writes after the same boundary are ambiguous without a frame ID
# in the pipe itself. In that case keep only the independent reader clocks.
function Get-RegisterQueuedFrame($Events, $First, $Received) {
    if ($null -eq $First -or !$Received) { return @{} }
    $next = @{frame_begin='write'; write='write_done'; write_done='flush'; flush='flush_done'; flush_done='frame_done'}
    $pending = @{}
    $paint = $frame = $null
    for ($i=$First; $i -lt $Events.Count; $i++) {
        $event = $Events[$i]
        $q = [long]$event.q
        if ($q -gt $Received) { break }
        $name = $event.event
        if ($name -eq 'paint') { $paint = @{paint=@($q)}; continue }
        if ($name -eq 'paint_done') { $paint = $null; continue }
        if ($name -in 'diff','diff_done','encode','encode_done') {
            if ($paint) { $paint[$name] += @($q) }
            continue
        }
        $id = [string]$event.batch
        if ($name -eq 'frame_join') {
            # The busy submission can precede the acceptance boundary. It
            # contributes bytes, but has no independent physical write.
            if (!$paint -or !$id -or [long]$event.keys -le 0 -or $paint.joined) { return @{} }
            if ($pending.ContainsKey($id)) {
                if ($pending[$id].next -ne 'frame_begin' -or
                    $pending[$id].frame_bytes -ne [long]$event.keys) { return @{} }
                $pending.Remove($id)
            }
            $paint.joined = [uint64]$id
            $paint.prefix = [long]$event.keys
        } elseif ($name -eq 'frame_submit') {
            if (!$paint -or !$id -or [long]$event.keys -le 0 -or $pending.ContainsKey($id)) { return @{} }
            if ($paint.joined -and ([uint64]$id -ne $paint.joined + 1 -or [long]$event.keys -le $paint.prefix)) { return @{} }
            $paint.frame_id = [uint64]$id
            $paint.frame_bytes = [long]$event.keys
            $paint.frame_submit = @($q)
            $paint.next = 'frame_begin'
            $pending[$id] = $paint
            $paint = $null
        } elseif (($next.ContainsKey($name) -or $name -eq 'frame_done') -and $pending.ContainsKey($id)) {
            $submitted = $pending[$id]
            if ($name -ne $submitted.next -or [long]$event.keys -ne $submitted.frame_bytes) { return @{} }
            $submitted[$name] = @($q)
            $submitted.next = $next[$name]
            if ($name -eq 'write') {
                if ($frame) { return @{} }
                $frame = $submitted
            }
        }
    }
    if ($frame) { return $frame }
    return @{}
}

# Attribute only the final paint following the search commit/accept or Find
# open. The two frames have separate reader clocks. A write can still be in
# progress at read time. Do not subtract a stale return from another frame.
function Get-RegisterFrameTiming($Frame, $InputAt, $Sent, $Received, $Visible, $Ms) {
    $row = @{
        app_ms=$null; encode_write_ms=$null; app_write_ms=$null; submit_write_ms=$null
        write_receive_ms=$null; reader_visible_ms=$null
        app_write_start_ms=$null; write_start_receive_ms=$null
        frame_id=$Frame.frame_id; frame_bytes=$Frame.frame_bytes
        output_queue_ms=Get-RegisterStageDuration $Frame.frame_submit $Frame.frame_begin $Ms
        output_worker_ms=Get-RegisterStageDuration $Frame.frame_begin $Frame.frame_done $Ms
    }
    if (!$Received) { return $row }
    $row.reader_visible_ms = Get-RegisterStageDuration $Received $Visible $Ms
    $write = Get-RegisterStageDuration $Frame.write $Frame.write_done $Ms
    if ($null -ne $write) {
        $row.write_receive_ms = Get-RegisterStageDuration $Frame.write_done[-1] $Received $Ms
    }
    if (!$InputAt -or !$Frame.write -or $Frame.encode.Count -ne 1 -or $Frame.encode_done.Count -ne 1 -or
        $InputAt -gt $Frame.paint[0] -or $Frame.encode_done[0] -lt $Frame.encode[0] -or
        $Frame.write[0] -lt $Frame.encode_done[0]) { return $row }
    $row.app_ms = Get-RegisterStageDuration $InputAt $Frame.encode[0] $Ms
    # WriteConsoleW may still be returning after ConPTY has the value. Keep
    # a separate split at write entry without inventing an end timestamp.
    $row.app_write_start_ms = Get-RegisterStageDuration $InputAt $Frame.write[0] $Ms
    $row.write_start_receive_ms = Get-RegisterStageDuration $Frame.write[0] $Received $Ms
    if ($null -eq $write) { return $row }
    $end = $Frame.write_done[-1]
    $row.encode_write_ms = Get-RegisterStageDuration $Frame.encode[0] $end $Ms
    $row.app_write_ms = Get-RegisterStageDuration $InputAt $end $Ms
    $row.submit_write_ms = Get-RegisterStageDuration $Sent $end $Ms
    return $row
}

# The reader may already be waiting at submission. A released key or an
# empty wake can start another wait before any batch reaches the UI.
# Pair before clipping and add ticks before rounding. Unknown or truncated
# stages have no duration. An untaken branch has a measured count of zero.
function Get-RegisterConsoleTiming($Sample, $Console, $FilterAt, $Acks, $Ms) {
    $row = [ordered]@{}
    foreach ($stage in 'console_wait','console_peek','console_take','fallback_read') {
        $row["${stage}_ms"] = $row["${stage}_count"] = $null
        if (!$Console.Count) { continue }
        $starts = $Console[$stage]
        $ends = $Console[$stage + '_done']
        if ($starts.Count -ne $ends.Count) { continue }
        $count = 0
        $ticks = 0L
        for ($i=0; $i -lt $starts.Count; $i++) {
            if ($ends[$i] -lt $starts[$i] -or ($i -and $starts[$i] -lt $ends[$i-1])) {
                $count = $null
                break
            }
            if ($ends[$i] -lt $Sample.sent) { continue }
            $ticks += $ends[$i] - [Math]::Max([long]$Sample.sent, $starts[$i])
            $count++
        }
        $row["${stage}_count"] = $count
        if ($count) { $row["${stage}_ms"] = [Math]::Round($ticks * $Ms, 4) }
    }
    $row.preference_ack_count = if ($Console.Count -or $Acks.Count) { $Acks.Count }
    $row.filter_preference_ack_count = if ($FilterAt -and $null -ne $row.preference_ack_count) {
        @($Acks | Where-Object { $_ -ge $Sample.sent -and $_ -le $FilterAt }).Count
    }
    return $row
}

# The Rust trace and Stopwatch share the Windows QPC clock. Both input lists
# are chronological within a single round and process.
function Get-RegisterStageSummary($Samples, $Events, [bool]$DetailedTimers = $false) {
    $windows = @(Get-RegisterStageWindows $Samples $Events)
    $queuedOutput = $false
    foreach ($event in $Events) {
        if ($event.event -in 'frame_submit','frame_begin','frame_done' -or
            ($event.event -in 'write','write_done','flush','flush_done' -and [string]$event.batch)) {
            $queuedOutput = $true
            break
        }
    }
    $cursor = 0
    $read = $readDone = $batch = $batchDone = $null
    $console = @{}
    for ($index = 0; $index -lt $Samples.Count; $index++) {
        $sample = $Samples[$index]
        $window = $windows[$index]
        $ms = 1000.0 / $sample.frequency
        $marks = @{}
        $frame = @{}
        $opening = @{}
        $inputs = [Collections.Generic.List[object]]::new()
        $readWait = [Collections.Generic.List[object]]::new()
        $afterOpen = $afterResult = $null
        $readMs = $batchMs = $filterInput = $filterAt = $null
        $filterConsole = $null
        while ($cursor -lt $Events.Count -and [long]$Events[$cursor].q -le $sample.finish) {
            $event = $Events[$cursor++]
            if ($event.event -like 'pref_*') { continue }
            $q = [long]$event.q
            # Keep complete pairs across case boundaries. Only publication
            # ends a batch, not input_read_done or a release-only wake.
            if ($event.event -match '^(console_wait|console_peek|console_take|fallback_read)(_done)?$') {
                if (!$console[$event.event]) { $console[$event.event] = [Collections.Generic.List[long]]::new() }
                $console[$event.event].Add($q)
            }
            # The input reader usually starts blocking before the first key.
            # Time only the read and batch that produced the first input,
            # excluding idle time before the send and waits for later keys.
            switch ($event.event) {
                input_read { $read = $q; $readDone = $batch = $batchDone = $null }
                input_read_done { $readDone = $q }
                input_batch { $batch = $q; $batchDone = $null }
                input_batch_done { $batchDone = $q }
                input {
                    if ($q -ge $sample.start -and !$marks.input) {
                        if ($null -ne $read -and $readDone -ge $sample.start) {
                            $readMs = Get-RegisterStageDuration ([Math]::Max($read,[long]$sample.start)) $readDone $ms
                        }
                        if ($null -ne $batch -and $batchDone -ge $sample.start) {
                            $batchMs = Get-RegisterStageDuration ([Math]::Max($batch,[long]$sample.start)) $batchDone $ms
                        }
                    }
                    if ($null -eq $filterInput -and $null -ne $sample.sent -and $q -ge $sample.sent) {
                        $filterAt = $q
                        $filterInput = Get-RegisterStageDuration $sample.sent $q $ms
                        $filterConsole = $console
                    }
                    $console = @{}
                    $read = $readDone = $batch = $batchDone = $null
                }
            }
            if ($q -lt $sample.start) { continue }
            if ($event.event -in 'input','ring','dequeue','enter') { $inputs.Add($event) }
            if ($event.event -in 'enter','wait','wake','timeout','due','request') { $readWait.Add($event) }
            if (!$marks.ContainsKey($event.event)) { $marks[$event.event] = [Collections.Generic.List[long]]::new() }
            $marks[$event.event].Add($q)
            if ($queuedOutput) {
                # Use event order for tied QPC ticks. Ignore previews and any
                # earlier commits in a burst, even if they emitted several frames.
                if ($event.event -eq 'open' -and $q -le $sample.find_received) { $afterOpen = $cursor }
                if ($marks.enter -and $event.event -in 'enter','accepted' -and $q -le $sample.received) {
                    $afterResult = $cursor
                }
                continue
            }
            # ConPTY can deliver output before write/flush returns. Restrict
            # the output spans to the last post-commit paint at read time.
            # Never borrow an earlier write_done for a partial or empty paint.
            if ($sample.find_received -and $q -le $sample.find_received -and $marks.open) {
                if ($event.event -in 'open','paint') { $opening = @{} }
                if ($event.event -eq 'paint' -or $opening.paint) {
                    if (!$opening.ContainsKey($event.event)) { $opening[$event.event] = [Collections.Generic.List[long]]::new() }
                    $opening[$event.event].Add($q)
                }
            } elseif ($sample.received -and $q -le $sample.received -and $marks.enter) {
                if ($event.event -in 'enter','accepted','paint') { $frame = @{} }
                if ($event.event -eq 'paint' -or $frame.paint) {
                    if (!$frame.ContainsKey($event.event)) { $frame[$event.event] = [Collections.Generic.List[long]]::new() }
                    $frame[$event.event].Add($q)
                }
            }
        }
        if ($queuedOutput) {
            $opening = Get-RegisterQueuedFrame $Events $afterOpen $sample.find_received
            $frame = Get-RegisterQueuedFrame $Events $afterResult $sample.received
        }
        $enterDue = $null
        if ($marks.enter -and $marks.due) {
            # A burst can replace the pending deadline. Only the last commit
            # and a subsequent release can measure its actual merge delay.
            $enterDue = Get-RegisterStageDuration $marks.enter[-1] $marks.due[-1] $ms
        }
        $present = $marks.Count -gt 0
        $enter = if ($marks.enter) { $marks.enter[-1] }
        # A trace cut off during a real read may contain only a pending
        # frame. It must not be presented as the accepted value's output.
        if ($marks.request -and $marks.request[-1] -ge $enter -and
            (!$marks.accepted -or $marks.accepted[-1] -lt $marks.request[-1])) { $frame = @{} }
        $write = Get-RegisterStageDuration $frame.write $frame.write_done $ms
        $flush = Get-RegisterStageDuration $frame.flush $frame.flush_done $ms
        $openingAt = if ($marks.input) { $marks.input[0] }
        $find = Get-RegisterFrameTiming $opening $openingAt $sample.start $sample.find_received $sample.find $ms
        $result = Get-RegisterFrameTiming $frame $filterAt $sample.sent $sample.received $sample.finish $ms
        $row = [ordered]@{
            round=$sample.round; pid=$sample.pid; id=$sample.id; kind=$sample.kind; available=$present
            find_app_write_ms=$find.app_write_ms
            find_app_write_start_ms=$find.app_write_start_ms
            find_write_start_receive_ms=$find.write_start_receive_ms
            find_write_receive_ms=$find.write_receive_ms
            find_reader_visible_ms=$find.reader_visible_ms
            find_driver_ms=$sample.find_driver_ms
            find_frame_id=$find.frame_id
            find_frame_bytes=$find.frame_bytes
            find_output_queue_ms=$find.output_queue_ms
            find_output_worker_ms=$find.output_worker_ms
            find_output_write_ms=Get-RegisterStageDuration $opening.write $opening.write_done $ms
            find_output_flush_ms=Get-RegisterStageDuration $opening.flush $opening.flush_done $ms
            frame_id=$result.frame_id
            frame_bytes=$result.frame_bytes
            output_queue_ms=$result.output_queue_ms
            output_worker_ms=$result.output_worker_ms
            observer_poll_ms=$sample.poll_ms
            app_ms=$result.app_ms
            encode_write_ms=$result.encode_write_ms
            app_write_ms=$result.app_write_ms
            app_write_start_ms=$result.app_write_start_ms
            write_start_receive_ms=$result.write_start_receive_ms
            submit_write_ms=$result.submit_write_ms
            reader_visible_ms=$result.reader_visible_ms
            send_input_ms=if ($marks.input) { Get-RegisterStageDuration $sample.start $marks.input[0] $ms }
            filter_input_ms=$filterInput
            input_read_ms=$readMs
            input_batch_ms=$batchMs
            # The first input may be consumed without sleeping. A wake from
            # another producer outside this interval cannot time this key.
            input_dequeue_ms=if ($marks.input -and $marks.dequeue) {
                Get-RegisterStageDuration $marks.input[0] $marks.dequeue[0] $ms
            }
            ring_dequeue_ms=if ($marks.input -and $marks.ring -and $marks.dequeue -and
                $marks.input[0] -le $marks.ring[0]) {
                Get-RegisterStageDuration $marks.ring[0] $marks.dequeue[0] $ms
            }
            ring_wake_ms=if ($marks.ring -and $marks.wake -and $marks.dequeue -and
                $marks.ring[0] -le $marks.wake[0] -and $marks.wake[0] -le $marks.dequeue[0]) {
                Get-RegisterStageDuration $marks.ring[0] $marks.wake[0] $ms
            }
            timeout_count=if ($present) { $marks.timeout.Count }
            enter_due_ms=$enterDue
            over_30_ms=if ($null -ne $enterDue) { [Math]::Round([Math]::Max(0.0, ($enterDue - 30)), 4) }
            request_worker_ms=Get-RegisterStageDuration $marks.request $marks.worker $ms
            request_accepted_ms=Get-RegisterStageDuration $marks.request $marks.accepted $ms
            accepted_visible_ms=if ($marks.accepted) { Get-RegisterStageDuration $marks.accepted[-1] $sample.finish $ms }
            tcl_ms=Get-RegisterStageDuration $marks.tcl $marks.tcl_done $ms
            caps_ms=Get-RegisterStageDuration $marks.caps $marks.caps_done $ms
            policy_ms=Get-RegisterStageDuration $marks.policy $marks.policy_done $ms
            paint_ms=Get-RegisterStageDuration $marks.paint $marks.paint_done $ms
            paint_compose_ms=$window.compose
            terminal_size_ms=$window.terminal_size_done
            terminal_size_count=if ($present) { $marks.terminal_size.Count }
            terminal_size_cached_count=if ($present) { $marks.terminal_size_cached.Count }
            all_write_ms=$window.write_done
            all_flush_ms=$window.flush_done
            compose_ms=Get-RegisterStageDuration $marks.compose $marks.composed $ms
            diff_ms=Get-RegisterStageDuration $frame.diff $frame.diff_done $ms
            encode_ms=Get-RegisterStageDuration $frame.encode $frame.encode_done $ms
            write_ms=$write
            flush_ms=$flush
            write_receive_ms=$result.write_receive_ms
            flush_receive_ms=if ($null -ne $flush -and $null -ne $write -and $frame.flush[-1] -ge $frame.write_done[-1]) {
                Get-RegisterStageDuration $frame.flush_done[-1] $sample.received $ms
            }
            decode_ms=if ($sample.received -and $sample.decoded) {
                Get-RegisterStageDuration $sample.received $sample.decoded $ms
            }
            feed_ms=if ($sample.decoded) {
                Get-RegisterStageDuration $sample.decoded $sample.finish $ms
            }
            paint_count=if ($present) { $marks.paint.Count }
            empty_count=if ($marks.diff) { $marks.empty.Count }
            caps_count=if ($present) { $marks.caps.Count }
            policy_count=if ($present) { $marks.policy.Count }
            snapshot_count=if ($present) { $marks.snapshot.Count }
            request_count=if ($present) { $marks.request.Count }
            read_checkpoint_count=if ($present) { $marks.read_checkpoint.Count }
            defer_busy_count=if ($present) { $marks.defer_busy.Count }
        }
        $row + (Get-RegisterReadWaitTiming $readWait $ms) +
            (Get-RegisterConsoleTiming $sample $filterConsole $filterAt $marks.preference_ack $ms) +
            (Get-RegisterInputTiming $sample $inputs $enter $ms) + (Get-RegisterDeliveryTiming $marks $ms) +
            (Get-RegisterTimerCounts $marks $DetailedTimers) + (Get-RegisterFindWork $sample $marks $window $filterAt)
    }
}
