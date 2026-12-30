# Screen and timing contract shared by the F429 probe and offline regression.
function Get-RegisterResultPattern([string]$Name) {
    $bits = if ($Name -eq 'NVIC.IPR90') { 8 } else { 32 }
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
            $open[$pairs[$name]] = [long]$event.q
            if ($name -eq 'paint') { $open.paint_done = [long]$event.q }
        } elseif ($open.ContainsKey($name)) {
            $from = $open[$name]
            $to = [long]$event.q
            $open.Remove($name)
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

# A legacy trace combines WAIT_TIMEOUT, WAIT_FAILED and unrecognised return
# codes as timer_fallback. Do not report those as identified timeouts.
function Get-RegisterTimerCounts($Marks, [bool]$Detailed) {
    $counts = [ordered]@{}
    foreach ($kind in 'arm','event','elapsed','timeout','failed','unexpected','condvar','late','fallback') {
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

# The Rust trace and Stopwatch share the Windows QPC clock. Both input lists
# are chronological within a single round and process.
function Get-RegisterStageSummary($Samples, $Events, [bool]$DetailedTimers = $false) {
    $windows = @(Get-RegisterStageWindows $Samples $Events)
    $cursor = 0
    $read = $readDone = $batch = $batchDone = $null
    for ($index = 0; $index -lt $Samples.Count; $index++) {
        $sample = $Samples[$index]
        $window = $windows[$index]
        $ms = 1000.0 / $sample.frequency
        $marks = @{}
        $frame = @{}
        $readMs = $batchMs = $filterInput = $filterAt = $null
        while ($cursor -lt $Events.Count -and [long]$Events[$cursor].q -le $sample.finish) {
            $event = $Events[$cursor++]
            $q = [long]$event.q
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
                    }
                    $read = $readDone = $batch = $batchDone = $null
                }
            }
            if ($q -lt $sample.start) { continue }
            if (!$marks.ContainsKey($event.event)) { $marks[$event.event] = [Collections.Generic.List[long]]::new() }
            $marks[$event.event].Add($q)
            # ConPTY can deliver output before write/flush returns. Restrict
            # the output spans to the last post-commit paint at read time.
            # Never borrow an earlier write_done for a partial or empty paint.
            if ($sample.received -and $q -le $sample.received -and $marks.enter) {
                if ($event.event -in 'enter','accepted','paint') { $frame = @{} }
                if ($event.event -eq 'paint' -or $frame.paint) {
                    if (!$frame.ContainsKey($event.event)) { $frame[$event.event] = [Collections.Generic.List[long]]::new() }
                    $frame[$event.event].Add($q)
                }
            }
        }
        $enterDue = $null
        if ($marks.enter -and $marks.due) {
            # A burst can replace the pending deadline. Only the last commit
            # and a subsequent release can measure its actual merge delay.
            $enterDue = Get-RegisterStageDuration $marks.enter[-1] $marks.due[-1] $ms
        }
        $present = $marks.Count -gt 0
        $write = Get-RegisterStageDuration $frame.write $frame.write_done $ms
        $flush = Get-RegisterStageDuration $frame.flush $frame.flush_done $ms
        $row = [ordered]@{
            round=$sample.round; pid=$sample.pid; id=$sample.id; kind=$sample.kind; available=$present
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
            write_receive_ms=if ($null -ne $write) {
                Get-RegisterStageDuration $frame.write_done[-1] $sample.received $ms
            }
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
        $row + (Get-RegisterDeliveryTiming $marks $ms) + (Get-RegisterTimerCounts $marks $DetailedTimers) + (Get-RegisterFindWork $sample $marks $window $filterAt)
    }
}
