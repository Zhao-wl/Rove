param([switch]$RegressionsOnly)

$ErrorActionPreference = 'Stop'
$work = Join-Path $env:RUNNER_TEMP 'rove-upstream-csharp'
$out = Join-Path $env:GITHUB_WORKSPACE 'upstream-csharp-results'
$null = New-Item -ItemType Directory -Path $work,$out
$reference = '4d43e9e91dd6881ec4404f9b3fcfdff2c9f7df40'
$head = git rev-parse HEAD
$case = 'syntax/csharp_visible_1mb_unity'
$blob = git rev-parse 'HEAD:xtask/benches/syntax.rs'
if ($LASTEXITCODE -or $blob -ne 'b5124d33717eef9c5326207463299ee4e4a6494f') {
    throw 'The original benchmark or fixture changed.'
}
git merge-base --is-ancestor $reference $head
if ($LASTEXITCODE) { throw 'Missing signed reference in checkout history.' }


$changed = @(git diff --name-only $reference HEAD -- crates xtask perf)
if ($LASTEXITCODE -or $changed) { throw 'Product, benchmarks or budget files changed.' }

$files = @('Cargo.toml','Cargo.lock')
$candidate = @{}
$baseline = @{}
foreach ($file in $files) {
    $path = Join-Path $env:GITHUB_WORKSPACE $file
    $candidate[$file] = [IO.File]::ReadAllBytes($path)
    $baseText = @(git show ("{0}:{1}" -f $reference, $file))
    if ($LASTEXITCODE -or -not $baseText) { throw "Missing signed reference $file." }
    $baseline[$file] = [Text.Encoding]::UTF8.GetBytes(($baseText -join [char]10) + [char]10)
}

git --no-pager diff $reference HEAD -- Cargo.toml Cargo.lock |
    Set-Content -LiteralPath (Join-Path $out 'dependency.diff')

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

if ($RegressionsOnly) {
    $PSNativeCommandUseErrorActionPreference = $false
    & cargo test --locked --no-fail-fast -p rove-syntax -p rove-lang-cs 2>&1 |
        Tee-Object -FilePath (Join-Path $out 'candidate-tests.log') |
        Out-Host
    $result = $LASTEXITCODE
    [ordered]@{source=$head; reference=$reference; testExit=$result; compiler=(Get-Item -LiteralPath $cl).VersionInfo.FileVersion} |
        ConvertTo-Json | Set-Content -LiteralPath (Join-Path $out 'environment.json')
    exit $result
}

$environment = [ordered]@{
    source=$head; reference=$reference; originalBenchmarkGitBlob=$blob; case=$case
    cCompiler=(Get-Item -LiteralPath $cl).VersionInfo.FileVersion
    rustCompiler=(rustc --version)
    processors=[Environment]::ProcessorCount
    processor=@(Get-CimInstance Win32_Processor | Select-Object Name,NumberOfCores,NumberOfLogicalProcessors)
    arms=@{}
}
$envPath = Join-Path $out 'environment.json'
$executables = @{}
foreach ($arm in @('stock','upstream')) {
    $dependencyFiles = if ($arm -eq 'stock') { $baseline } else { $candidate }
    foreach ($file in $files) {
        [IO.File]::WriteAllBytes((Join-Path $env:GITHUB_WORKSPACE $file), $dependencyFiles[$file])
    }
    $cargoTree = @(& cargo tree --locked -p rove-syntax)
    if ($LASTEXITCODE) { throw "Failed to check the pinned dependencies for $arm." }
    $cargoTree | Set-Content -LiteralPath (Join-Path $out "dependencies-$arm.txt")
    $version = if ($arm -eq 'stock') { '0.23.5' } else { '0.24.0' }
    $treesitter = @($cargoTree | Select-String -Pattern '\btree-sitter v0\.25\.10(?:$| )')
    $grammar = @($cargoTree | Select-String -Pattern ('\btree-sitter-c-sharp v' + [regex]::Escape($version) + '(?:$| )'))
    if (-not $treesitter -or -not $grammar) { throw "Unexpected runtime or C# grammar in $arm." }

    $compiled = @(
        & cargo bench --locked -p xtask --bench syntax --no-run --message-format=json |
            Tee-Object -FilePath (Join-Path $out "build-$arm.jsonl") |
            Where-Object { $_ -like '*"executable":"*' -and $_ -like '*"name":"syntax"*' } |
            ForEach-Object { ($_ | ConvertFrom-Json).executable }
    )
    if ($LASTEXITCODE -or $compiled.Count -ne 1 -or -not (Test-Path -LiteralPath $compiled[0] -PathType Leaf)) {
        throw "Build of exact benchmark failed for $arm."
    }
    $executables[$arm] = Join-Path $work "$arm.exe"
    Copy-Item -LiteralPath $compiled[0] -Destination $executables[$arm]
    $environment.arms[$arm] = @{
        grammarVersion=$version
        manifestSha256=(Get-FileHash -LiteralPath 'Cargo.toml').Hash.ToLowerInvariant()
        lockSha256=(Get-FileHash -LiteralPath 'Cargo.lock').Hash.ToLowerInvariant()
        executableSha256=(Get-FileHash -LiteralPath $executables[$arm]).Hash.ToLowerInvariant()
    }
    $environment | ConvertTo-Json -Depth 6 | Set-Content -LiteralPath $envPath
}
if ($environment.arms['stock'].executableSha256 -eq $environment.arms['upstream'].executableSha256) {
    throw 'The two C# grammar packages yielded the same benchmark binary.'
}

$round = 0
$current = Join-Path $env:GITHUB_WORKSPACE 'target/criterion/syntax/csharp_visible_1mb_unity/new'
$rounds = foreach ($arm in @('stock','upstream','upstream','stock','upstream','stock','stock','upstream')) {
    $round++
    $cpu = @((Get-CimInstance Win32_Processor).LoadPercentage)
    $folder = Join-Path $out "$round-$arm"
    $null = New-Item -ItemType Directory -Path $folder
    & $executables[$arm] --bench --noplot --sample-size 20 --measurement-time 1 --warm-up-time 0.3 $case 2>&1 |
        Tee-Object -FilePath (Join-Path $folder 'benchmark.log') |
        Out-Host
    if ($LASTEXITCODE) { throw "The original benchmark failed in round $round." }
    foreach ($file in @('benchmark.json','sample.json','estimates.json','tukey.json')) {
        Copy-Item -LiteralPath (Join-Path $current $file) -Destination $folder
    }
    $observed = Get-Content -LiteralPath (Join-Path $folder 'sample.json') -Raw | ConvertFrom-Json
    $estimates = Get-Content -LiteralPath (Join-Path $folder 'estimates.json') -Raw | ConvertFrom-Json
    if ($observed.iters.Count -ne 20 -or $observed.times.Count -ne 20) { throw "Unexpected sample count in round $round." }
    [ordered]@{round=$round; arm=$arm; cpuBefore=($cpu -join '/'); meanMs=$estimates.mean.point_estimate / 1000000.0}
}
$rounds | ConvertTo-Json -Depth 4 | Tee-Object -FilePath (Join-Path $out 'rounds.json')

& cargo test --locked -p rove-syntax -p rove-lang-cs 2>&1 |
    Tee-Object -FilePath (Join-Path $out 'candidate-tests.log') |
    Out-Host
if ($LASTEXITCODE) { throw 'Candidate syntax or C# navigation regression failed.' }
