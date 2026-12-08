$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
. (Join-Path $PSScriptRoot 'host-cpu.ps1')

$inputDir = Join-Path $env:GITHUB_WORKSPACE 'portable-benchmark'
$manifestPath = Join-Path $inputDir 'benchmark-manifest.json'
$manifest = Get-Content -LiteralPath $manifestPath -Raw | ConvertFrom-Json
if ($manifest.measurementSource -ne $env:GITHUB_SHA -or
    $manifest.source -ne '9a4922d9f4e21bd303301dc0b500a24a64a4282c' -or
    $manifest.originalBenchmarkGitBlob -ne 'b5124d33717eef9c5326207463299ee4e4a6494f' -or
    $manifest.fixtureSha256 -ne '948cdd4a5d70199d6e5347d1be35e4f80601ded37d35fb9594216f364ee759cb' -or
    $manifest.builds.Count -ne 2 -or
    $manifest.builds[0].exeSha256 -eq $manifest.builds[1].exeSha256) {
    throw 'The transferred pair does not match the original benchmark and fixture.'
}
$builds = @{}
foreach ($entry in $manifest.builds) {
    if ($entry.arm -notin @('base', 'pgo') -or $builds.ContainsKey($entry.arm)) {
        throw 'Unexpected build arm in the transferred pair.'
    }
    $image = Join-Path $inputDir "$($entry.arm).exe"
    if ((Get-FileHash -LiteralPath $image).Hash -ine $entry.exeSha256) { throw "Invalid digest for $image." }
    $builds[$entry.arm] = $entry.exeSha256
}

$out = Join-Path $env:GITHUB_WORKSPACE 'portable-results'
$null = New-Item -ItemType Directory -Path $out
$benchmarkArguments = @('--bench', '--noplot', '--sample-size', '20', '--measurement-time', '1',
    '--warm-up-time', '0.3', 'syntax/csharp_visible_1mb_unity')
$cpu = Get-CimInstance Win32_Processor |
    Select-Object Name, NumberOfCores, NumberOfLogicalProcessors, MaxClockSpeed, CurrentClockSpeed
$os = Get-CimInstance Win32_OperatingSystem | Select-Object Caption, Version, BuildNumber
$environment = [ordered]@{
    lane=$env:ROVE_BENCHMARK_LANE; source=$env:GITHUB_SHA
    executableSha256=$builds; arguments=$benchmarkArguments
    processor=@($cpu); os=$os; imageVersion=$env:ImageVersion
    logicalProcessors=[Environment]::ProcessorCount
    admissionCpuMaxPercent=15; admissionTimeoutSeconds=120
}
$environment | ConvertTo-Json -Depth 5 | Set-Content -LiteralPath (Join-Path $out 'environment.json')

$completed = [Collections.Generic.List[object]]::new()
$schedule = @('base', 'pgo', 'pgo', 'base', 'pgo', 'base', 'base', 'pgo')
foreach ($round in 1..$schedule.Count) {
    $arm = $schedule[$round - 1]
    $executable = Join-Path $inputDir "$arm.exe"
    $exeSha = $builds[$arm]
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
        $completed.Add(@{ round=$round; arm=$arm; status='not-started'; cpuBefore=$before })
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
        round=$round; arm=$arm; status='measured'; startedUtc=$start
        cpuBefore=$before; cpuAfter=$after; processWallMs=$wall.Elapsed.TotalMilliseconds
        meanMs=$estimate.mean.point_estimate / 1000000.0
    })
}
$completed.ToArray() | ConvertTo-Json -AsArray -Depth 6 |
    Tee-Object -FilePath (Join-Path $out 'rounds.json')
if (@($completed | Where-Object { $_.status -ne 'measured' }).Count) {
    throw 'At least one round did not reach the planned low-load start condition.'
}
