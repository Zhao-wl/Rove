param(
    [Parameter(Mandatory)] [string] $Config,
    [Parameter(Mandatory)] [string] $ArtifactDirectory,
    [Parameter(Mandatory)] [string] $LibraryDirectory,
    [Parameter(Mandatory)] [string] $CriterionDirectory,
    [Parameter(Mandatory)] [hashtable] $ArchiveHashes
)

$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $false
. (Join-Path $PSScriptRoot 'host-cpu.ps1')

# Both the alias and the Cargo subprocess it launches must resolve the same pinned libraries.
$env:ROVE_NATIVE_PROFILE_LIBS = $LibraryDirectory
Add-Content -LiteralPath .cargo/config.toml -Value ([Environment]::NewLine + (Get-Content -LiteralPath $Config -Raw))
$budgetBlob = git rev-parse 'HEAD:perf/budgets.toml'
$entry = (Get-Content -LiteralPath perf/budgets.toml -Raw) -split '\[\[budget\]\]' |
    Where-Object { $_ -match '(?m)^id = "csharp_visible_1mb_unity"\s*$' }
if ($entry -notmatch '(?m)^value = 50\s*$' -or $entry -notmatch '(?m)^unit = "ms"\s*$' -or
    $entry -notmatch '(?m)^status = "enforced"\s*$' -or
    $entry -notmatch '(?m)^bench = "syntax/csharp_visible_1mb_unity"\s*$' -or
    (git status --porcelain -- perf/budgets.toml xtask/src/bench.rs xtask/benches/syntax.rs)) {
    throw 'Original benchmark, runner or enforced 50 ms budget changed.'
}

& cargo build --locked -p xtask
if ($LASTEXITCODE -ne 0) { throw 'The xtask runner failed to compile.' }
$buildLog = Join-Path $ArtifactDirectory 'build-pgo.jsonl'
$compiled = @(
    & cargo bench --locked -p xtask --bench syntax --no-run --message-format=json |
        Tee-Object -FilePath $buildLog |
        Where-Object { $_ -like '*"executable":"*' -and $_ -like '*"name":"syntax"*' } |
        ForEach-Object { ($_ | ConvertFrom-Json).executable }
)
if ($LASTEXITCODE -ne 0 -or $compiled.Count -ne 1 -or -not (Test-Path -LiteralPath $compiled[0] -PathType Leaf)) {
    throw 'The exact xtask syntax benchmark failed to compile.'
}
$benchmarkExe = $compiled[0]
$benchmarkHash = (Get-FileHash -LiteralPath $benchmarkExe).Hash.ToLowerInvariant()

$arguments = @('bench', '--quick', '--only', 'syntax', '--no-startup')
$admissionLimit = 15
$admissionSeconds = 120
$rows = [Collections.Generic.List[object]]::new()
for ($round = 1; $round -le 3; $round++) {
    $directory = Join-Path $ArtifactDirectory "budget-$round"
    $null = New-Item -ItemType Directory -Path $directory
    $admissions = [Collections.Generic.List[object]]::new()
    $deadline = [DateTimeOffset]::UtcNow.AddSeconds($admissionSeconds)
    do {
        $cpu = @(Get-RoveHostCpu -Samples 3)
        $admissions.Add(@{ utc=[DateTimeOffset]::UtcNow.ToString('o'); cpuPercent=$cpu })
        $admitted = ($cpu.Count -eq 3 -and ($cpu | Measure-Object -Maximum).Maximum -le $admissionLimit)
    } while (-not $admitted -and [DateTimeOffset]::UtcNow -lt $deadline)
    $admissions.ToArray() | ConvertTo-Json -Depth 4 -AsArray |
        Set-Content -LiteralPath (Join-Path $directory 'admissions.json')
    if (-not $admitted) {
        $rows.Add(@{ round=$round; status='not-started'; admissionCpuPercent=$cpu })
        continue
    }

    $benchReportPath = Join-Path $directory 'bench.json'
    $started = [DateTimeOffset]::UtcNow.ToString('o')
    & cargo xtask @arguments --save $benchReportPath --check-budgets 2>&1 |
        Tee-Object -FilePath (Join-Path $directory 'benchmark.log') | Out-Host
    $officialExit = $LASTEXITCODE
    $cpuAfter = @(Get-RoveHostCpu -Samples 1)
    foreach ($name in @('benchmark.json','estimates.json','sample.json','tukey.json')) {
        $file = Join-Path $CriterionDirectory $name
        if (Test-Path -LiteralPath $file -PathType Leaf) {
            Copy-Item -LiteralPath $file -Destination $directory
        }
    }
    $estimatesPath = Join-Path $directory 'estimates.json'
    $samplePath = Join-Path $directory 'sample.json'
    $result = $null
    if ((Test-Path -LiteralPath $benchReportPath -PathType Leaf) -and (Test-Path -LiteralPath $estimatesPath -PathType Leaf) -and
        (Test-Path -LiteralPath $samplePath -PathType Leaf)) {
        $estimate = Get-Content -LiteralPath $estimatesPath -Raw | ConvertFrom-Json
        $samples = Get-Content -LiteralPath $samplePath -Raw | ConvertFrom-Json
        if ($samples.iters.Count -eq 20 -and $samples.times.Count -eq 20) {
            $result = $estimate.mean.point_estimate / 1000000.0
        }
    }
    $status = if ($null -eq $result) { 'incomplete' } elseif ($officialExit -eq 0) { 'passed' } else { 'failed' }
    $rows.Add(@{
        round=$round; status=$status; meanMs=$result; officialExit=$officialExit; startedUtc=$started
        admissionCpuPercent=$cpu; afterCpuPercent=$cpuAfter
        sameBenchmarkExe=((Get-FileHash -LiteralPath $benchmarkExe).Hash -ieq $benchmarkHash)
    })
}

$summary = [ordered]@{
    lane=$env:ROVE_BUDGET_LANE; budgetBlob=$budgetBlob; maximumMs=50
    command=@('cargo','xtask') + $arguments + @('--save','bench.json','--check-budgets')
    admissionCpuMaxPercent=$admissionLimit; admissionTimeoutSeconds=$admissionSeconds
    libraries=$ArchiveHashes; benchmarkSha256=$benchmarkHash; rounds=$rows.ToArray()
    nativeProfile=(Get-FileHash -LiteralPath (Join-Path $ArtifactDirectory 'ir.profdata')).Hash.ToLowerInvariant()
    hostCpu=@(Get-CimInstance Win32_Processor | Select-Object Name,NumberOfCores,NumberOfLogicalProcessors)
}
$summary | ConvertTo-Json -Depth 7 |
    Tee-Object -FilePath (Join-Path $ArtifactDirectory 'official-rounds.json') |
    Out-Host
& cargo test --locked --no-fail-fast -p rove-syntax -p rove-lang-cs 2>&1 |
    Tee-Object -FilePath (Join-Path $ArtifactDirectory 'candidate-rovesyntax-tests.log') |
    Out-Host
$testExit = $LASTEXITCODE
@{ exitCode=$testExit } | ConvertTo-Json | Set-Content -LiteralPath (Join-Path $ArtifactDirectory 'test-exit.json')
$syntaxFailed = $testExit -ne 0 -or @($rows | Where-Object { $_.status -ne 'passed' -or -not $_.sameBenchmarkExe }).Count
$broaderExit = 0
if ($env:ROVE_BROADER_HEADLESS_PERF -eq '1') {
    # The original runner also includes scroll_unique, nav, peek, typing and
    # smart_select, which open native windows. The index fixture is unavailable.
    $groups = @(
        'text_source','workspace','cancellation','syntax','theme','lists','huge_file','outline','structure','l1',
        'edit','cs_router','find','quickopen','cs_overlay','search','sticky','wrap','workspace_symbols','brackets',
        'semantic','language_detect','minimap'
    )
    & cargo xtask gen-testdata --only small 2>&1 |
        Tee-Object -FilePath (Join-Path $ArtifactDirectory 'broader-fixture.log') | Out-Host
    if ($LASTEXITCODE -ne 0) { throw 'Could not generate the repository small test fixture.' }
    $report = Join-Path $ArtifactDirectory 'broader-bench.json'
    $headless = @('bench','--quick','--only',($groups -join ','),'--no-startup','--save',$report,'--check-budgets')
    & cargo xtask @headless 2>&1 |
        Tee-Object -FilePath (Join-Path $ArtifactDirectory 'broader-bench.log') | Out-Host
    $broaderExit = $LASTEXITCODE
    [ordered]@{
        exitCode=$broaderExit; groups=$groups; noStartup=$true; reportExists=(Test-Path -LiteralPath $report)
    } | ConvertTo-Json -Depth 5 | Set-Content -LiteralPath (Join-Path $ArtifactDirectory 'broader-exit.json')
}
if ($syntaxFailed -or $broaderExit -ne 0) { exit 1 }
exit 0
