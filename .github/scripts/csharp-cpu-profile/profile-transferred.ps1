$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
. (Join-Path $PSScriptRoot '../csharp-native-profile/host-cpu.ps1')

$inputDir = Join-Path $env:GITHUB_WORKSPACE 'portable-benchmark'
$benchmarkExe = Join-Path $inputDir 'syntax.exe'
$manifest = Get-Content -LiteralPath (Join-Path $inputDir 'benchmark-manifest.json') -Raw | ConvertFrom-Json
if ($manifest.debugFile -notmatch '^syntax-[a-f0-9]+\.pdb$') { throw 'Unexpected debug symbol name.' }
$pdb = Join-Path $inputDir $manifest.debugFile
$exeHash = (Get-FileHash -LiteralPath $benchmarkExe).Hash.ToLowerInvariant()
$pdbHash = (Get-FileHash -LiteralPath $pdb).Hash.ToLowerInvariant()
if ($exeHash -ne $manifest.executableSha256 -or $exeHash -ne $env:ROVE_BENCHMARK_SHA256 -or
    $pdbHash -ne $manifest.debugSha256 -or $pdbHash -ne $env:ROVE_BENCHMARK_PDB_SHA256 -or $manifest.diagnosticSource -ne $env:ROVE_BENCHMARK_BUILD) {
    throw 'The transferred executable or matching PDB has a different digest.'
}

$work = Join-Path $env:RUNNER_TEMP 'rove-shared-profiler'
$out = Join-Path $env:GITHUB_WORKSPACE 'portable-results'
$profileOut = Join-Path $out 'cpu-profile'
$null = New-Item -ItemType Directory -Path $work,$profileOut

$identity = [Security.Principal.WindowsIdentity]::GetCurrent()
$principal = [Security.Principal.WindowsPrincipal]::new($identity)
if (-not $principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
    throw 'The disposable Windows runner cannot record kernel CPU stacks.'
}
$wpr = (Get-Command wpr.exe -ErrorAction Stop).Source
$profileSpec = Join-Path $PSScriptRoot 'sampled-cpu.wprp'
& $wpr -profiles $profileSpec 2>&1 | Set-Content -LiteralPath (Join-Path $profileOut 'wpr-profiles.log')
if ($LASTEXITCODE -ne 0) { throw 'The WPR CPU stack profile could not be parsed.' }

$download = 'https://github.com/mstange/samply/releases/download/samply-v0.13.1/samply-x86_64-pc-windows-msvc.zip'
$toolHash = '8fed74dac18197bbb2520125b0199255e09709bed7903a7672a06225a5d7e976'
$toolZip = Join-Path $work 'samply.zip'
Invoke-WebRequest -Uri $download -OutFile $toolZip
if ((Get-FileHash -LiteralPath $toolZip).Hash -ine $toolHash) { throw 'Pinned converter archive hash mismatch.' }
$toolDir = Join-Path $work 'samply'
Expand-Archive -LiteralPath $toolZip -DestinationPath $toolDir
$tools = @(Get-ChildItem -LiteralPath $toolDir -Recurse -File -Filter 'samply.exe')
if ($tools.Count -ne 1) { throw 'Expected one samply.exe.' }
$samply = $tools[0].FullName
$version = & $samply --version
if ($LASTEXITCODE -ne 0 -or $version -notmatch '0\.13\.1') { throw 'Unexpected converter version.' }

# Retain the original Cargo image name during symbol loading.
$profileExe = Join-Path $inputDir ([IO.Path]::ChangeExtension($manifest.debugFile, '.exe'))
Copy-Item -LiteralPath $benchmarkExe -Destination $profileExe
if ((Get-FileHash -LiteralPath $profileExe).Hash -ine $exeHash) { throw 'The profile executable bytes changed.' }

$etl = Join-Path $work 'cpu.etl'
$instance = "RoveSyntax-$env:ROVE_BENCHMARK_LANE"
$cpu = @(Get-RoveHostCpu -Samples 3)
$profileTimeSeconds = 12
$case = 'syntax/csharp_visible_1mb_unity'
$env:CRITERION_HOME = Join-Path $work 'criterion'
& $wpr -start "$profileSpec!RoveCpu" -filemode -instancename $instance
if ($LASTEXITCODE -ne 0) { throw 'WPR could not start the isolated CPU sampling session.' }
$stopped = $false
try {
    $start = @{
        FilePath=$profileExe; PassThru=$true; WindowStyle='Hidden'
        WorkingDirectory=$work
        ArgumentList=@('--bench','--noplot','--profile-time',"$profileTimeSeconds",$case)
        RedirectStandardOutput=(Join-Path $profileOut 'benchmark.stdout.log')
        RedirectStandardError=(Join-Path $profileOut 'benchmark.stderr.log')
    }
    $proc = Start-Process @start
    try {
        if (-not $proc.WaitForExit(120000)) {
            $proc.Kill()
            $proc.WaitForExit()
            throw 'The profiled benchmark timed out.'
        }
        $pidToAnalyze = $proc.Id
        if ($proc.ExitCode -ne 0) { throw "The sampled benchmark failed with code $($proc.ExitCode)." }
    } finally {
        $proc.Dispose()
    }
    & $wpr -stop $etl -skipPdbGen -compress -instancename $instance
    if ($LASTEXITCODE -ne 0 -or -not (Test-Path -LiteralPath $etl)) { throw 'WPR failed to save the CPU trace.' }
    $stopped = $true
} finally {
    if (-not $stopped) { & $wpr -cancel -instancename $instance | Out-Host }
}

$data = Join-Path $work 'pid-samples.json'
& $samply import $etl --pid $pidToAnalyze --save-only -o $data 2>&1 |
    Tee-Object -FilePath (Join-Path $profileOut 'converter.log') | Out-Host
if ($LASTEXITCODE -ne 0 -or -not (Test-Path -LiteralPath $data)) { throw 'CPU trace import failed.' }

[ordered]@{
    lane=$env:ROVE_BENCHMARK_LANE; source=$env:GITHUB_SHA; binarySource=$manifest.diagnosticSource
    case=$case; profileTimeSeconds=$profileTimeSeconds; cpuBefore=$cpu
    benchmarkExeSha256=$exeHash; benchmarkPdbSha256=$pdbHash
    benchmarkPid=$pidToAnalyze; converterZipSha256=$toolHash; converterVersion=$version
    traceSha256=(Get-FileHash -LiteralPath $etl).Hash.ToLowerInvariant()
    scope='CPU stack attribution outside the unprofiled timing rounds'
} | ConvertTo-Json -Depth 5 | Set-Content -LiteralPath (Join-Path $profileOut 'environment.json')

& python (Join-Path $PSScriptRoot 'summarize.py') $data $profileExe $pidToAnalyze (Join-Path $profileOut 'hotspots.json')
if ($LASTEXITCODE -ne 0) { throw 'Target CPU stacks could not be attributed.' }
