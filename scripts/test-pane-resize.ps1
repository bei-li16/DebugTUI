# Exercise the actual ConPTY mouse path. Use a dedicated attach-only fixture
# with absolute paths when testing a board. There are no target control keys.
param(
    [string]$Binary = (Join-Path (Split-Path $PSScriptRoot) 'target/debug/debugtui.exe'),
    [string]$ArtifactRoot = (Join-Path (Split-Path $PSScriptRoot) 'artifacts'),
    [string]$ProjectFixture,
    [ValidatePattern('^[A-Za-z0-9_.-]+$')][string]$RegisterQuery,
    [ValidatePattern('^0x[0-9A-Fa-f]+$')][string]$ExpectedValue
)
$ErrorActionPreference = 'Stop'
if ([bool]$RegisterQuery -ne [bool]$ExpectedValue -or ($RegisterQuery -and !$ProjectFixture)) {
    throw 'A register check requires a project fixture, query and expected value together'
}
if (-not ('DebugTuiTerminal' -as [type])) {
    Add-Type -Path (Join-Path (Split-Path $PSScriptRoot) 'tests/conpty.cs')
}
$Binary = (Resolve-Path -LiteralPath $Binary).Path
$out = Join-Path ([IO.Path]::GetFullPath($ArtifactRoot)) ('pane-resize-' + [guid]::NewGuid().ToString('N'))
$null = New-Item -ItemType Directory -Path $out
$project = Join-Path $out 'debug.toml'
$esc = [char]27
$terminal = $null
$report = [ordered]@{
    binary=$Binary; binary_sha256=(Get-FileHash -LiteralPath $Binary).Hash
    script_sha256=(Get-FileHash -LiteralPath $PSCommandPath).Hash
    board_tests_executed=$false; passed=$false; frames=@(); mouse=@()
}

# Use the tab edges as independent geometry witnesses. Vertical handles occupy
# the preceding cell. Horizontal handles are above Watch or on the Console row.
# All coordinates are zero based until they are written to the SGR stream.
function Get-PaneGrid {
    $screen = $terminal.Screen()
    $rows = $screen.TrimEnd("`n").Split("`n")
    $grid = @{
        screen=$screen; rows=$rows; width=$rows[0].Length; height=$rows.Length
        main=-1; right=-1; variables=-1; console=-1; watch=-1
    }
    for ($i=0; $i -lt $rows.Length; $i++) {
        $regs = [regex]::Match($rows[$i], '│(?:System )?Regs│')
        if ($regs.Success) { $grid.main = $regs.Index - 1 }
        $watch = $rows[$i].IndexOf('│Watch│', [StringComparison]::Ordinal)
        if ($watch -ge 0) {
            $grid.watch = $watch
            $grid.right = $watch - 1
            for ($j=$i-1; $j -ge [Math]::Max(0,$i-4); $j--) {
                if ($rows[$j].Contains('━━━')) { $grid.variables = $j; break }
            }
        }
        if ($rows[$i].Contains('›_ Console')) { $grid.console = $i }
    }
    return $grid
}

function Wait-PaneGrid([string]$Name, [scriptblock]$Ready, [int]$Seconds = 6) {
    $clock = [Diagnostics.Stopwatch]::StartNew()
    $matched = $false
    do {
        if ($terminal.WaitForExit(0)) { throw "Exited before $Name with code $($terminal.ExitCode())" }
        $grid = Get-PaneGrid
        # Require two matching samples so partial resize frames cannot pass.
        # The Help modal covers the Console title at 80x24.
        $ok = ($grid.console -ge 0 -or $grid.screen.Contains('Esc close')) -and
            $grid.rows[0].Contains('STOPPED') -and (& $Ready $grid)
        if ($ok -and $matched) {
            $grid.screen | Set-Content -LiteralPath (Join-Path $out "$Name.screen.txt") -Encoding utf8 -NoNewline
            $report.frames += [ordered]@{
                name=$Name; width=$grid.width; height=$grid.height; main=$grid.main
                watch_column=$grid.watch; variables=$grid.variables; console=$grid.console
            }
            return $grid
        }
        $matched = $ok
        Start-Sleep -Milliseconds 40
    } while ($clock.Elapsed.TotalSeconds -lt $Seconds)
    throw "Timed out at $Name. Check failure.screen.txt and the last SGR event in $out"
}

function Send-PaneMouse([int]$Code, [int]$X, [int]$Y, [switch]$Release) {
    $suffix = if ($Release) { 'm' } else { 'M' }
    $sgr = "[<$Code;$($X+1);$($Y+1)$suffix"
    $report.mouse += $sgr
    $terminal.Send("$esc$sgr")
}

function Get-PaneHandle($Grid, [string]$Axis) {
    $position = $Grid[$Axis]
    if ($position -lt 0) { throw "No visible $Axis divider" }
    if ($Axis -in 'main','right') {
        for ($y=0; $y -lt $Grid.console; $y++) {
            if ($Grid.rows[$y][$position] -eq '┃') { return @($position,$y) }
        }
    } else {
        $at = $Grid.rows[$position].IndexOf('━━━', [StringComparison]::Ordinal)
        if ($at -ge 0) { return @(($at+1),$position) }
    }
    throw "No visible drag handle on $Axis at $position"
}

function Invoke-PaneDrag($Before, [string]$Name, [string]$Axis, [int]$Delta) {
    $x,$y = Get-PaneHandle $Before $Axis
    $column = $Axis -in 'main','right'
    $start = $Before[$Axis]
    Send-PaneMouse 0 $x $y
    try {
        foreach ($offset in @([int]($Delta/2),$Delta)) {
            $expected = $start + $offset
            if ($column) { $x = $expected } else { $y = $expected }
            Send-PaneMouse 32 $x $y
            $null = Wait-PaneGrid "$Name-drag-$offset" { param($g) $g[$Axis] -eq $expected }
        }
    } finally {
        Send-PaneMouse 0 $x $y -Release
    }
    # A subsequent move without any button must leave the released split alone.
    Send-PaneMouse 35 ($x+2) ($y+1)
    Start-Sleep -Milliseconds 100
    return Wait-PaneGrid "$Name-released" { param($g) $g[$Axis] -eq ($start + $Delta) }
}

function Reset-PaneHandle($Grid, [string]$Axis) {
    $x,$y = Get-PaneHandle $Grid $Axis
    Send-PaneMouse 2 $x $y
    Send-PaneMouse 2 $x $y -Release
}

try {
    $arguments = '--demo'
    if ($ProjectFixture) {
        $ProjectFixture = (Resolve-Path -LiteralPath $ProjectFixture).Path
        $report.fixture_sha256 = (Get-FileHash -LiteralPath $ProjectFixture).Hash
        Copy-Item -LiteralPath $ProjectFixture -Destination $project
        $text = Get-Content -Raw -LiteralPath $project
        if ($text -cnotmatch '(?ms)^\[session\][ \t]*\r?\n(?:(?!^\[).)*?^on_exit\s*=\s*["'']detach["'']\s*$' -or
            $text -match '(?m)^\s*before_disconnect\s*=' -or
            $text -notmatch '(?m)^elf\s*=\s*["'']([A-Za-z]:/[^"'']+\.elf)["'']\s*$' -or
            !(Test-Path -LiteralPath $Matches[1] -PathType Leaf)) {
            throw 'Use an attach-only fixture with session.on_exit=detach and an existing absolute ELF path'
        }
        $arguments = "--project `"$project`" --log-dir `"$(Join-Path $out 'debug-logs')`""
    } else {
        "version=2`n[ui]`nanimations='off'`n" | Set-Content -LiteralPath $project -Encoding utf8
    }
    $terminal = [DebugTuiTerminal]::new($Binary, $arguments, $out, 144, 48)
    $initial = Wait-PaneGrid 'standard' {
        param($g) $g.main -gt 0 -and $g.right -eq $g.main -and $g.variables -gt 0 -and
            $g.screen.Contains('│Source│') -and $g.screen.Contains('Ctrl+Q Exit')
    } 35
    $report.board_tests_executed = [bool]$ProjectFixture
    $left = Invoke-PaneDrag $initial 'standard-main' main -6
    $watch = Invoke-PaneDrag $left 'standard-variables' variables 2
    Reset-PaneHandle $watch main
    $oneReset = Wait-PaneGrid 'standard-reset-one' {
        param($g) $g.main -eq $initial.main -and $g.variables -eq $watch.variables
    }
    $console = Invoke-PaneDrag $oneReset 'standard-console' console 2
    $terminal.Send("${esc}1")
    $terminal.Send('z')
    $null = Wait-PaneGrid 'zoom' {
        param($g) $g.main -lt 0 -and $g.watch -lt 0 -and $g.screen.Contains('│Source│')
    }
    $terminal.Send('z')
    $null = Wait-PaneGrid 'zoom-restored' {
        param($g) $g.main -eq $console.main -and $g.variables -eq $console.variables -and $g.console -eq $console.console
    }
    $terminal.Send(":layout-reset`r")
    $null = Wait-PaneGrid 'standard-reset-all' {
        param($g) $g.main -eq $initial.main -and $g.variables -eq $initial.variables -and $g.console -eq $initial.console
    }
    $terminal.Send("${esc}1")
    $terminal.Resize(176,24)
    $wide = Wait-PaneGrid 'wide' { param($g) $g.main -gt 0 -and $g.right -gt $g.main }
    $wideLeft = Invoke-PaneDrag $wide 'wide-left' main -4
    $null = Invoke-PaneDrag $wideLeft 'wide-right' right 4

    $terminal.Resize(80,44)
    $stacked = Wait-PaneGrid 'stacked' { param($g) $g.watch -eq 0 -and $g.variables -gt 0 }
    $stackAfter = Invoke-PaneDrag $stacked 'stacked-variables' variables -2
    if ($stackAfter.rows[$stackAfter.variables+1] -match '^─{10}') { throw 'Duplicate divider above Watch' }
    $terminal.Resize(45,12)
    $null = Wait-PaneGrid 'compact' {
        param($g) $g.screen.Contains('│Source│') -and $g.main -lt 0 -and $g.watch -lt 0 -and $g.screen.Contains('Ctrl+Q Exit')
    }
    $terminal.Resize(80,24)
    $null = Wait-PaneGrid 'compact-workspace' { param($g) $g.screen.Contains('│Source│') -and $g.screen.Contains('Ctrl+Q Exit') }
    $terminal.Send('?')
    $null = Wait-PaneGrid 'help-top' { param($g) $g.screen -match 'Esc close\s+1-\d+/\d+' }
    Send-PaneMouse 65 39 10
    $null = Wait-PaneGrid 'wheel-down' { param($g) $g.screen -match 'Esc close\s+4-\d+/\d+' }
    Send-PaneMouse 64 39 10
    $null = Wait-PaneGrid 'wheel-up' { param($g) $g.screen -match 'Esc close\s+1-\d+/\d+' }
    $terminal.Send([string]$esc)
    $terminal.Resize(144,48)
    $null = Wait-PaneGrid 'standard-restored' {
        param($g) $g.main -eq $initial.main -and $g.variables -eq $initial.variables -and
            $g.console -eq $initial.console -and !$g.screen.Contains('Esc close')
    }
    if ($RegisterQuery) {
        # Move across the compact/expanded register table threshold. Match the
        # result on the Inspector side only, never a Console echo or input.
        $terminal.Send("${esc}5")
        $terminal.Send(('s' + [char]21 + $RegisterQuery + [char]13))
        $row = [regex]::Escape($RegisterQuery) + ' += +' + [regex]::Escape($ExpectedValue) + '\b'
        $hasValue = {
            param($g)
            if ($g.main -lt 0 -or $g.variables -le 0) { return $false }
            foreach ($line in $g.rows[0..($g.variables-1)]) {
                if ($line.Substring($g.main+1) -match $row) { return $true }
            }
            return $false
        }
        $compact = Wait-PaneGrid 'register-before' $hasValue 15
        $expanded = Invoke-PaneDrag $compact 'register-expand' main -20
        $null = Wait-PaneGrid 'register-wide' {
            param($g) $g.main -eq $expanded.main -and $g.screen.Contains('Access') -and (& $hasValue $g)
        }
        Reset-PaneHandle $expanded main
        $restored = Wait-PaneGrid 'register-restored' {
            param($g) $g.main -eq $initial.main -and (& $hasValue $g)
        }
        # No frame waits between motion reports. Each release must settle on
        # the last column while keeping the same selected register and value.
        for ($pass=1; $pass -le 6; $pass++) {
            $x,$y = Get-PaneHandle $restored main
            $direction = if ($pass % 2) { -1 } else { 1 }
            $goal = $x + 20*$direction
            Send-PaneMouse 0 $x $y
            for ($step=1; $step -le 20; $step++) {
                Send-PaneMouse 32 ($x + $step*$direction) $y
            }
            Send-PaneMouse 0 $goal $y -Release
            $restored = Wait-PaneGrid "register-burst-$pass" {
                param($g) $g.main -eq $goal -and $g.console -eq $initial.console -and
                    $g.variables -eq $initial.variables -and (& $hasValue $g)
            }
        }
        $report.register = @{ query=$RegisterQuery; value=$ExpectedValue; restored=$true; rapid_drags=6 }
    }
    $terminal.Send([string][char]17)
    if (!$terminal.WaitForExit(15000) -or $terminal.ExitCode() -ne 0) { throw 'Ctrl+Q did not exit cleanly' }
    if ($ProjectFixture -and (Get-FileHash -LiteralPath $ProjectFixture).Hash -ne $report.fixture_sha256) {
        throw 'Original project fixture changed'
    }
    $report.passed = $true
} catch {
    $report.error = $_.Exception.Message
    if ($terminal) {
        $terminal.Screen() | Set-Content -LiteralPath (Join-Path $out 'failure.screen.txt') -Encoding utf8
        if (!$terminal.WaitForExit(0)) {
            $terminal.Send([string][char]17)
            $null = $terminal.WaitForExit(15000)
        }
    }
    throw
} finally {
    if ($terminal) {
        $terminal.Transcript() | Set-Content -LiteralPath (Join-Path $out 'terminal.vt.txt') -Encoding utf8
        $terminal.Dispose()
    }
    $report | ConvertTo-Json -Depth 6 | Set-Content -LiteralPath (Join-Path $out 'report.json') -Encoding utf8
    Write-Output "Report: $out/report.json"
}
