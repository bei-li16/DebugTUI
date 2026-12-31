# Offline first-view acceptance checks. Synthetic ConPTY screens and session
# log lines only. No executable, project, probe or temporary files required.
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'test-support/register-first-view.ps1')

function Assert-FirstFrame([string]$Case, [string]$Phase, [string]$Screen, [string]$Expected = '') {
    $actual = Get-FirstRegisterValue -Screen $Screen -Phase $Phase
    if ($Expected) {
        if ($actual -isnot [string] -or $actual -cne $Expected) {
            throw "$Case expected $Expected, received '$actual'"
        }
    } elseif ($null -ne $actual) {
        throw "$Case accepted an incomplete or incorrect frame with '$actual'"
    }
}

function Assert-FirstRead([string]$Case, [string]$Phase, [string]$Value, [string[]]$Lines, [bool]$Expected = $false) {
    $actual = Test-FirstRegisterRead -Lines $Lines -Value $Value -Phase $Phase
    if ($actual -isnot [bool] -or $actual -ne $Expected) {
        throw "$Case expected $Expected, received '$actual'"
    }
}

# In the normal layout an independent source pane occupies the left side.
# Keep the register column aligned while varying the left and right borders.
function New-FirstFrame([string[]]$Rows, [int]$Left) {
    $lines = @(' ◈ DebugTUI   /   DEBUG WORKSPACE      ● STOPPED')
    for ($i = 0; $i -lt $Rows.Count; $i++) {
        $source = ('  ' + (3650 + $i) + ' │ source').PadRight($Left - 2)
        $border = if ($i % 2) { '┃ ' } else { '│ ' }
        $lines += $source + $border + $Rows[$i].PadRight(67) + '│'
    }
    return $lines -join "`n"
}

$r0 = '0x20000ac8'
$cpuid = '0x410fc241'
$fresh = New-FirstFrame @(
    'Name · All          Value                              Size  Access'
    'Total 617  Shown 23  Valid 16'
    '▾ Core'
    '  · R0            = 0x20000AC8                         32    RW'
    '  · R1            = 0x00000000                         32    RW'
) 143
$restored = New-FirstFrame @(
    'Name · All        Value                    Size  Access'
    'Total 617  Shown 1  Valid 1'
    '▾ System'
    '  ▾ SCB and fault status'
    '    ▸ SCB.CPUID = 0x410FC241               32    RO'
) 108

Assert-FirstFrame 'Default core rows' fresh $fresh $r0
Assert-FirstFrame 'First valid core row' fresh ($fresh.Replace('Valid 16','Valid 1')) $r0
Assert-FirstFrame 'Restored CPUID' restored $restored $cpuid
Assert-FirstFrame 'Only group rows visible' restored (($restored -split "`n")[0..4] -join "`n")
Assert-FirstFrame 'Search preview' restored ($restored.Replace('Name · All','Find: SCB.CPUID'))
Assert-FirstFrame 'Unloaded default' fresh ($fresh.Replace('0x20000AC8','Not read'))
Assert-FirstFrame 'R1 cannot stand in for R0' fresh ($fresh.Replace('R0 ','R2 '))
Assert-FirstFrame 'Filtered default' fresh ($fresh.Replace('Shown 23  Valid 16','Shown 1  Valid 1'))
Assert-FirstFrame 'Default has no valid samples' fresh ($fresh.Replace('Valid 16','Valid 0'))
Assert-FirstFrame 'Wrong catalogue' restored ($restored.Replace('Total 617','Total 616'))
Assert-FirstFrame 'Unfiltered restore' restored ($restored.Replace('Shown 1 ','Shown 11 '))
Assert-FirstFrame 'Pending restore' restored ($restored.Replace('Valid 1','Valid 0'))
Assert-FirstFrame 'Another CPU' restored ($restored.Replace('0x410FC241','0x410FC240'))
Assert-FirstFrame 'Wrong register' restored ($restored.Replace('SCB.CPUID','SCB.CPACR'))
Assert-FirstFrame 'Wrong width' restored ($restored.Replace('32    RO','16    RO'))
Assert-FirstFrame 'Wrong access' restored ($restored.Replace('32    RO','32    RW'))
Assert-FirstFrame 'Narrow side pane only shows groups' restored @'
 ◈ DebugTUI     ● STOPPED
  3657 │ code                 │ Name / Value · All     ┃
  3658 │ code                 │ ▾ System               ┃
  3659 │ code                 │   ▾ SCB and fault status│
'@
Write-Output 'PASS first-view default and restored screens, pending rows, filters and invalid values'

$names = '[2026-12-31 23:57:53.802] [+0.520s] [mi>] 24-data-list-register-names'
$request = '[2026-12-31 23:57:53.803] [+0.521s] [mi>] 27-data-list-register-values r 0'
$reply = '[2026-12-31 23:57:53.804] [+0.522s] [mi<] 27^done [["register-values",[[["number","0"],["value","0x20000ac8"]]]]]'
$read = '[2026-12-31 23:57:59.199] [+2.242s] [diagnostic] Memory [core-tcl] target=stm32f4x.cpu endpoint=127.0.0.1:6666 source=project:G:/fixture/debug.toml address=0xe000ed00 bits=32 value=0x410fc241'

Assert-FirstRead 'GDB R0 read' fresh $r0 @($names,$request,$reply) $true
Assert-FirstRead 'No core log' fresh $r0 @()
Assert-FirstRead 'Name index only' fresh $r0 @($names)
Assert-FirstRead 'Unanswered request' fresh $r0 @($request)
Assert-FirstRead 'Unsolicited reply' fresh $r0 @($reply)
Assert-FirstRead 'Reversed messages' fresh $r0 @($reply,$request)
Assert-FirstRead 'Different MI token' fresh $r0 @($request,$reply.Replace('27^done','127^done'))
Assert-FirstRead 'Different requested register' fresh $r0 @($request.Replace('r 0','r 1'),$reply)
Assert-FirstRead 'Different returned register' fresh $r0 @($request,$reply.Replace('"number","0"','"number","1"'))
Assert-FirstRead 'Screen differs from R0' fresh '0x20000ac9' @($request,$reply)
Assert-FirstRead 'CPUID alone cannot prove R0' fresh $r0 @($read)
Assert-FirstRead 'CPUID hardware read' restored $cpuid @($read) $true
Assert-FirstRead 'No restore log' restored $cpuid @()
Assert-FirstRead 'R0 alone cannot prove CPUID' restored $cpuid @($request,$reply)
Assert-FirstRead 'Wrong address' restored $cpuid @($read.Replace('0xe000ed00','0xe000ed04'))
Assert-FirstRead 'Wrong bit count' restored $cpuid @($read.Replace('bits=32','bits=16'))
Assert-FirstRead 'Wrong data' restored $cpuid @($read.Replace($cpuid,'0x410fc240'))
Assert-FirstRead 'Capability summary only' restored $cpuid @('[capabilities] scb.cpuid: Valid raw=0x410fc241 source=mmio:ppb reason=Unknown')
Write-Output 'PASS first-view GDB request and reply pairing, index exclusion and CPUID MMIO evidence'

function Assert-MissingSave([string]$Case, $Events, $Run) {
    try { $null = Get-FirstRegisterSaveTrace $Events $Run 1000 }
    catch { return }
    throw "$Case was accepted without a confirmed preference retry"
}

$run = @{submit_q=70; open_q=340; closing_q=430; quit_q=500}
$trace = ConvertFrom-Csv @'
q,event,batch,keys
100,enter,,
400,pref_begin,3,1
405,pref_replace,3,0
406,pref_replace_error,3,5
407,pref_retry_wait,3,2
435,pref_retry_wake,3,1
436,pref_replace,3,1
437,pref_saved,3,1
'@
$result = Get-FirstRegisterSaveTrace $trace $run 1000
if ($result.batch -ne 3 -or $result.submit_to_enter_ms -ne 30 -or $result.enter_to_begin_ms -ne 300 -or $result.save_ms -ne 37 -or
    $result.retries -ne 1 -or $result.errors.Count -ne 1 -or $result.errors[0] -ne 5) {
    throw 'Incorrect preference retry evidence'
}
Assert-MissingSave 'Quit flush' $trace (@{submit_q=100; quit_q=437})
Assert-MissingSave 'Stale Enter' $trace (@{submit_q=110; quit_q=500})
$trace[0].q = '101'
Assert-MissingSave 'Early preference save' $trace $run
$trace[0].q = '100'
Assert-MissingSave 'Lock after first replacement' $trace (@{submit_q=100; open_q=407; closing_q=430; quit_q=500})
Assert-MissingSave 'Saved during read hold' $trace (@{submit_q=100; open_q=340; closing_q=440; quit_q=500})
$trace[3].batch = '2'
Assert-MissingSave 'Unrelated save failure' $trace $run
$trace[3].batch = '3'
$trace[3].keys = '2'
Assert-MissingSave 'Unrelated OS error' $trace $run
$trace[7].event = 'pref_failed'
Assert-MissingSave 'Persistent sharing conflict' $trace $run
Write-Output 'PASS first-view live save timing, writer batch, sharing conflict and retry checks'
