param([Parameter(Mandatory)][string]$PackageName)
$ErrorActionPreference = 'Stop'

# Check the npm executable used by these installers. Older versions warn on
# unknown options. Never set a persistent permission in the user's npm config.
$helpText = (& npm.cmd install --help) -join "`n"
if ($LASTEXITCODE -ne 0 -or [string]::IsNullOrWhiteSpace($helpText)) {
    throw 'Cannot inspect npm install options'
}
if ($helpText -cmatch '(?<![\w-])--allow-scripts(?=[\s=\]]|$)') {
    "--allow-scripts=$PackageName"
}
