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
        ($Sample.separate -and ($Sample.find -lt $Sample.start -or $Sample.find -gt $Sample.sent))) {
        throw "Invalid clock sequence for $($Sample.id)"
    }
    $ms = 1000.0 / $frequency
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

# The Rust trace and Stopwatch share the Windows QPC clock. Both input lists
# are chronological within a single round and process. Scan the trace once.
function Get-RegisterStageSummary($Samples, $Events) {
    $cursor = 0
    foreach ($sample in $Samples) {
        $ms = 1000.0 / $sample.frequency
        $marks = @{}
        $frame = @{}
        while ($cursor -lt $Events.Count -and [long]$Events[$cursor].q -le $sample.finish) {
            $event = $Events[$cursor++]
            $q = [long]$event.q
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
        [ordered]@{
            round=$sample.round; pid=$sample.pid; id=$sample.id; kind=$sample.kind; available=$present
            # The first input may be consumed without sleeping. A wake from
            # another producer outside this interval cannot time this key.
            input_dequeue_ms=if ($marks.input -and $marks.dequeue) {
                Get-RegisterStageDuration $marks.input[0] $marks.dequeue[0] $ms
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
        }
    }
}
