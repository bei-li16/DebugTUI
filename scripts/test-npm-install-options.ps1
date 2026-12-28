# Offline. Simulate only npm install --help, without invoking any install.
$ErrorActionPreference = 'Stop'
$helper = Join-Path $PSScriptRoot 'test-support/npm-install-options.ps1'
$package = '@debugtui/cli'
function npm.cmd {
    if ($args.Count -ne 2 -or $args[0] -cne 'install' -or $args[1] -cne '--help') {
        throw 'Unexpected npm operation'
    }
    $global:LASTEXITCODE = $mockExit
    $mockHelp
}

$mockExit = 0
foreach ($mockHelp in @(
    '[--foreground-scripts] [--ignore-scripts] [--allow-git <all|none|root>]',
    '[--strict-allow-scripts] [--allow-scripts-pending] [--allow-scripts-pin]'
)) {
    $options = @(& $helper -PackageName $package)
    if ($options.Count) { throw "Unexpected option for this npm help text ($mockHelp)" }
}
Write-Output 'PASS older npm and similarly named flags'

foreach ($mockHelp in @(
    '[--allow-scripts <pkg>] [--strict-allow-scripts]',
    '  --allow-scripts=<name>',
    "install`n  --allow-scripts`n  --allow-scripts <pkg>"
)) {
    $options = @(& $helper -PackageName $package)
    if ($options.Count -ne 1 -or $options[0] -cne "--allow-scripts=$package") {
        throw "Expected one package-scoped permission for ($mockHelp)"
    }
}
Write-Output 'PASS supported npm limits permission to one package'

foreach ($mockExit in 0,1) {
    $mockHelp = if ($mockExit) { '[--allow-scripts <pkg>]' } else { '' }
    try { & $helper -PackageName $package; throw 'Probe unexpectedly succeeded' }
    catch { if ($_.Exception.Message -ne 'Cannot inspect npm install options') { throw } }
}
Write-Output 'PASS empty or failed npm help probe'
