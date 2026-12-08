$ErrorActionPreference = 'Stop'
$out = Join-Path $env:GITHUB_WORKSPACE 'csharp-workers-results'
$null = New-Item -ItemType Directory -Path $out
$reference = '4d43e9e91dd6881ec4404f9b3fcfdff2c9f7df40'
$fixture = 'b5124d33717eef9c5326207463299ee4e4a6494f'
$head = git rev-parse HEAD
$actual = git rev-parse 'HEAD:xtask/benches/syntax.rs'
if ($LASTEXITCODE -ne 0 -or $actual -ne $fixture) { throw 'The original benchmark or fixture was changed.' }
git merge-base --is-ancestor $reference $head
if ($LASTEXITCODE -ne 0) { throw 'The workflow does not descend from the signed reference.' }

$sdkBins = Join-Path ([Environment]::GetEnvironmentVariable('ProgramFiles(x86)')) 'Windows Kits/10/bin'
$fxc = Get-ChildItem -LiteralPath $sdkBins -Directory |
    Sort-Object Name -Descending |
    ForEach-Object { Join-Path $_.FullName 'x64/fxc.exe' } |
    Where-Object { Test-Path -LiteralPath $_ -PathType Leaf } |
    Select-Object -First 1
if (-not $fxc) { throw 'The Windows SDK shader compiler is missing.' }
$env:PATH = "$(Split-Path -Parent $fxc);$env:PATH"
$case = 'syntax/csharp_visible_1mb_unity'
$env:ROVE_PERF_MACHINE_NOTE = 'GitHub Actions windows-latest, paired C# worker measurement'
if ([Environment]::ProcessorCount -lt 4) {
    throw 'This paired scheduling diagnostic requires at least four logical processors.'
}
$settings = [ordered]@{
    reference = $reference
    source = $head
    originalBenchmarkGitBlob = $actual
    originalBenchmarkFileSha256 = (Get-FileHash -LiteralPath 'xtask/benches/syntax.rs').Hash.ToLowerInvariant()
    benchmark = $case
    normalGrammarPartitionCount = 8
    comparison = '2 versus 4 workers; both modes use scoped helpers and identical partitions'
    processors = [Environment]::ProcessorCount
    cpu = @(Get-CimInstance Win32_Processor | Select-Object Name,NumberOfCores,NumberOfLogicalProcessors)
    os = @(Get-CimInstance Win32_OperatingSystem | Select-Object Caption,BuildNumber)
    rust = @(rustc -vV)
}
$settings | ConvertTo-Json -Depth 6 | Set-Content -LiteralPath (Join-Path $out 'environment.json')

$build = @(
    & cargo bench --locked -p xtask --bench syntax --no-run --message-format=json |
        Tee-Object -FilePath (Join-Path $out 'build.jsonl') |
        Where-Object { $_ -like '*"executable":"*' -and $_ -like '*"name":"syntax"*' } |
        ForEach-Object { ($_ | ConvertFrom-Json).executable }
)
if ($LASTEXITCODE -ne 0 -or $build.Count -ne 1 -or -not (Test-Path -LiteralPath $build[0] -PathType Leaf)) {
    throw 'Build of the original xtask benchmark failed.'
}
$benchmark = $build[0]
$settings['benchmarkExeSha256'] = (Get-FileHash -LiteralPath $benchmark).Hash.ToLowerInvariant()
$settings | ConvertTo-Json -Depth 6 | Set-Content -LiteralPath (Join-Path $out 'environment.json')

$round = 0
$summary = foreach ($mode in @('cap4','cap2','cap2','cap4','cap2','cap4','cap4','cap2')) {
    $round++
    $env:ROVE_DIAG_CSHARP_WORKERS = $mode
    $cpu = @((Get-CimInstance Win32_Processor).LoadPercentage)
    $dest = Join-Path $out "$round-$mode"
    $null = New-Item -ItemType Directory -Path $dest
    $log = Join-Path $dest 'benchmark.log'
    & $benchmark --bench --noplot --sample-size 20 --measurement-time 1 --warm-up-time 0.3 $case 2>&1 |
        Tee-Object -FilePath $log |
        Out-Host
    if ($LASTEXITCODE -ne 0) { throw "Original Criterion case failed in round $round." }
    $expectedWorkers = [int]$mode.Substring(3)
    $marker = @(Select-String -LiteralPath $log -SimpleMatch "rove-syntax: controlled C# partitions=8, workers=$expectedWorkers")
    if ($marker.Count -ne 1) { throw "The requested worker cap and partition count were not observed in round $round." }
    $criterion = Join-Path $env:GITHUB_WORKSPACE 'target/criterion/syntax/csharp_visible_1mb_unity/new'
    foreach ($file in @('benchmark.json','sample.json','estimates.json','tukey.json')) {
        Copy-Item -LiteralPath (Join-Path $criterion $file) -Destination $dest
    }
    $sample = Get-Content -LiteralPath (Join-Path $dest 'sample.json') -Raw | ConvertFrom-Json
    if ($sample.times.Count -ne 20 -or $sample.iters.Count -ne 20) { throw "Invalid sample count in round $round." }
    $stat = Get-Content -LiteralPath (Join-Path $dest 'estimates.json') -Raw | ConvertFrom-Json
    [ordered]@{ round=$round; mode=$mode; samples=20; cpuBefore=($cpu -join '/'); meanMs=$stat.mean.point_estimate / 1000000.0 }
}
$summary | ConvertTo-Json -Depth 6 | Tee-Object -FilePath (Join-Path $out 'rounds.json')

foreach ($mode in @('cap4','cap2')) {
    $env:ROVE_DIAG_CSHARP_WORKERS = $mode
    $env:ROVE_SYNTAX_TRACE = '1'
    & $benchmark --test --noplot $case 2>&1 |
        Tee-Object -FilePath (Join-Path $out "first-analysis-$mode.log") |
        Out-Host
    if ($LASTEXITCODE -ne 0) { throw "Fresh-process phase check failed for $mode." }
    Remove-Item Env:ROVE_SYNTAX_TRACE
    & cargo test --locked -p rove-syntax 2>&1 |
        Tee-Object -FilePath (Join-Path $out "tests-$mode.log") |
        Out-Host
    if ($LASTEXITCODE -ne 0) { throw "Syntax regression failed for $mode." }
}
Remove-Item Env:ROVE_DIAG_CSHARP_WORKERS
