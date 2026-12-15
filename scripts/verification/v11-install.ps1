# #455. Run only on a disposable GitHub-hosted Windows VM.
param(
    [Parameter(Mandatory)] [string] $Packages,
    [Parameter(Mandatory)] [string] $Source,
    [Parameter(Mandatory)] [ValidateSet('clean','upgrade')] [string] $Scenario
)
$ErrorActionPreference = 'Stop'
if ($env:GITHUB_ACTIONS -ne 'true' -or $env:RUNNER_ENVIRONMENT -ne 'github-hosted' -or $env:RUNNER_OS -ne 'Windows') {
    throw 'Installer verification needs a fresh GitHub-hosted Windows runner.'
}
$dir = Join-Path $env:LOCALAPPDATA 'Programs/Rove'
$data = Join-Path $env:LOCALAPPDATA 'Rove'
$components = Join-Path $data 'components/indexer-cs'
$exe = Join-Path $dir 'rove.exe'
$registry = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\{8E6F6E52-1C4A-4F0B-9E2E-5C1A9E7D4B10}_is1'
foreach ($path in $dir,$data,$registry) {
    if (Test-Path -LiteralPath $path) { throw "Not a clean runner: $path" }
}
$dist = Join-Path $Packages 'rove-release-dist/1.1.0'
$doc = Get-Content -Raw -LiteralPath (Join-Path $dist 'latest.json') | ConvertFrom-Json
$proof = Get-Content -Raw -LiteralPath (Join-Path $Packages 'rove-native-candidate/native-build.json') | ConvertFrom-Json
if ($doc.commit -ne $Source -or $proof.source -ne $Source -or $doc.version -ne '1.1.0') { throw 'Unexpected candidate' }
function Invoke-RoveSetup([string] $Setup, [string] $Sha, [string] $Version, [string] $Tasks) {
    $hash = (Get-FileHash -LiteralPath $Setup -Algorithm SHA256).Hash
    if ($hash -ne $Sha) { throw 'Installer hash mismatch' }
    $arguments = @('/CURRENTUSER','/VERYSILENT','/SUPPRESSMSGBOXES','/NORESTART','/NOCANCEL','/SP-')
    if ($Tasks) { $arguments += "/TASKS=$Tasks" }
    $p = Start-Process -FilePath $Setup -ArgumentList $arguments -Wait -WindowStyle Hidden -PassThru
    if ($p.ExitCode -ne 0) { throw "Installer failed: $($p.ExitCode)" }
    if ((Get-Item -LiteralPath $exe).VersionInfo.FileVersion -ne $Version) { throw 'File version mismatch' }
    if ((Get-ItemProperty -LiteralPath $registry).DisplayVersion -ne $Version) { throw 'Uninstall version mismatch' }
    Write-Output "Installed $Version from $hash"
}
if ($Scenario -eq 'upgrade') {
    Invoke-RoveSetup (Join-Path $Packages 'Rove-1.0.1-win-x64-setup.exe') '402c48c0d89bd8fe5b2e3307870e9c60f54f3062083fa44b15da38f7c33c2f6a' '1.0.1' 'indexer'
    if (!(Test-Path -LiteralPath "$components/1.4.2.0/component.json")) { throw 'Old component missing' }
    $marker = Join-Path $data 'backup-sentinel.txt'
    Set-Content -LiteralPath $marker -Value 'keep'
    $before = (Get-FileHash -LiteralPath $marker).Hash
}
Invoke-RoveSetup (Join-Path $dist 'Rove-1.1.0-win-x64-setup.exe') $doc.installer.sha256 '1.1.0' ''
if ((Get-FileHash -LiteralPath $exe).Hash -ne $proof.executableSha256) { throw 'Installed binary differs from native build' }
if ($Scenario -eq 'clean') {
    if (Test-Path -LiteralPath $components) { throw 'Unexpected optional component' }
    Write-Output 'Clean install matched the build, no optional component.'
} else {
    if ((Get-FileHash -LiteralPath $marker).Hash -ne $before) { throw 'Data changed' }
    $meta = Get-Content -LiteralPath "$components/1.5.0.0/component.json" -Raw | ConvertFrom-Json
    if ($meta.index_format -ne 4 -or $meta.version -ne '1.5.0.0') { throw 'Wrong component' }
    Write-Output 'Upgrade preserved user data sentinel and installed the v4 component.'
}
