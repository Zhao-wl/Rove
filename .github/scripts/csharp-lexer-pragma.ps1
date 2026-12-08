$ErrorActionPreference = 'Stop'
$work = Join-Path $env:RUNNER_TEMP 'rove-csharp-lexer-opt'
$out = Join-Path $env:GITHUB_WORKSPACE 'csharp-lexer-results'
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

$version = 'tree-sitter-c-sharp-0.23.5'
$archive = Join-Path $work 'grammar.crate'
$crateSha = 'c1aac67f1ad71de1d6d39708d34811081c26dfa495658de6c14c34200849357c'
Invoke-WebRequest -Uri "https://static.crates.io/crates/tree-sitter-c-sharp/$version.crate" -OutFile $archive
if ((Get-FileHash -LiteralPath $archive).Hash -ine $crateSha) { throw 'Locked C# grammar digest differs.' }
tar -xzf $archive -C $work
if ($LASTEXITCODE) { throw 'Failed to extract pinned crate.' }
$crate = Join-Path $work $version
$parser = Join-Path $crate 'src/parser.c'
$original = Get-FileHash -LiteralPath $parser
$off = '#pragma optimize("", off)'
$on = '#pragma optimize("", on)'
$originalParser = Get-Content -LiteralPath $parser -Raw
if ([regex]::Matches($originalParser, [regex]::Escape($off)).Count -ne 1) {
    throw 'Unexpected locked MSVC pragma.'
}
$cfg = Join-Path $work 'local-source.toml'
@"
[patch.crates-io]
tree-sitter-c-sharp = { path = "$($crate.Replace('\','/'))" }
"@ | Set-Content -LiteralPath $cfg
$lockText = Get-Content -LiteralPath 'Cargo.lock' -Raw
$lockPattern = '(?m)(^name = "tree-sitter-c-sharp"\r?\nversion = "0\.23\.5"\r?\n)source = "registry\+https://github\.com/rust-lang/crates\.io-index"\r?\nchecksum = "' + $crateSha + '"\r?\n'
if ([regex]::Matches($lockText, $lockPattern).Count -ne 1) {
    throw 'Did not find exactly one locked grammar registry record.'
}
Set-Content -LiteralPath 'Cargo.lock' -NoNewline -Value ([regex]::Replace($lockText, $lockPattern, '$1'))
git --no-pager diff -- Cargo.lock | Set-Content -LiteralPath (Join-Path $out 'local-source-lock.diff')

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
$environment = [ordered]@{
    source=$head; reference=$reference; originalBenchmarkGitBlob=$blob; case=$case
    crateSha256=$crateSha; crateVersion=$version
    originalParserSha256=$original.Hash.ToLowerInvariant()
    scannerSha256=(Get-FileHash -LiteralPath (Join-Path $crate 'src/scanner.c')).Hash.ToLowerInvariant()
    cCompiler=(Get-Item -LiteralPath $cl).VersionInfo.FileVersion
    processors=[Environment]::ProcessorCount
    processor=@(Get-CimInstance Win32_Processor | Select-Object Name,NumberOfCores,NumberOfLogicalProcessors)
}
$envPath = Join-Path $out 'environment.json'
$environment | ConvertTo-Json -Depth 6 | Set-Content -LiteralPath $envPath

$executables = @{}
foreach ($arm in @('stock','pragma-on')) {
    if ($arm -eq 'pragma-on') {
        Set-Content -LiteralPath $parser -Value ($originalParser.Replace($off,$on)) -NoNewline
        $environment['modifiedParserSha256'] = (Get-FileHash -LiteralPath $parser).Hash.ToLowerInvariant()
        [ordered]@{old=$off; new=$on; exactMatches=1} | ConvertTo-Json | Set-Content -LiteralPath (Join-Path $out 'parser-difference.json')
    } elseif ((Get-FileHash -LiteralPath $parser).Hash -ne $original.Hash) {
        throw 'The control parser no longer matches the registry source.'
    }
    $compiled = @(
        & cargo --config $cfg bench --locked -p xtask --bench syntax --no-run --message-format=json |
            Tee-Object -FilePath (Join-Path $out "build-$arm.jsonl") |
            Where-Object { $_ -like '*"executable":"*' -and $_ -like '*"name":"syntax"*' } |
            ForEach-Object { ($_ | ConvertFrom-Json).executable }
    )
    if ($LASTEXITCODE -or $compiled.Count -ne 1 -or -not (Test-Path -LiteralPath $compiled[0] -PathType Leaf)) {
        throw "Build of exact benchmark failed for $arm."
    }
    $executables[$arm] = Join-Path $work "$arm.exe"
    Copy-Item -LiteralPath $compiled[0] -Destination $executables[$arm]
}
$hashes = @{}
foreach ($arm in $executables.Keys) { $hashes[$arm] = (Get-FileHash -LiteralPath $executables[$arm]).Hash.ToLowerInvariant() }
if ($hashes.stock -eq $hashes['pragma-on']) { throw 'The pragma switch did not affect the linked benchmark.' }
$environment['benchmarkExeSha256'] = $hashes
$environment | ConvertTo-Json -Depth 6 | Set-Content -LiteralPath $envPath

$round = 0
$current = Join-Path $env:GITHUB_WORKSPACE 'target/criterion/syntax/csharp_visible_1mb_unity/new'
$rounds = foreach ($arm in @('stock','pragma-on','pragma-on','stock','pragma-on','stock','stock','pragma-on')) {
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
& cargo --config $cfg test --locked -p rove-syntax 2>&1 |
    Tee-Object -FilePath (Join-Path $out 'candidate-syntax-tests.log') |
    Out-Host
if ($LASTEXITCODE) { throw 'Candidate C# syntax regression failed.' }
