$ErrorActionPreference = 'Stop'
$work = Join-Path $env:RUNNER_TEMP 'rove-csharp-cpu-profile'
$out = Join-Path $env:GITHUB_WORKSPACE 'csharp-cpu-results'
$null = New-Item -ItemType Directory -Path $work,$out
$reference = '4d43e9e91dd6881ec4404f9b3fcfdff2c9f7df40'
$case = 'syntax/csharp_visible_1mb_unity'
$benchmarkBlob = git rev-parse 'HEAD:xtask/benches/syntax.rs'
if ($LASTEXITCODE -ne 0 -or $benchmarkBlob -ne 'b5124d33717eef9c5326207463299ee4e4a6494f') {
    throw 'The original Criterion case or fixture has changed.'
}
git merge-base --is-ancestor $reference HEAD
if ($LASTEXITCODE) { throw 'The signed reference is not an ancestor.' }
$envInfo = [ordered]@{
    source = (git rev-parse HEAD)
    reference = $reference
    originalBenchmarkGitBlob = $benchmarkBlob
    originalCase = $case
    purpose = 'CPU stack attribution, outside Criterion release timing'
    processors = [Environment]::ProcessorCount
    cpu = @(Get-CimInstance Win32_Processor | Select-Object Name,NumberOfCores,NumberOfLogicalProcessors)
    rust = @(rustc -vV)
}
$envFile = Join-Path $out 'environment.json'
$envInfo | ConvertTo-Json -Depth 7 | Set-Content -LiteralPath $envFile

$identity = [Security.Principal.WindowsIdentity]::GetCurrent()
$principal = [Security.Principal.WindowsPrincipal]::new($identity)
if (-not $principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
    throw 'The disposable Windows runner cannot record kernel CPU stacks.'
}
$wpr = (Get-Command wpr.exe -ErrorAction Stop).Source
$profileSpec = Join-Path $PSScriptRoot 'sampled-cpu.wprp'
& $wpr -profiles $profileSpec 2>&1 | Tee-Object -FilePath (Join-Path $out 'wpr-profiles.log') | Out-Host
if ($LASTEXITCODE) { throw 'The WPR CPU stack profile could not be parsed.' }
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
$envInfo['converterZipSha256'] = $toolHash
$envInfo['converterVersion'] = (& $samply --version)
if ($LASTEXITCODE -or $envInfo['converterVersion'] -notmatch '0\.13\.1') { throw 'Unexpected converter version.' }

$sdkBins = Join-Path ([Environment]::GetEnvironmentVariable('ProgramFiles(x86)')) 'Windows Kits/10/bin'
$fxc = Get-ChildItem -LiteralPath $sdkBins -Directory |
    Sort-Object Name -Descending |
    ForEach-Object { Join-Path $_.FullName 'x64/fxc.exe' } |
    Where-Object { Test-Path -LiteralPath $_ -PathType Leaf } |
    Select-Object -First 1
if (-not $fxc) { throw 'The Windows SDK shader compiler is missing.' }
$env:PATH = "$(Split-Path -Parent $fxc);$env:PATH"
$config = Join-Path $work 'symbols.toml'
@"
[profile.bench.package.xtask]
debug = 2
[profile.bench.package.rove-syntax]
debug = 2
[profile.bench.package.tree-sitter]
debug = 2
[profile.bench.package.tree-sitter-c-sharp]
debug = 2
"@ | Set-Content -LiteralPath $config
$benchExe = @(
    & cargo --config $config bench --locked -p xtask --bench syntax --no-run --message-format=json |
        Where-Object { $_ -like '*"executable":"*' -and $_ -like '*"name":"syntax"*' } |
        ForEach-Object { ($_ | ConvertFrom-Json).executable }
)
if ($LASTEXITCODE -or $benchExe.Count -ne 1 -or -not (Test-Path -LiteralPath $benchExe[0] -PathType Leaf)) {
    throw 'The original benchmark did not build.'
}
$benchExe = $benchExe[0]
$pdb = [IO.Path]::ChangeExtension($benchExe,'.pdb')
if (-not (Test-Path -LiteralPath $pdb -PathType Leaf)) { throw 'Matching benchmark PDB was not emitted.' }
$envInfo['benchmarkExeSha256'] = (Get-FileHash -LiteralPath $benchExe).Hash.ToLowerInvariant()
$envInfo['benchmarkPdbSha256'] = (Get-FileHash -LiteralPath $pdb).Hash.ToLowerInvariant()
$envInfo | ConvertTo-Json -Depth 7 | Set-Content -LiteralPath $envFile

$etl = Join-Path $work 'cpu.etl'
$instance = 'RoveCSharpBench'
& $wpr -start "$profileSpec!RoveCpu" -filemode -instancename $instance
if ($LASTEXITCODE) { throw 'WPR could not start the isolated session.' }
$stopped = $false
try {
    $start = @{
        FilePath=$benchExe; PassThru=$true; Wait=$true; WindowStyle='Hidden'
        WorkingDirectory=$env:GITHUB_WORKSPACE
        ArgumentList=@('--bench','--noplot','--profile-time','12',$case)
        RedirectStandardOutput=(Join-Path $out 'benchmark.stdout.log')
        RedirectStandardError=(Join-Path $out 'benchmark.stderr.log')
    }
    $proc = Start-Process @start
    & $wpr -stop $etl -skipPdbGen -compress -instancename $instance
    if ($LASTEXITCODE -or -not (Test-Path -LiteralPath $etl)) { throw 'WPR failed to save the CPU trace.' }
    $stopped = $true
    if ($proc.ExitCode -ne 0) { throw "The sampled benchmark failed with code $($proc.ExitCode)." }
    $envInfo['benchmarkPid'] = $proc.Id
    $envInfo['traceSha256'] = (Get-FileHash -LiteralPath $etl).Hash.ToLowerInvariant()
    $envInfo | ConvertTo-Json -Depth 7 | Set-Content -LiteralPath $envFile
} finally {
    if (-not $stopped) { & $wpr -cancel -instancename $instance | Out-Host }
}
$profile = Join-Path $work 'pid-samples.json'
& $samply import $etl --pid $proc.Id --save-only -o $profile 2>&1 |
    Tee-Object -FilePath (Join-Path $out 'converter.log') | Out-Host
if ($LASTEXITCODE -or -not (Test-Path -LiteralPath $profile)) { throw 'CPU trace import failed.' }
& python (Join-Path $PSScriptRoot 'summarize.py') $profile $benchExe $proc.Id (Join-Path $out 'hotspots.json')
if ($LASTEXITCODE) { throw 'Target CPU stacks could not be attributed.' }
