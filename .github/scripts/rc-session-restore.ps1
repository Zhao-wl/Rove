$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $false
$out = Join-Path $env:GITHUB_WORKSPACE 'rc-session-results'
$null = New-Item -ItemType Directory -Path $out
$reference = '3bee6587ad6c123851a3e333f7bbf7803ff5d336'
$changed = @(git diff --name-only $reference HEAD -- Cargo.toml Cargo.lock crates)
$probe = 'crates/rove-ui/src/skeleton/workbench/hotexit_tests.rs'
if ($LASTEXITCODE -or $changed.Count -ne 1 -or $changed[0] -ne $probe) {
    throw 'Only the diagnostic test may differ from the signed product.'
}
git --no-pager diff $reference HEAD -- $probe |
    Set-Content -LiteralPath (Join-Path $out 'test-source.diff')

$programFilesX86 = [Environment]::GetEnvironmentVariable('ProgramFiles(x86)')
$vswhere = Join-Path $programFilesX86 'Microsoft Visual Studio/Installer/vswhere.exe'
$install = & $vswhere -latest -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath
if ($LASTEXITCODE -or -not $install) { throw 'Visual Studio discovery failed.' }
Import-Module (Join-Path $install 'Common7/Tools/Microsoft.VisualStudio.DevShell.dll')
Enter-VsDevShell -VsInstallPath $install -SkipAutomaticLocation -DevCmdArguments '-arch=x64 -host_arch=x64'
$cl = (Get-Command cl.exe).Source
$env:CC_x86_64_pc_windows_msvc = $cl
$sdk = Join-Path $programFilesX86 'Windows Kits/10/bin'
$fxc = Get-ChildItem -LiteralPath $sdk -Directory |
    Sort-Object Name -Descending |
    ForEach-Object { Join-Path $_.FullName 'x64/fxc.exe' } |
    Where-Object { Test-Path -LiteralPath $_ -PathType Leaf } |
    Select-Object -First 1
if (-not $fxc) { throw 'FXC not installed.' }
$env:PATH = "$(Split-Path -Parent $fxc);$env:PATH"

$source = git rev-parse HEAD
& cargo test --locked -p rove-ui --lib hotexit_tests -- --nocapture 2>&1 |
    Tee-Object -FilePath (Join-Path $out 'tests.log') |
    Out-Host
$result = $LASTEXITCODE
@{signedReference=$reference; source=$source; cargoExit=$result; realOsWindow=$false} |
    ConvertTo-Json | Set-Content -LiteralPath (Join-Path $out 'environment.json')
exit $result
