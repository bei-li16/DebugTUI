param(
    [string]$Repository = 'bei-li16/DebugTUI',
    [string]$PreviousVersion,
    [string]$ReleaseTag,
    [string]$LocalAssetsDirectory,
    [string]$PreviousPackage,
    [string]$PreviousPackageSha256
)
$ErrorActionPreference = 'Stop'
$projectRoot = Split-Path $PSScriptRoot
$metadata = Get-Content "$projectRoot\package.json" -Raw | ConvertFrom-Json
$version = $metadata.version
$versionPattern = '^\d+\.\d+\.\d+([+-][0-9A-Za-z.-]+)?$'
if ($ReleaseTag -and $ReleaseTag -ne "v$version") { throw 'Requested release tag differs from package version' }
if ($PreviousVersion -and $PreviousVersion -notmatch $versionPattern) { throw 'Invalid previous release version' }
if ($PreviousPackage -or $PreviousPackageSha256) {
    if (-not $PreviousPackage -or $PreviousPackageSha256 -notmatch '^[0-9a-fA-F]{64}$' -or -not $PreviousVersion) {
        throw 'Local upgrade baseline requires its package, SHA256 and version'
    }
    $PreviousPackage = (Resolve-Path -LiteralPath $PreviousPackage).Path
    if ((Get-FileHash -LiteralPath $PreviousPackage).Hash -ne $PreviousPackageSha256) {
        throw 'Local upgrade baseline SHA256 differs from the verified digest'
    }
}

$mode = if ($LocalAssetsDirectory) { 'local' } else { 'public' }
$evidenceRoot = if ($env:DEBUGTUI_TEST_ARTIFACT_ROOT) { $env:DEBUGTUI_TEST_ARTIFACT_ROOT } else { Join-Path $projectRoot 'artifacts' }
$runRoot = Join-Path $evidenceRoot ("$mode-release-" + (Get-Date -Format yyyyMMdd-HHmmss))
$payload = Join-Path $runRoot ('release-verify-' + [Guid]::NewGuid().ToString('N'))
$prefix = Join-Path $payload 'prefix'
New-Item -ItemType Directory -Path $prefix -Force | Out-Null
$oldConfigDirectory = $env:DEBUGTUI_CONFIG_DIR
$oldNpmCache = $env:npm_config_cache
$userDirectory = Join-Path $runRoot 'user-profile'
$env:DEBUGTUI_CONFIG_DIR = $userDirectory
$env:npm_config_cache = Join-Path $payload 'npm-cache'
try {
    $expectedExe = Join-Path $projectRoot 'bin/debugtui.exe'
    $installOptions = @('--global', '--prefix', $prefix, '--ignore-scripts=false', '--foreground-scripts',
        '--no-audit', '--no-fund')
    $installOptions += @(& "$PSScriptRoot\test-support\npm-install-options.ps1" -PackageName $metadata.name)
    $tagName = "v$version"
    $prerelease = $null
    if ($LocalAssetsDirectory) {
        $assets = (Resolve-Path -LiteralPath $LocalAssetsDirectory).Path
        & python -I "$PSScriptRoot\verify-release-assets.py" --assets $assets
        if ($LASTEXITCODE -ne 0) { throw 'Local release asset verification failed' }
        $download = Join-Path $assets 'debugtui-cli.tgz'
        $packageSource = $download
        $expectedExe = Join-Path $assets "debugtui-windows-x64-$version.exe"
        $installMode = '--offline'
    } else {
        if ($ReleaseTag) {
            $packageSource = "https://github.com/$Repository/releases/download/$ReleaseTag/debugtui-cli.tgz"
            $releaseApi = "https://api.github.com/repos/$Repository/releases/tags/$ReleaseTag"
        } else {
            $packageSource = "https://github.com/$Repository/releases/latest/download/debugtui-cli.tgz"
            $releaseApi = "https://api.github.com/repos/$Repository/releases/latest"
        }
        $published = Invoke-RestMethod -Uri $releaseApi -Headers @{'User-Agent'='release-verifier'}
        if ($published.tag_name -ne $tagName -or $published.draft) { throw "Published release is $($published.tag_name), expected $tagName" }
        if (@($published.assets | Where-Object name -eq 'debugtui-cli.tgz').Count -ne 1) { throw 'Published release is missing the fixed npm asset' }
        $prerelease = $published.prerelease
        $downloadRoot = New-Item -ItemType Directory -Path (Join-Path $payload 'download')
        $download = Join-Path $downloadRoot.FullName 'debugtui-cli.tgz'
        Invoke-WebRequest -Uri $packageSource -OutFile $download
        if ((Get-FileHash -LiteralPath $download).Hash -ne (Get-FileHash -LiteralPath "$projectRoot\artifacts\debugtui-cli.tgz").Hash) {
            throw 'Public download differs from local release package'
        }
        $installMode = '--prefer-online'
    }
    $packageSha256 = (Get-FileHash -LiteralPath $download).Hash.ToLowerInvariant()

    $config = Join-Path $runRoot 'debug.toml'
    "version=2`nwatch=['keep_this']" | Set-Content -LiteralPath $config -Encoding utf8
    $configHash = (Get-FileHash -LiteralPath $config).Hash
    if ($PreviousVersion) {
        if ($PreviousPackage) {
            $previousSource = $PreviousPackage
            $previousMode = '--offline'
        } else {
            $previousSource = "https://github.com/$Repository/releases/download/v$PreviousVersion/debugtui-cli-$PreviousVersion.tgz"
            $previousMode = '--prefer-online'
        }
        & npm.cmd install @installOptions $previousMode $previousSource
        if ($LASTEXITCODE -ne 0) { throw 'Previous release installation failed' }
        if ((& "$prefix\debugtui.cmd" --version) -ne "debugtui $PreviousVersion") { throw 'Previous version mismatch' }
    }
    $customerDirectory = Join-Path $userDirectory 'profiles/chips'
    New-Item -ItemType Directory -Path $customerDirectory -Force | Out-Null
    "# Customer-owned override; preserve even when not selected.`n" | Set-Content -LiteralPath (Join-Path $customerDirectory 'customer.toml') -Encoding utf8
    $preserved = @{}
    Get-ChildItem -LiteralPath $userDirectory -File -Recurse | ForEach-Object { $preserved[$_.FullName] = (Get-FileHash -LiteralPath $_.FullName).Hash }
    for ($attempt = 1; $attempt -le 2; $attempt++) {
        & npm.cmd install @installOptions $installMode $packageSource
        if ($LASTEXITCODE -ne 0) { throw 'Release package installation failed' }
        if ((& "$prefix\debugtui.cmd" --version) -ne "debugtui $version") { throw 'Installed version mismatch' }
        if ((& "$prefix\debugtui.ps1" --version) -ne "debugtui $version") { throw 'Installed PowerShell entry mismatch' }
        if ((Get-FileHash -LiteralPath $config).Hash -ne $configHash) { throw 'Upgrade changed project configuration' }
        foreach ($file in $preserved.Keys) {
            if ((Get-FileHash -LiteralPath $file).Hash -ne $preserved[$file]) { throw "Upgrade changed customer configuration: $file" }
        }
        if (-not (Test-Path -LiteralPath (Join-Path $userDirectory 'profiles/devices.toml'))) { throw 'Real postinstall did not initialize the catalogue' }
    }
    $installedRoot = Join-Path "$prefix\node_modules" $metadata.name
    $openocdRoot = Join-Path $installedRoot 'tools/bin/openocd'
    if (-not (Test-Path -LiteralPath (Join-Path $openocdRoot 'bin/openocd.exe'))) { throw 'Bundled OpenOCD is missing after upgrade' }
    foreach ($file in @('PROVENANCE.json','bin/openocd.exe','bin/libhidapi-0.dll','bin/libusb-1.0.dll')) {
        if ((Get-FileHash -LiteralPath (Join-Path $openocdRoot $file)).Hash -ne
            (Get-FileHash -LiteralPath (Join-Path "$projectRoot/tools/bin/openocd" $file)).Hash) {
            throw "Installed OpenOCD file differs from the verified release: $file"
        }
    }
    if ((Get-FileHash -LiteralPath "$installedRoot\bin\debugtui.exe").Hash -ne (Get-FileHash -LiteralPath $expectedExe).Hash) {
        throw 'Installed binary differs from the tested binary'
    }
    & "$prefix\debugtui.cmd" --snapshot "$runRoot\$mode-ui.txt"
    if ($LASTEXITCODE -ne 0) { throw 'Release package renderer failed' }
    & npm.cmd uninstall --global --prefix $prefix --ignore-scripts --no-audit --no-fund $metadata.name
    if ($LASTEXITCODE -ne 0 -or (Test-Path -LiteralPath "$prefix\debugtui.cmd")) { throw 'Release package uninstall failed' }
    foreach ($file in $preserved.Keys) {
        if ((Get-FileHash -LiteralPath $file).Hash -ne $preserved[$file]) { throw "Uninstall changed customer configuration: $file" }
    }
    $cleanup = (& "$PSScriptRoot\test-support\cleanup-artifacts.ps1" -Root $runRoot -Kind Packaging -PackagingDirectories @($payload) -Apply) | ConvertFrom-Json
    @{
        mode=$mode; version=$version; previousVersion=$PreviousVersion; tag=$tagName; prerelease=$prerelease;
        url=$packageSource; artifacts=$runRoot; sha256=$packageSha256; lifecycleScriptsExecuted=$true;
        preservedCustomerFiles=$preserved.Count; temporaryPayloadBytesRemoved=$cleanup.logical_bytes
    } | ConvertTo-Json | Set-Content "$runRoot\result.json" -Encoding utf8
    Write-Output "PASS $mode release ${tagName}: checksum, install/upgrade, repeated install, CMD/PowerShell, renderer, preserved project config, bundled tools, uninstall. Artifacts: $runRoot"
} finally {
    $env:DEBUGTUI_CONFIG_DIR = $oldConfigDirectory
    $env:npm_config_cache = $oldNpmCache
}
