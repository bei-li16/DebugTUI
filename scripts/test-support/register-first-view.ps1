# Match one frame of the wide F429 register pane, even when source text
# appears to its left. Group headings by themselves are not a loaded row.
function Get-FirstRegisterValue {
    param(
        [Parameter(Mandatory)][string]$Screen,
        [Parameter(Mandatory)][ValidateSet('fresh', 'restored')][string]$Phase
    )
    if ($Screen -match 'Find:') { return }
    $lines = $Screen -split '\r?\n'
    $counts = '^Total +617 +Shown +([2-9]|[1-9]\d+) +Valid +[1-9]\d*\b'
    $row = '^ *[·▸▾]? *R0 += +(0x[0-9a-fA-F]{8}) +32 +RW\b'
    if ($Phase -eq 'restored') {
        $counts = '^Total +617 +Shown +1 +Valid +1\b'
        $row = '^ *[·▸▾]? *SCB\.CPUID += +(0x410fc241) +32 +RO\b'
    }
    for ($i = 0; $i + 2 -lt $lines.Count; $i++) {
        $header = [regex]::Match($lines[$i], 'Name · All +Value +Size +Access\b')
        if (!$header.Success) { continue }
        $column = $header.Index
        if ($lines[$i+1].Length -le $column -or $lines[$i+1].Substring($column) -notmatch $counts) { continue }
        for ($j = $i + 2; $j -lt $lines.Count; $j++) {
            if ($lines[$j].Length -le $column) { break }
            $text = $lines[$j].Substring($column)
            if ($text -match $row) { return $Matches[1].ToLowerInvariant() }
            if ($text -notmatch '^ *▾ ') { break }
        }
    }
}

function Test-FirstRegisterRead {
    param(
        [Parameter(Mandatory)][AllowEmptyCollection()][AllowEmptyString()][string[]]$Lines,
        [Parameter(Mandatory)][string]$Value,
        [Parameter(Mandatory)][ValidateSet('fresh', 'restored')][string]$Phase
    )
    if ($Phase -eq 'restored') {
        return $Value -eq '0x410fc241' -and
            [bool]($Lines -match 'Memory \[core-tcl\].* address=0xe000ed00 bits=32 value=0x410fc241\b')
    }
    $requests = @{}
    foreach ($line in $Lines) {
        if ($line -match '\[mi>\] (\d+)-data-list-register-values r 0\s*$') {
            $requests[$Matches[1]] = $true
        } elseif ($line -match '\[mi<\] (\d+)\^done \[\["register-values",\[\[\["number","0"\],\["value","(0x[0-9a-f]{8})"\]') {
            if ($requests.ContainsKey($Matches[1]) -and $Matches[2] -eq $Value) { return $true }
        }
    }
    return $false
}

# The caller supplies just the writer PID's stage file. Never match across
# processes or credit a retry on shutdown as a successful live save.
function Get-FirstRegisterSaveTrace($Events, $Run, [long]$Frequency, $UiEvents = $Events) {
    $saves = @($Events | Where-Object {
        $_.event -eq 'pref_begin' -and $_.keys -eq '1' -and
        [long]$_.q -ge $Run.submit_q -and [long]$_.q -lt $Run.quit_q
    })
    if ($saves.Count -ne 1) { throw 'Expected a single traced register preference save before exit' }
    $start = $saves[0]
    $enter = @($UiEvents | Where-Object {
        $_.event -eq 'enter' -and [long]$_.q -ge $Run.submit_q -and [long]$_.q -lt [long]$start.q
    })
    if ($enter.Count -ne 1) { throw 'Expected a single committed search before the preference save' }
    $elapsed = ([long]$start.q - [long]$enter[0].q) * 1000.0 / $Frequency
    if ($elapsed -lt 299.95) { throw 'Search preference sent before the 300 ms debounce' }
    $batch = @($Events | Where-Object {
        $_.event -like 'pref_*' -and $_.batch -eq $start.batch -and
        [long]$_.q -ge [long]$start.q -and [long]$_.q -lt $Run.quit_q
    })
    $saved = @($batch | Where-Object { $_.event -in 'pref_saved','pref_failed','pref_unchanged' })
    if ($saved.Count -ne 1 -or $saved[0].event -ne 'pref_saved') {
        throw 'No successful write for the submitted preference before exit'
    }
    $blocked = @($batch | Where-Object { $_.event -eq 'pref_replace_error' })
    if ($Run.open_q) {
        $overlap = @($blocked | Where-Object {
            [int]$_.keys -in 5,32,33 -and [long]$_.q -ge $Run.open_q -and [long]$_.q -le $Run.closing_q
        })
        if (!$overlap.Count -or [int]$saved[0].keys -lt 1 -or [long]$saved[0].q -lt $Run.closing_q) {
            throw 'No confirmed sharing conflict followed by a successful retry after reader release'
        }
    }
    return [ordered]@{
        batch=[long]$start.batch
        submit_to_enter_ms=[Math]::Round(([long]$enter[0].q - $Run.submit_q) * 1000.0 / $Frequency, 3)
        enter_to_begin_ms=[Math]::Round($elapsed, 3)
        save_ms=[Math]::Round(([long]$saved[0].q - [long]$start.q) * 1000.0 / $Frequency, 3)
        errors=@($blocked | ForEach-Object { [int]$_.keys })
        retries=[int]$saved[0].keys
    }
}
