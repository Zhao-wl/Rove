$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
. (Join-Path $PSScriptRoot 'host-cpu.ps1')

$inputDir = Join-Path $env:GITHUB_WORKSPACE 'portable-benchmark'
$manifestPath = Join-Path $inputDir 'benchmark-manifest.json'
$manifest = Get-Content -LiteralPath $manifestPath -Raw | ConvertFrom-Json -AsHashtable
if ($manifest.profileSha256 -ne '844368c1af773cbcbe828b0e78bcfb0dafaa9dcdde912b6bcead73feee2c7e50' -or
    $manifest.diagnosticSource -ne 'f22df970959cf8d5ea6626ce96cab48cf987035a' -or
    (Get-FileHash -LiteralPath $manifestPath).Hash -ine '8f47381e8be5fff5a7c94efca1e7d2ef1979dfc26b98717ac3819e584c574daa' -or
    $manifest.source -ne '9a4922d9f4e21bd303301dc0b500a24a64a4282c' -or
    $manifest.packedProfileSha256 -ne '6ad7c9f60ca50f93b14613263a9dfb20816b85e46ad5b4d9cf2e1cf23ce7ced7') {
    throw 'The transferred benchmark pair does not match the verified probe bundle.'
}
$executables = [ordered]@{}
$exeHashes = [ordered]@{}
foreach ($variant in @('packed','timed')) {
    $exe = Join-Path $inputDir "syntax-$variant.exe"
    $digest = (Get-FileHash -LiteralPath $exe).Hash.ToLowerInvariant()
    if ($digest -ne $manifest.executables[$variant].sha256) { throw "The transferred $variant executable differs." }
    $executables[$variant] = $exe
    $exeHashes[$variant] = $digest
}

$out = Join-Path $env:GITHUB_WORKSPACE 'portable-results'
$null = New-Item -ItemType Directory -Path $out
$benchmarkArguments = @('--bench', '--noplot', '--sample-size', '20', '--measurement-time', '1',
    '--warm-up-time', '0.3', 'syntax/csharp_visible_1mb_unity')
$cpu = Get-CimInstance Win32_Processor |
    Select-Object Name, NumberOfCores, NumberOfLogicalProcessors, MaxClockSpeed, CurrentClockSpeed
$os = Get-CimInstance Win32_OperatingSystem | Select-Object Caption, Version, BuildNumber
$environment = [ordered]@{
    lane=$env:ROVE_BENCHMARK_LANE; source=$env:GITHUB_SHA; bundleSource=$manifest.diagnosticSource
    executableHashes=$exeHashes; arguments=$benchmarkArguments
    processor=@($cpu); os=$os; imageVersion=$env:ImageVersion
    logicalProcessors=[Environment]::ProcessorCount
    admissionCpuMaxPercent=15; admissionTimeoutSeconds=120
}
$environment | ConvertTo-Json -Depth 5 | Set-Content -LiteralPath (Join-Path $out 'environment.json')

$env:ROVE_PARTS_PER_WORKER_BENCH = '8'
$env:ROVE_CSHARP_FOLD_WALK = 'native'
$env:ROVE_TRACE_CSHARP_PLAN = '1'
$env:ROVE_SYNTAX_TRACE = '1'
try {
    foreach ($variant in $executables.Keys) {
        $executable = $executables[$variant]
        $traceLog = Join-Path $out "partition-plan-$variant.log"
        & $executable --test 'syntax/csharp_visible_1mb_unity' 1> (Join-Path $out "partition-check-$variant.log") 2> $traceLog
        if ($LASTEXITCODE -ne 0 -or
            -not (Select-String -LiteralPath $traceLog -Quiet -Pattern 'ROVE_PLAN workers=') -or
            -not (Select-String -LiteralPath $traceLog -Quiet -SimpleMatch 'parse+fold+query (parallel parts)')) {
            throw "Expected parallel parsing for $variant."
        }
        $nativeUsed = Select-String -LiteralPath $traceLog -Quiet -SimpleMatch 'ROVE_NATIVE_FOLD executed'
        if (-not $nativeUsed) { throw "Expected the native fold traversal for $variant." }
    }
} finally {
    Remove-Item Env:ROVE_TRACE_CSHARP_PLAN, Env:ROVE_SYNTAX_TRACE
}

$completed = [Collections.Generic.List[object]]::new()
$schedule = @('packed','timed','timed','packed')
foreach ($round in 1..$schedule.Count) {
    $variant = $schedule[$round - 1]
    $executable = $executables[$variant]
    $exeSha = $exeHashes[$variant]
    $roundDir = Join-Path $out "round-$round"
    $null = New-Item -ItemType Directory -Path $roundDir
    $admissions = [Collections.Generic.List[object]]::new()
    $deadline = [DateTimeOffset]::UtcNow.AddSeconds($environment.admissionTimeoutSeconds)
    do {
        $before = @(Get-RoveHostCpu -Samples 3)
        $admissions.Add(@{ utc=[DateTimeOffset]::UtcNow.ToString('o'); cpuPercent=$before })
        $admitted = ($before.Count -eq 3 -and ($before | Measure-Object -Maximum).Maximum -le $environment.admissionCpuMaxPercent)
    } while (-not $admitted -and [DateTimeOffset]::UtcNow -lt $deadline)
    $admissions.ToArray() | ConvertTo-Json -Depth 4 -AsArray |
        Set-Content -LiteralPath (Join-Path $roundDir 'admissions.json')
    if (-not $admitted) {
        $completed.Add(@{ round=$round; lookup=$variant; executableSha256=$exeSha; partsPerWorker=$env:ROVE_PARTS_PER_WORKER_BENCH; status='not-started'; cpuBefore=$before })
        continue
    }

    $live = Join-Path $env:RUNNER_TEMP "rove-criterion-$round"
    $null = New-Item -ItemType Directory -Path $live
    $env:CRITERION_HOME = $live
    $start = [DateTimeOffset]::UtcNow.ToString('o')
    $wall = [Diagnostics.Stopwatch]::StartNew()
    $process = Start-Process -FilePath $executable -ArgumentList $benchmarkArguments -WindowStyle Hidden -PassThru `
        -WorkingDirectory $roundDir -RedirectStandardOutput (Join-Path $roundDir 'stdout.log') `
        -RedirectStandardError (Join-Path $roundDir 'stderr.log')
    try {
        if (-not $process.WaitForExit(120000)) {
            $process.Kill()
            $process.WaitForExit()
            throw "Timed out running the transferred benchmark, round $round."
        }
        $wall.Stop()
        if ($process.ExitCode -ne 0) { throw "The transferred benchmark exited with $($process.ExitCode)." }
    } finally {
        $process.Dispose()
    }
    $after = @(Get-RoveHostCpu -Samples 1)
    $sampleDir = Join-Path $live 'syntax/csharp_visible_1mb_unity/new'
    foreach ($file in @('benchmark.json','estimates.json','sample.json','tukey.json')) {
        Copy-Item -LiteralPath (Join-Path $sampleDir $file) -Destination $roundDir
    }
    $estimate = Get-Content -LiteralPath (Join-Path $roundDir 'estimates.json') -Raw | ConvertFrom-Json
    $sample = Get-Content -LiteralPath (Join-Path $roundDir 'sample.json') -Raw | ConvertFrom-Json
    if ($sample.times.Count -ne 20 -or $sample.iters.Count -ne 20 -or
        (Get-FileHash -LiteralPath $executable).Hash -ine $exeSha) {
        throw "Samples or benchmark identity changed for round $round."
    }
    $completed.Add(@{
        round=$round; lookup=$variant; executableSha256=$exeSha; partsPerWorker=$env:ROVE_PARTS_PER_WORKER_BENCH; status='measured'; startedUtc=$start
        cpuBefore=$before; cpuAfter=$after; processWallMs=$wall.Elapsed.TotalMilliseconds
        meanMs=$estimate.mean.point_estimate / 1000000.0
    })
}
$completed.ToArray() | ConvertTo-Json -AsArray -Depth 6 |
    Tee-Object -FilePath (Join-Path $out 'rounds.json')
if (@($completed | Where-Object { $_.status -ne 'measured' }).Count) {
    throw 'At least one round did not reach the planned low-load start condition.'
}

# Compare instrumentation-disabled builds first. Measure enabled phases separately
# so timestamping and writing the rows do not affect the paired benchmark estimates.
$admissions = [Collections.Generic.List[object]]::new()
$deadline = [DateTimeOffset]::UtcNow.AddSeconds($environment.admissionTimeoutSeconds)
do {
    $before = @(Get-RoveHostCpu -Samples 3)
    $admissions.Add(@{ utc=[DateTimeOffset]::UtcNow.ToString('o'); cpuPercent=$before })
    $admitted = ($before.Count -eq 3 -and ($before | Measure-Object -Maximum).Maximum -le $environment.admissionCpuMaxPercent)
} while (-not $admitted -and [DateTimeOffset]::UtcNow -lt $deadline)
if (-not $admitted) { throw 'The partition trace did not reach the planned low-load start condition.' }
$traceArgs = @('--bench','--noplot','--profile-time','4','syntax/csharp_visible_1mb_unity')
$traceLog = Join-Path $out 'partitions.log'
$env:ROVE_CSHARP_PART_TRACE = '1'
try {
    & $executables.timed @traceArgs 1> (Join-Path $out 'trace-stdout.log') 2> $traceLog
    if ($LASTEXITCODE -ne 0) { throw 'The partition trace did not finish.' }
} finally { Remove-Item Env:ROVE_CSHARP_PART_TRACE }
$batches = @(Select-String -LiteralPath $traceLog -Pattern '^ROVE_PART_BATCH ').Count
$stages = @(Select-String -LiteralPath $traceLog -Pattern '^ROVE_PART_STAGE ').Count
if ($batches -lt 20 -or $stages -lt 2 * $batches) { throw "Incomplete partition trace $batches/$stages." }
[ordered]@{
    lane=$env:ROVE_BENCHMARK_LANE; source=$env:GITHUB_SHA; bundleSource=$manifest.diagnosticSource; executableSha256=$exeHashes.timed
    traceArgs=$traceArgs; batches=$batches; stages=$stages; admissions=$admissions.ToArray()
} | ConvertTo-Json -Depth 6 | Set-Content -LiteralPath (Join-Path $out 'trace-run.json')
