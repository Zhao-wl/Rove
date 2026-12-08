$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
$product = '4d43e9e91dd6881ec4404f9b3fcfdff2c9f7df40'
$scriptRoot = $PSScriptRoot
$work = Join-Path $env:RUNNER_TEMP 'rove-native-profile'
$out = Join-Path $env:GITHUB_WORKSPACE 'profile-results'
$null = New-Item -ItemType Directory -Path $work,$out
$source = Join-Path $work 'reference'
git -C $env:GITHUB_WORKSPACE worktree add --detach $source $product
if ($LASTEXITCODE -ne 0 -or (git -C $source rev-parse HEAD) -ne $product) {
    throw 'Reference checkout did not resolve to the signed source.'
}
$original = Join-Path $source 'xtask/benches/syntax.rs'
$blob = git -C $source rev-parse 'HEAD:xtask/benches/syntax.rs'
if ($blob -ne 'b5124d33717eef9c5326207463299ee4e4a6494f') { throw 'Original benchmark changed.' }
$fixture = Join-Path $work 'sample.cs'
$fixtureTool = Join-Path $work 'fixture.exe'
Push-Location -LiteralPath $source
try {
    rustc (Join-Path $scriptRoot 'fixture-reference.rs') -o $fixtureTool
    if ($LASTEXITCODE -ne 0) { throw 'The benchmark fixture generator failed to build.' }
} finally { Pop-Location }
& $fixtureTool > $fixture
if ($LASTEXITCODE -ne 0 -or (Get-Item -LiteralPath $fixture).Length -ne 1000000 -or
    (Get-FileHash -LiteralPath $fixture).Hash -ine '948cdd4a5d70199d6e5347d1be35e4f80601ded37d35fb9594216f364ee759cb') {
    throw 'The generated benchmark fixture does not match the previously verified original input.'
}
Copy-Item -LiteralPath (Join-Path $scriptRoot 'ranges.txt') -Destination $work

$vswhere = Join-Path ([Environment]::GetEnvironmentVariable('ProgramFiles(x86)')) 'Microsoft Visual Studio/Installer/vswhere.exe'
$installation = & $vswhere -latest -products '*' -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath
if ($LASTEXITCODE -ne 0 -or -not $installation) { throw 'The hosted Visual Studio C toolchain was not found.' }
Import-Module (Join-Path $installation 'Common7/Tools/Microsoft.VisualStudio.DevShell.dll')
Enter-VsDevShell -VsInstallPath $installation -SkipAutomaticLocation -DevCmdArguments '-arch=x64 -host_arch=x64'
$llvmBin = Join-Path $env:ProgramFiles 'LLVM/bin'
$clang = Join-Path $llvmBin 'clang.exe'
$profdata = Join-Path $llvmBin 'llvm-profdata.exe'
if (-not (Test-Path -LiteralPath $clang) -or -not (Test-Path -LiteralPath $profdata)) { throw 'Hosted LLVM PGO tools unavailable.' }
$pins = @(
    @{name='tree-sitter'; version='0.25.10'; hex='78f873475d258561b06f1c595d93308a7ed124d9977cb26b148c2084a4a3cc87'},
    @{name='tree-sitter-c-sharp'; version='0.23.5'; hex='c1aac67f1ad71de1d6d39708d34811081c26dfa495658de6c14c34200849357c'}
)
foreach ($pin in $pins) {
    $pkg = "$($pin.name)-$($pin.version)"
    $archive = Join-Path $work "$pkg.crate"
    Invoke-WebRequest -Uri "https://static.crates.io/crates/$($pin.name)/$pkg.crate" -OutFile $archive
    if ((Get-FileHash -LiteralPath $archive).Hash -ine $pin.hex) { throw "Pinned $pkg digest differs." }
    tar -xzf $archive -C $work
    if ($LASTEXITCODE -ne 0) { throw "Could not extract $pkg." }
}
$core = Join-Path $work 'tree-sitter-0.25.10'
$grammar = Join-Path $work 'tree-sitter-c-sharp-0.23.5'
$native = @(
    @{ name='tree-sitter'; path=(Join-Path $core 'src/lib.c') },
    @{ name='csharp-parser'; path=(Join-Path $grammar 'src/parser.c') },
    @{ name='csharp-scanner'; path=(Join-Path $grammar 'src/scanner.c') }
)
$cc = @('--target=x86_64-pc-windows-msvc', '-O2', '-DNDEBUG', '-D_POSIX_C_SOURCE=200112L',
    '-D_DEFAULT_SOURCE', '-D_DARWIN_C_SOURCE', "-I$core/include", "-I$core/src", "-I$core/wasm", "-I$grammar/src")
$windowsLibraries = @('-ladvapi32','-lbcrypt','-lshell32','-lpsapi')
$trainFiles = @(Get-ChildItem -LiteralPath (Join-Path $source 'tools/rove-indexer-cs') -File -Filter '*.cs' | Sort-Object Name)
if ($trainFiles.Count -lt 10) { throw 'Training source set is incomplete.' }
$environment = [ordered]@{
    source = $product
    originalBenchmarkGitBlob = $blob
    fixtureSha256 = (Get-FileHash -LiteralPath $fixture).Hash.ToLowerInvariant()
    rangesSha256 = (Get-FileHash -LiteralPath (Join-Path $work 'ranges.txt')).Hash.ToLowerInvariant()
    compiler = @(& $clang --version)
    processors = [Environment]::ProcessorCount
    compilerArgs = $cc
    trainingSet = @($trainFiles | ForEach-Object {
        [pscustomobject]@{ file=$_.Name; bytes=$_.Length; sha256=(Get-FileHash -LiteralPath $_.FullName).Hash.ToLowerInvariant() }
    })
}
$environment | ConvertTo-Json -Depth 6 | Set-Content -LiteralPath (Join-Path $out 'environment.json')
function Build-Native([string] $Arm, [string[]] $Flags) {
    $dir = Join-Path $work $Arm
    $null = New-Item -ItemType Directory -Path $dir
    foreach ($unit in $native) {
        $obj = Join-Path $dir ($unit.name + '.obj')
        & $clang @cc @Flags -c $unit.path -o $obj
        if ($LASTEXITCODE -ne 0) { throw "C compilation failed for $Arm/$($unit.name)." }
        $obj
    }
}
$instrumented = @(Build-Native 'instrumented' @('-fprofile-instr-generate'))
$trainer = Join-Path $work 'trainer.exe'
& $clang @cc (Join-Path $scriptRoot 'train.c') @instrumented -fprofile-instr-generate @windowsLibraries -o $trainer
if ($LASTEXITCODE -ne 0) { throw 'Profile training binary failed to link.' }
$profileRaw = Join-Path $work 'training.profraw'
$profile = Join-Path $work 'training.profdata'
$env:LLVM_PROFILE_FILE = $profileRaw
$arguments = @($trainFiles.FullName)
& $trainer @arguments | Tee-Object -FilePath (Join-Path $out 'training.log')
if ($LASTEXITCODE -ne 0 -or -not (Test-Path -LiteralPath $profileRaw)) { throw 'Training profiles were not produced.' }
Remove-Item Env:LLVM_PROFILE_FILE
Push-Location -LiteralPath $work
try {
    & $profdata merge -o 'training.profdata' 'training.profraw'
    if ($LASTEXITCODE -ne 0 -or -not (Test-Path -LiteralPath $profile -PathType Leaf)) {
        throw 'LLVM could not write the merged training profile.'
    }
    & $profdata show 'training.profdata' | Set-Content -LiteralPath (Join-Path $out 'profile-summary.txt')
    if ($LASTEXITCODE -ne 0) { throw 'LLVM profile inspection failed.' }
} finally { Pop-Location }
$builds = @{}
foreach ($arm in @('base','pgo')) {
    $flags = if ($arm -eq 'pgo') { @("-fprofile-instr-use=$profile",'-Werror=profile-instr-out-of-date') } else { @() }
    $objects = @(Build-Native $arm $flags)
    $exe = Join-Path (Join-Path $work $arm) 'parse.exe'
    & $clang @cc (Join-Path $scriptRoot 'input-abba/input.c') @objects @windowsLibraries -o $exe
    if ($LASTEXITCODE -ne 0) { throw "Comparison binary link failed for $arm." }
    $builds[$arm] = $exe
}
$environment['profileSha256'] = (Get-FileHash -LiteralPath $profile).Hash.ToLowerInvariant()
$environment['exeSha256'] = @{base=(Get-FileHash -LiteralPath $builds.base).Hash.ToLowerInvariant(); pgo=(Get-FileHash -LiteralPath $builds.pgo).Hash.ToLowerInvariant()}
$environment | ConvertTo-Json -Depth 6 | Set-Content -LiteralPath (Join-Path $out 'environment.json')
$round = 0
$rows = [Collections.Generic.List[object]]::new()
Push-Location -LiteralPath $work
try {
    foreach ($arm in @('base','pgo','pgo','base','pgo','base','base','pgo')) {
        $round++
        $cpu = @((Get-CimInstance Win32_Processor).LoadPercentage)
        $data = @(& $builds[$arm] chunks)
        if ($LASTEXITCODE -ne 0 -or $data.Count -ne 9) { throw "Invalid round $round." }
        $data | Set-Content -LiteralPath (Join-Path $out ("round-$round.csv"))
        foreach ($row in ($data | ConvertFrom-Csv -Header sample,cycles,wallMs,nodes,treeHash)){
            if ($row.nodes -ne '253017' -or $row.treeHash -ne '2cc4a8fe7f30415b') { throw "Original tree fingerprint changed on round $round." }
            $rows.Add([pscustomobject]@{
                round=$round; arm=$arm; sample=[int]$row.sample; cycles=[uint64]$row.cycles
                wallMs=[double]$row.wallMs; nodes=[int]$row.nodes; treeHash=$row.treeHash; cpuBefore=($cpu -join '/')
            })
        }
    }
} finally { Pop-Location }
$rows.ToArray() | Export-Csv -LiteralPath (Join-Path $out 'all-samples.csv') -NoTypeInformation
$rows | Group-Object round | ForEach-Object {
    $values = @($_.Group | Sort-Object cycles)
    [pscustomobject]@{
        round=$_.Name; arm=$values[0].arm; samples=$_.Count; medianCycles=$values[4].cycles
        wallValues=@($_.Group.wallMs | Sort-Object); cpuBefore=$values[0].cpuBefore
    }
} | ConvertTo-Json -Depth 5 | Tee-Object -FilePath (Join-Path $out 'results.json')
