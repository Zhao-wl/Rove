param(
    [string] $PinnedProfile,
    [switch] $ExportSymbols,
    [switch] $RegenerateOnly,
    [ValidateSet('reference','usedLinks')] [string] $ReductionProbe,
    [ValidateSet('rove-native-profile','rove-native-rebuild-longer-path')] [string] $WorkName = 'rove-native-profile'
)

$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
$product = '9a4922d9f4e21bd303301dc0b500a24a64a4282c'
$scriptRoot = $PSScriptRoot
$work = Join-Path $env:RUNNER_TEMP $WorkName
$out = Join-Path $env:GITHUB_WORKSPACE 'profile-results'
if ($ReductionProbe) {
    $work = Join-Path $env:RUNNER_TEMP "rove-reduction-$ReductionProbe"
    $out = Join-Path $env:GITHUB_WORKSPACE "reduction-$ReductionProbe"
}
$null = New-Item -ItemType Directory -Path $work,$out
$source = Join-Path $work 'reference'
git -C $env:GITHUB_WORKSPACE worktree add --detach $source $product
if ($LASTEXITCODE -ne 0 -or (git -C $source rev-parse HEAD) -ne $product) {
    throw 'Reference checkout did not resolve to the signed source.'
}
$syntaxTree = git -C $source rev-parse 'HEAD:crates/rove-syntax'
if ($LASTEXITCODE -ne 0 -or $syntaxTree -ne '26bdef27e10626274d3ada5e977e433353e106b5') {
    throw 'The measured folding traversal differs.'
}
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
$stackSource = Join-Path $core 'src/stack.c'
$originalStackHash = (Get-FileHash -LiteralPath $stackSource).Hash.ToLowerInvariant()
if ($ReductionProbe -eq 'usedLinks') {
    $originalStack = Join-Path $work 'original-stack.c'
    Copy-Item -LiteralPath $stackSource -Destination $originalStack
    & python (Join-Path $scriptRoot 'stack-initialization.py') $stackSource
    if ($LASTEXITCODE -ne 0) { throw 'Could not apply the local stack candidate.' }
    git --no-pager diff --no-index -- $originalStack $stackSource |
        Set-Content -LiteralPath (Join-Path $out 'stack-reduction.diff')
    if ($LASTEXITCODE -ne 1) { throw 'Expected a single targeted stack diff.' }
}
$parserPath = Join-Path $grammar 'src/parser.c'
$parser = [IO.File]::ReadAllText($parserPath)
$pragma = '#pragma optimize("", off)'
if ([regex]::Matches($parser, [regex]::Escape($pragma)).Count -ne 1) { throw 'Unexpected C# parser pragma.' }
[IO.File]::WriteAllText($parserPath, $parser.Replace($pragma, '#pragma optimize("", on)'))
$lexerSha = (Get-FileHash -LiteralPath $parserPath).Hash.ToLowerInvariant()
if ($lexerSha -ne '11b4d230eaf771d3fba58f17998bda3a2ba339cf375bec82d93068696da649d4') {
    throw 'The measured lexer override differs.'
}
$allocSource = Join-Path $core 'src/alloc.c'
$originalAlloc = Get-Content -LiteralPath $allocSource -Raw
$alloc = $originalAlloc
$allocatorNewline = if ($originalAlloc.Contains([Environment]::NewLine)) { [Environment]::NewLine } else { [string][char]10 }
$changes = [ordered]@{
    '#include <stdlib.h>' = "#include <stdlib.h>$allocatorNewline#include <mimalloc.h>"
    'result = malloc(size);' = 'result = mi_malloc(size);'
    'result = calloc(count, size);' = 'result = mi_calloc(count, size);'
    'result = realloc(buffer, size);' = 'result = mi_realloc(buffer, size);'
    ')(void *) = free;' = ')(void *) = mi_free;'
    'new_free ? new_free : free;' = 'new_free ? new_free : mi_free;'
}
foreach ($change in $changes.GetEnumerator()) {
    if ([regex]::Matches($alloc, [regex]::Escape($change.Key)).Count -ne 1) {
        throw "Unexpected allocation source around '$($change.Key)'."
    }
    $alloc = $alloc.Replace($change.Key, $change.Value)
}
$originalCopy = Join-Path $work 'tree-sitter-allocator-original.c'
Set-Content -LiteralPath $originalCopy -Value $originalAlloc -NoNewline
Set-Content -LiteralPath $allocSource -Value $alloc -NoNewline
git --no-pager diff --no-index -- $originalCopy $allocSource |
    Set-Content -LiteralPath (Join-Path $out 'tree-sitter-native-allocator.diff')
if ($LASTEXITCODE -ne 1) { throw 'Expected a targeted allocator-only diff.' }

$miPackage = 'libmimalloc-sys-0.1.49'
$miSha = '6a45a52f43e1c16f667ccfe4dd8c85b7f7c204fd5e3bf46c5b0db9a5c3c0b8e9'
$miArchive = Join-Path $work "$miPackage.crate"
Invoke-WebRequest -Uri "https://static.crates.io/crates/libmimalloc-sys/$miPackage.crate" -OutFile $miArchive
if ((Get-FileHash -LiteralPath $miArchive).Hash -ine $miSha) { throw 'mimalloc does not match the previously verified experiment.' }
tar -xzf $miArchive -C $work
if ($LASTEXITCODE -ne 0) { throw 'Could not extract the locked allocator.' }
$mi = Join-Path $work "$miPackage/c_src/mimalloc/v3"
$miObj = Join-Path $work 'mimalloc.obj'
$allocatorDebug = @(if ($ExportSymbols) { '/Z7' })
& cl.exe @allocatorDebug /nologo /c /TP /std:c++17 /Zc:__cplusplus /utf-8 /MD /O2 /DNDEBUG /DMI_DEBUG=0 /DMI_BUILD_RELEASE "/I$mi/include" "/I$mi/src" (Join-Path $mi 'src/static.c') "/Fo:$miObj"
if ($LASTEXITCODE -ne 0) { throw 'Could not compile mimalloc.' }
$standaloneAllocator = Join-Path $work 'mimalloc-standalone.obj'
# The stand-alone Clang executables link the static CRT. Cargo links the other allocator build.
& cl.exe /nologo /c /TP /std:c++17 /Zc:__cplusplus /utf-8 /MT /O2 /DNDEBUG /DMI_DEBUG=0 /DMI_BUILD_RELEASE "/I$mi/include" "/I$mi/src" (Join-Path $mi 'src/static.c') "/Fo:$standaloneAllocator"
if ($LASTEXITCODE -ne 0) { throw 'Could not compile mimalloc for LLVM instrumentation.' }
[ordered]@{
    package = $miPackage
    archiveSha256 = $miSha
    objectSha256 = (Get-FileHash -LiteralPath $miObj).Hash.ToLowerInvariant()
    trainingObjectSha256 = (Get-FileHash -LiteralPath $standaloneAllocator).Hash.ToLowerInvariant()
    originalAllocatorSha256 = (Get-FileHash -LiteralPath $originalCopy).Hash.ToLowerInvariant()
    selectedAllocatorSha256 = (Get-FileHash -LiteralPath $allocSource).Hash.ToLowerInvariant()
} | ConvertTo-Json | Set-Content -LiteralPath (Join-Path $out 'native-allocator-pins.json')

$native = @(
    @{ name='tree-sitter'; path=(Join-Path $core 'src/lib.c') },
    @{ name='csharp-parser'; path=(Join-Path $grammar 'src/parser.c') },
    @{ name='csharp-scanner'; path=(Join-Path $grammar 'src/scanner.c') }
)
$cc = @('--target=x86_64-pc-windows-msvc', '-O2', '-DNDEBUG', '-D_POSIX_C_SOURCE=200112L',
    '-D_DEFAULT_SOURCE', '-D_DARWIN_C_SOURCE', "-I$core/include", "-I$core/src", "-I$core/wasm", "-I$grammar/src", "-I$mi/include")
if ($ExportSymbols) { $cc += @('-g','-gcodeview') }
$windowsLibraries = @('-ladvapi32','-lbcrypt','-lshell32','-lpsapi','-luser32')
$trainingTree = git -C $source rev-parse 'HEAD:tools/rove-indexer-cs'
if ($LASTEXITCODE -ne 0 -or $trainingTree -ne 'a7f6bec711636462475a7d54238b845844f55397') {
    throw 'The reference training source tree differs.'
}
$trainFiles = @(Get-ChildItem -LiteralPath (Join-Path $source 'tools/rove-indexer-cs') -File -Filter '*.cs' | Sort-Object Name)
if ($trainFiles.Count -lt 10) { throw 'Training source set is incomplete.' }
$environment = [ordered]@{
    source = $product
    measurementSource = $env:GITHUB_SHA
    syntaxTree = $syntaxTree
    lexerSourceSha256 = $lexerSha
    originalBenchmarkGitBlob = $blob
    fixtureSha256 = (Get-FileHash -LiteralPath $fixture).Hash.ToLowerInvariant()
    rangesSha256 = (Get-FileHash -LiteralPath (Join-Path $work 'ranges.txt')).Hash.ToLowerInvariant()
    compiler = @(& $clang --version)
    processors = [Environment]::ProcessorCount
    compilerArgs = $cc
    exportedSymbols = [bool]$ExportSymbols
    nativeArms = @{ base='-O2'; pgo='-O2 -fprofile-instr-use' }
    trainingTree = $trainingTree
    reductionProbe = $ReductionProbe
    originalStackSha256 = $originalStackHash
    compiledStackSha256 = (Get-FileHash -LiteralPath $stackSource).Hash.ToLowerInvariant()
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
if ($PinnedProfile) {
    $expectedProfile = 'b7281c493dc4ce6f3ac23eb409d391d26a63a991f42816083ea9f22d1e0da95b'
    if ((Get-FileHash -LiteralPath $PinnedProfile).Hash -ine $expectedProfile) {
        throw 'Archived Clang profile differs from the previously measured candidate.'
    }
    if ($environment.compiler[0] -notmatch '^clang version 20\.1\.8\b') {
        throw 'Clang compiler version differs from the prior PGO build.'
    }
    $mergedProfile = Join-Path $work 'training.profdata'
    Copy-Item -LiteralPath $PinnedProfile -Destination $mergedProfile
    $objects = @(Build-Native 'pgo' @("-fprofile-instr-use=$mergedProfile", '-Werror=profile-instr-out-of-date'))
    $environment['profileSha256'] = $expectedProfile
    $environment['profileOriginRun'] = 48066830138
    $environment['nativeArms'] = @{ pgo='-O2 -fprofile-instr-use' }
    $environment['nativeObjects'] = @(
        Get-FileHash -LiteralPath $objects |
            ForEach-Object { @{ name=(Split-Path -Leaf $_.Path); sha256=$_.Hash.ToLowerInvariant() } }
    )
    $environment['hostCpu'] = @(Get-CimInstance Win32_Processor |
        Select-Object Name, NumberOfCores, NumberOfLogicalProcessors)
    $environment['imageVersion'] = $env:ImageVersion
    $environment | ConvertTo-Json -Depth 6 | Set-Content -LiteralPath (Join-Path $out 'environment.json')
    return
}

if ($RegenerateOnly -and $environment.compiler[0] -notmatch '^clang version 20\.1\.8\b') {
    throw 'Clang compiler version differs from the prior PGO build.'
}
$instrumented = @(Build-Native 'instrumented' @('-fprofile-instr-generate'))
$trainer = Join-Path $work 'trainer.exe'
& $clang @cc (Join-Path $scriptRoot 'train.c') @instrumented $standaloneAllocator -fprofile-instr-generate @windowsLibraries -o $trainer
if ($LASTEXITCODE -ne 0) { throw 'Profile training binary failed to link.' }
$profileRaw = Join-Path $work 'training.profraw'
$mergedProfile = Join-Path $work 'training.profdata'
$env:LLVM_PROFILE_FILE = $profileRaw
$arguments = @($trainFiles.FullName)
& $trainer @arguments | Tee-Object -FilePath (Join-Path $out 'training.log')
if ($LASTEXITCODE -ne 0 -or -not (Test-Path -LiteralPath $profileRaw)) { throw 'Training profiles were not produced.' }
Remove-Item Env:LLVM_PROFILE_FILE
Push-Location -LiteralPath $work
try {
    & $profdata merge -o 'training.profdata' 'training.profraw'
    if ($LASTEXITCODE -ne 0 -or -not (Test-Path -LiteralPath $mergedProfile -PathType Leaf)) {
        throw 'LLVM could not write the merged training profile.'
    }
    & $profdata show 'training.profdata' | Set-Content -LiteralPath (Join-Path $out 'profile-summary.txt')
    if ($LASTEXITCODE -ne 0) { throw 'LLVM profile inspection failed.' }
} finally { Pop-Location }
if ($RegenerateOnly) {
    $objects = @(Build-Native 'pgo' @("-fprofile-instr-use=$mergedProfile", '-Werror=profile-instr-out-of-date'))
    $emitted = Join-Path $out 'training.profdata'
    Copy-Item -LiteralPath $mergedProfile -Destination $emitted
    $environment['profileSha256'] = (Get-FileHash -LiteralPath $emitted).Hash.ToLowerInvariant()
    $environment['rawProfileSha256'] = (Get-FileHash -LiteralPath $profileRaw).Hash.ToLowerInvariant()
    $environment['workName'] = $WorkName
    if ($ReductionProbe) {
        $probe = Join-Path $work 'reduction-bench.exe'
        $regression = Join-Path $work 'reduction-regression.exe'
        & $clang @cc (Join-Path $scriptRoot 'input-abba/input.c') @objects $standaloneAllocator @windowsLibraries -o $probe
        if ($LASTEXITCODE -ne 0) { throw 'Could not link the fixture benchmark.' }
        & $clang @cc (Join-Path $scriptRoot 'linear-reduction-regression.c') @objects $standaloneAllocator @windowsLibraries -o $regression
        if ($LASTEXITCODE -ne 0) { throw 'Could not link the stack regression probe.' }
        & $regression | Set-Content -LiteralPath (Join-Path $out 'reduction-regression.csv')
        if ($LASTEXITCODE -ne 0) { throw 'The stack regression probe failed.' }
        $environment['reductionBenchSha256'] = (Get-FileHash -LiteralPath $probe).Hash.ToLowerInvariant()
    }
    $environment['trainerSha256'] = (Get-FileHash -LiteralPath $trainer).Hash.ToLowerInvariant()
    $environment['nativeObjects'] = @(
        Get-FileHash -LiteralPath $objects |
            ForEach-Object { @{ name=(Split-Path -Leaf $_.Path); sha256=$_.Hash.ToLowerInvariant() } }
    )
    $environment['hostCpu'] = @(Get-CimInstance Win32_Processor |
        Select-Object Name, NumberOfCores, NumberOfLogicalProcessors)
    $environment['imageVersion'] = $env:ImageVersion
    $environment | ConvertTo-Json -Depth 8 | Set-Content -LiteralPath (Join-Path $out 'environment.json')
    return
}
$builds = @{}
foreach ($arm in @('base','pgo')) {
    $flags = @()
    if ($arm -eq 'pgo') {
        $flags = @("-fprofile-instr-use=$mergedProfile", '-Werror=profile-instr-out-of-date')
    }
    $objects = @(Build-Native $arm $flags)
    $exe = Join-Path (Join-Path $work $arm) 'parse.exe'
    & $clang @cc (Join-Path $scriptRoot 'input-abba/input.c') @objects $standaloneAllocator @windowsLibraries -o $exe
    if ($LASTEXITCODE -ne 0) { throw "Comparison binary link failed for $arm." }
    $builds[$arm] = $exe
}
Copy-Item -LiteralPath $mergedProfile -Destination (Join-Path $out 'training.profdata')
$environment['profileSha256'] = (Get-FileHash -LiteralPath $mergedProfile).Hash.ToLowerInvariant()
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
