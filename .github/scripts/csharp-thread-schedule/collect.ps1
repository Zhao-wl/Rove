$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
. (Join-Path $PSScriptRoot '../csharp-native-profile/host-cpu.ps1')

$work = Join-Path $env:RUNNER_TEMP 'rove-thread-schedule'
$inputDir = Join-Path $env:GITHUB_WORKSPACE 'portable-benchmark'
$out = Join-Path $env:GITHUB_WORKSPACE 'schedule-results'
$null = New-Item -ItemType Directory -Path $work,$out
$benchmark = Join-Path $inputDir 'syntax-timed.exe'
$manifest = Get-Content -LiteralPath (Join-Path $inputDir 'benchmark-manifest.json') -Raw | ConvertFrom-Json
$benchmarkHash = (Get-FileHash -LiteralPath $benchmark).Hash.ToLowerInvariant()
if ($manifest.diagnosticSource -ne $env:GITHUB_SHA -or $benchmarkHash -ne $manifest.executables.timed.sha256 -or
    $manifest.packedProfileSha256 -ne '6ad7c9f60ca50f93b14613263a9dfb20816b85e46ad5b4d9cf2e1cf23ce7ced7') {
    throw 'The QPC-enabled benchmark does not match the pinned build.'
}

$vswhere = Join-Path ([Environment]::GetEnvironmentVariable('ProgramFiles(x86)')) 'Microsoft Visual Studio/Installer/vswhere.exe'
$installation = & $vswhere -latest -products '*' -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath
if ($LASTEXITCODE -ne 0 -or -not $installation) { throw 'Windows native compiler not found.' }
Import-Module (Join-Path $installation 'Common7/Tools/Microsoft.VisualStudio.DevShell.dll')
Enter-VsDevShell -VsInstallPath $installation -SkipAutomaticLocation -DevCmdArguments '-arch=x64 -host_arch=x64'
$exporter = Join-Path $work 'export-scheduler-events.exe'
$source = Join-Path $PSScriptRoot 'export-scheduler-events.c'
Push-Location -LiteralPath $work
try {
    cl.exe /nologo /W4 /WX /O2 /MT /utf-8 $source "/Fe:$exporter" advapi32.lib
    if ($LASTEXITCODE -ne 0) { throw 'Could not build the native ETW data reader.' }
} finally { Pop-Location }

$principal = [Security.Principal.WindowsPrincipal]::new([Security.Principal.WindowsIdentity]::GetCurrent())
if (-not $principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) { throw 'Kernel tracing is unavailable on this runner.' }
$wpr = (Get-Command wpr.exe -ErrorAction Stop).Source
$profile = Join-Path $PSScriptRoot 'thread-schedule.wprp'
& $wpr -profiles $profile 2>&1 | Set-Content -LiteralPath (Join-Path $out 'wpr-profile.log')
if ($LASTEXITCODE -ne 0) { throw 'The custom context-switch profile is invalid.' }

$case = 'syntax/csharp_visible_1mb_unity'
$env:ROVE_PARTS_PER_WORKER_BENCH = '8'
$env:ROVE_CSHARP_FOLD_WALK = 'native'
$env:ROVE_TRACE_CSHARP_PLAN = '1'
$env:ROVE_SYNTAX_TRACE = '1'
& $benchmark --test $case 1> (Join-Path $out 'benchmark-check.log') 2> (Join-Path $out 'partition-check.log')
if ($LASTEXITCODE -ne 0 -or -not (Select-String -LiteralPath (Join-Path $out 'partition-check.log') -Pattern 'ROVE_NATIVE_FOLD executed' -Quiet) -or
    -not (Select-String -LiteralPath (Join-Path $out 'partition-check.log') -Pattern 'parse\+fold\+query \(parallel parts\)' -Quiet)) {
    throw 'The unchanged benchmark did not execute the expected parallel path.'
}
Remove-Item Env:ROVE_TRACE_CSHARP_PLAN,Env:ROVE_SYNTAX_TRACE
$admissions = [Collections.Generic.List[object]]::new()
$deadline = [DateTimeOffset]::UtcNow.AddSeconds(120)
do {
    $cpu = @(Get-RoveHostCpu -Samples 3)
    $admissions.Add(@{ utc=[DateTimeOffset]::UtcNow.ToString('o'); cpuPercent=$cpu })
    $admitted = $cpu.Count -eq 3 -and ($cpu | Measure-Object -Maximum).Maximum -le 15
} while (-not $admitted -and [DateTimeOffset]::UtcNow -lt $deadline)
if (-not $admitted) { throw 'The runner did not reach the planned low-load admission condition.' }

$etl = Join-Path $work 'thread-schedule.etl'
$instance = "RoveSyntaxSchedule-$env:ROVE_BENCHMARK_LANE"
$argsToRun = @('--bench','--noplot','--profile-time','8',$case)
$env:CRITERION_HOME = Join-Path $work 'criterion'
$env:ROVE_CSHARP_PART_TRACE = '1'
& $wpr -start "$profile!RoveSchedule" -filemode -instancename $instance
if ($LASTEXITCODE -ne 0) { throw 'WPR could not start the isolated scheduler trace.' }
$stopped = $false
try {
    $start = @{
        FilePath=$benchmark; ArgumentList=$argsToRun; WorkingDirectory=$work; WindowStyle='Hidden'; PassThru=$true
        RedirectStandardOutput=(Join-Path $out 'benchmark-stdout.log')
        RedirectStandardError=(Join-Path $out 'partition-qpc.log')
    }
    $proc = Start-Process @start
    try {
        if (-not $proc.WaitForExit(120000)) {
            $proc.Kill()
            $proc.WaitForExit()
            throw 'The profiled benchmark timed out.'
        }
        $benchmarkPid = $proc.Id
        if ($proc.ExitCode -ne 0) { throw "The sampled benchmark exited $($proc.ExitCode)." }
    } finally { $proc.Dispose() }
    & $wpr -stop $etl -skipPdbGen -compress -instancename $instance
    if ($LASTEXITCODE -ne 0 -or -not (Test-Path -LiteralPath $etl)) { throw 'WPR did not save the ETL.' }
    $stopped = $true
} finally {
    Remove-Item Env:ROVE_CSHARP_PART_TRACE
    if (-not $stopped) { & $wpr -cancel -instancename $instance | Out-Host }
}

$analyzer = Join-Path $PSScriptRoot 'analyze-scheduler.py'
$partitionLog = Join-Path $out 'partition-qpc.log'
$ids = Join-Path $out 'thread-ids.txt'
$events = Join-Path $out 'benchmark-thread-events.csv'
$header = Join-Path $out 'trace-header.json'
& python $analyzer ids $partitionLog $ids
if ($LASTEXITCODE -ne 0) { throw 'Could not identify profiled thread IDs.' }
& $exporter $etl $benchmarkPid $ids $events 1> $header
if ($LASTEXITCODE -ne 0) { throw 'Could not decode the QPC context-switch records. Inspect trace-header.json.' }

[ordered]@{
    lane=$env:ROVE_BENCHMARK_LANE; source=$env:GITHUB_SHA
    cpu=@(Get-CimInstance Win32_Processor | Select-Object Name,NumberOfCores,NumberOfLogicalProcessors)
    os=@(Get-CimInstance Win32_OperatingSystem | Select-Object Caption,Version,BuildNumber)
    admissions=$admissions.ToArray(); benchmarkExeSha256=$benchmarkHash; benchmarkPid=$benchmarkPid
    rawEtlSha256=(Get-FileHash -LiteralPath $etl).Hash.ToLowerInvariant()
    targetEventsSha256=(Get-FileHash -LiteralPath $events).Hash.ToLowerInvariant()
    partitionLogSha256=(Get-FileHash -LiteralPath $partitionLog).Hash.ToLowerInvariant()
    args=$argsToRun; scope='Guest Windows kernel scheduling events filtered to benchmark threads.'
} | ConvertTo-Json -Depth 6 | Set-Content -LiteralPath (Join-Path $out 'environment.json')
& python $analyzer analyze $partitionLog $events $header (Join-Path $out 'schedule-verification.json')
exit $LASTEXITCODE
