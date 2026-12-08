$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $false
$out = Join-Path $env:GITHUB_WORKSPACE 'rc-transition-results'
$null = New-Item -ItemType Directory -Path $out
$old = '0a5bac4b80444f1ca01f59b3dc2d9a5fc8341aa4'
$candidate = '3bee6587ad6c123851a3e333f7bbf7803ff5d336'
$probe = 'crates/rove-ui/src/skeleton/workbench/hotexit_tests.rs'
$source = git rev-parse HEAD
$changed = @(git diff --name-only $candidate HEAD -- Cargo.toml Cargo.lock crates)
if ($LASTEXITCODE -or $changed.Count -ne 1 -or $changed[0] -ne $probe) { throw 'Unexpected candidate product changes.' }
$oldProbe = git rev-parse ("{0}:{1}" -f $old, $probe)
$currentProbe = git rev-parse ("{0}:{1}" -f $candidate, $probe)
if ($LASTEXITCODE -or $oldProbe -ne $currentProbe) { throw 'Baseline and candidate test fixture are not identical.' }
git --no-pager diff $candidate HEAD -- $probe | Set-Content -LiteralPath (Join-Path $out 'test-source.diff')

$oldCheckout = Join-Path $env:RUNNER_TEMP 'rove-v050-source'
git worktree add --detach $oldCheckout $old
if ($LASTEXITCODE) { throw 'Cannot check out the official v0.5.0 source.' }
Copy-Item -LiteralPath (Join-Path $env:GITHUB_WORKSPACE $probe) -Destination (Join-Path $oldCheckout $probe)
$oldChanged = @(git -C $oldCheckout diff --name-only -- Cargo.toml Cargo.lock crates)
if ($LASTEXITCODE -or $oldChanged.Count -ne 1 -or $oldChanged[0] -ne $probe) { throw 'The old product is not unmodified.' }

$programFilesX86 = [Environment]::GetEnvironmentVariable('ProgramFiles(x86)')
$vswhere = Join-Path $programFilesX86 'Microsoft Visual Studio/Installer/vswhere.exe'
$install = & $vswhere -latest -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath
if ($LASTEXITCODE -or -not $install) { throw 'Visual Studio discovery failed.' }
Import-Module (Join-Path $install 'Common7/Tools/Microsoft.VisualStudio.DevShell.dll')
Enter-VsDevShell -VsInstallPath $install -SkipAutomaticLocation -DevCmdArguments '-arch=x64 -host_arch=x64'
$fxc = Get-ChildItem -LiteralPath (Join-Path $programFilesX86 'Windows Kits/10/bin') -Directory |
    Sort-Object Name -Descending |
    ForEach-Object { Join-Path $_.FullName 'x64/fxc.exe' } |
    Where-Object { Test-Path -LiteralPath $_ -PathType Leaf } |
    Select-Object -First 1
if (-not $fxc) { throw 'FXC not installed.' }
$env:PATH = "$(Split-Path -Parent $fxc);$env:PATH"

$env:ROVE_RC_TRANSITION_DIR = Join-Path $env:RUNNER_TEMP 'rove-session-transition-fixtures'
$env:CARGO_TARGET_DIR = Join-Path $env:RUNNER_TEMP 'rove-session-transition-target'

function Run-Stage([string]$Stage, [string]$Root) {
    $env:ROVE_RC_TRANSITION_STAGE = $Stage
    $log = Join-Path $out "$Stage.log"
    Push-Location -LiteralPath $Root
    try {
        & cargo test --locked -p rove-ui --lib observes_v050_close_and_v100_reopen_with_shared_workspace_state -- --nocapture 2>&1 |
            Tee-Object -FilePath $log |
            Out-Host
        if ($LASTEXITCODE) { throw "The diagnostic did not complete for $Stage." }
    } finally {
        Pop-Location
    }
}

Run-Stage 'v0.5.0-close' $oldCheckout
$stateTree = Get-ChildItem -LiteralPath $env:ROVE_RC_TRANSITION_DIR -Recurse -File |
    Sort-Object FullName |
    ForEach-Object {
        [ordered]@{
            file=[IO.Path]::GetRelativePath($env:ROVE_RC_TRANSITION_DIR,$_.FullName).Replace('\','/')
            sha256=(Get-FileHash -LiteralPath $_.FullName).Hash.ToLowerInvariant()
            bytes=$_.Length
        }
    }
$stateTree | ConvertTo-Json -Depth 4 | Set-Content -LiteralPath (Join-Path $out 'legacy-state-before-reopen.json')
Run-Stage 'v1.0-reopen' $env:GITHUB_WORKSPACE
[ordered]@{oldSource=$old; signedCandidate=$candidate; diagnosticSource=$source; realOsWindow=$false} |
    ConvertTo-Json | Set-Content -LiteralPath (Join-Path $out 'environment.json')
