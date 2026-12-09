param([switch] $ExportSymbols)

$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
$product = '9a4922d9f4e21bd303301dc0b500a24a64a4282c'
$scriptRoot = $PSScriptRoot
$work = Join-Path $env:RUNNER_TEMP 'rove-native-profile'
$out = Join-Path $env:GITHUB_WORKSPACE 'profile-results'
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
    trainingSet = @($trainFiles | ForEach-Object {
        [pscustomobject]@{ file=$_.Name; bytes=$_.Length; sha256=(Get-FileHash -LiteralPath $_.FullName).Hash.ToLowerInvariant() }
    })
}
$environment | ConvertTo-Json -Depth 6 | Set-Content -LiteralPath (Join-Path $out 'environment.json')
function Build-Native([string] $Arm, [string[]] $Flags, [object[]] $Units = $native) {
    $dir = Join-Path $work $Arm
    $null = New-Item -ItemType Directory -Path $dir
    foreach ($unit in $Units) {
        $obj = Join-Path $dir ($unit.name + '.obj')
        & $clang @cc @Flags -c $unit.path -o $obj
        if ($LASTEXITCODE -ne 0) { throw "C compilation failed for $Arm/$($unit.name)." }
        $obj
    }
}
if ($environment.compiler[0] -notmatch '^clang version 20\.1\.8\b') {
    throw 'Clang compiler version differs from the prior PGO build.'
}

function New-TrainingProfile([string] $Arm, [string] $Instrumentation = '-fprofile-instr-generate') {
    $instrumented = @(Build-Native "$Arm-instrumented" @($Instrumentation))
    $trainer = Join-Path $work "$Arm-trainer.exe"
    & $clang @cc (Join-Path $scriptRoot 'train.c') @instrumented $standaloneAllocator $Instrumentation @windowsLibraries -o $trainer | Out-Host
    if ($LASTEXITCODE -ne 0) { throw "Could not link the $Arm trainer." }
    $raw = Join-Path $work "$Arm.profraw"
    $profile = Join-Path $out "$Arm.profdata"
    $env:LLVM_PROFILE_FILE = $raw
    try {
        $trainingFiles = @($trainFiles.FullName)
        & $trainer @trainingFiles |
            Tee-Object -FilePath (Join-Path $out "$Arm-training.log") | Out-Host
        if ($LASTEXITCODE -ne 0 -or -not (Test-Path -LiteralPath $raw)) {
            throw "Could not collect the $Arm training profile."
        }
    } finally { Remove-Item Env:LLVM_PROFILE_FILE }
    & $profdata merge "-o=$profile" $raw | Out-Host
    if ($LASTEXITCODE -ne 0) { throw "Could not build the $Arm merged profile." }
    return $profile
}

$reference = New-TrainingProfile 'base'
$expectedProfile = 'b7281c493dc4ce6f3ac23eb409d391d26a63a991f42816083ea9f22d1e0da95b'
if ((Get-FileHash -LiteralPath $reference).Hash -ine $expectedProfile) {
    throw 'The freshly regenerated baseline profile differs from the last measured candidate.'
}
$baseObjects = @(Build-Native 'base' @("-fprofile-instr-use=$reference", '-Werror=profile-instr-out-of-date'))
$stack = Join-Path $core 'src/stack.c'
$before = Join-Path $work 'stack-original.c'
Copy-Item -LiteralPath $stack -Destination $before
foreach ($transform in @('stack-initialization.py','linear-reduction.py')) {
    & python (Join-Path $scriptRoot $transform) $stack
    if ($LASTEXITCODE -ne 0) { throw "Could not apply $transform." }
}
git --no-pager diff --no-index -- $before $stack |
    Set-Content -LiteralPath (Join-Path $out 'stack-combination.diff')
if ($LASTEXITCODE -ne 1) { throw 'Expected a single changed native source file.' }

$variantProfile = New-TrainingProfile 'candidate'
if ((Get-FileHash -LiteralPath $variantProfile).Hash -ine '844368c1af773cbcbe828b0e78bcfb0dafaa9dcdde912b6bcead73feee2c7e50') {
    throw 'Unexpected canonical profile for the tuned comparison.'
}
$profileFlags = @("-fprofile-instr-use=$variantProfile", '-Werror=profile-instr-out-of-date')
$objectsByArm = @{ base=$baseObjects }
$generic = @(Build-Native 'pgo' $profileFlags @($native[0]))
$shared = @($baseObjects[1], $baseObjects[2])
foreach ($object in $shared) {
    $destination = Join-Path (Join-Path $work 'pgo') (Split-Path -Leaf $object)
    Copy-Item -LiteralPath $object -Destination $destination
    $generic += $destination
}
$objectsByArm['pgo'] = $generic

$languageHeader = Join-Path $core 'src/language.h'
$originalLanguage = Join-Path $work 'language-original.h'
Copy-Item -LiteralPath $languageHeader -Destination $originalLanguage
$grammarBefore = (Get-FileHash -LiteralPath $parserPath).Hash.ToLowerInvariant()
$packingReport = Join-Path $out 'packed-actions.json'
& python (Join-Path $scriptRoot 'pack-csharp-actions.py') $parserPath $languageHeader $packingReport
if ($LASTEXITCODE -ne 0) { throw 'Could not pack the locked C# parse actions.' }
git --no-pager diff --no-index -- $originalLanguage $languageHeader |
    Set-Content -LiteralPath (Join-Path $out 'packed-language.diff')
if ($LASTEXITCODE -ne 1) { throw 'Expected the native table lookup change.' }
$packing = Get-Content -LiteralPath $packingReport -Raw | ConvertFrom-Json
if ($packing.checkedLookups -ne 2097210 -or $packing.packedDataSha256 -ne '3e970655888ee4af2ce204e6aa2ad327b66bab1648567e13fa4bc6eada77d1cf') {
    throw 'The regenerated lookup differs from the independently verified table.'
}

$packedTraining = New-TrainingProfile 'packed'
$packed = @(Build-Native 'pgo-packed' @("-fprofile-instr-use=$packedTraining", '-Werror=profile-instr-out-of-date'))
$objectsByArm['pgo-packed'] = $packed
$expectedPackedProfile = '6ad7c9f60ca50f93b14613263a9dfb20816b85e46ad5b4d9cf2e1cf23ce7ced7'
if ((Get-FileHash -LiteralPath $packedTraining).Hash -ine $expectedPackedProfile) {
    throw 'The front-end-instrumented packed profile differs from the prior baseline.'
}
$verifiedFolder = Join-Path $env:GITHUB_WORKSPACE 'verified-profile'
$profileEvidence = Get-Content -LiteralPath (Join-Path $verifiedFolder 'environment.json') -Raw | ConvertFrom-Json
$irTraining = Join-Path $out 'ir.profdata'
Copy-Item -LiteralPath (Join-Path $verifiedFolder 'ir.profdata') -Destination $irTraining
Copy-Item -LiteralPath (Join-Path $verifiedFolder 'ir-training.log') -Destination (Join-Path $out 'ir-training.log')
if ($profileEvidence.measurementSource -ne '160cd5344f2daad18bbb03e229ec4a82025685a1' -or
    (Get-FileHash -LiteralPath $irTraining).Hash -ine '5b53e1d740dcb263044373f18b4cfe3feb8f657095f4e0eb99332d4b2b90440a') {
    throw 'The unpacked IR PGO input differs from the verified benchmark.'
}
$environment['reusedIrProfileSource'] = $profileEvidence.measurementSource
$irLevel = @(& $profdata show $irTraining)
if ($LASTEXITCODE -ne 0 -or -not ($irLevel -match '^Instrumentation level:\s+IR\b')) {
    throw 'The compiler did not produce an IR instrumentation profile.'
}
$irLevel | Set-Content -LiteralPath (Join-Path $out 'ir-profile-level.txt')
$ir = @(Build-Native 'pgo-ir' @("-fprofile-use=$irTraining", '-Werror=profile-instr-out-of-date'))
$objectsByArm['pgo-ir'] = $ir
$environment['defaultNativeObjects'] = @(
    foreach ($object in $ir) {
        $hash = (Get-FileHash -LiteralPath $object).Hash.ToLowerInvariant()
        $name = Split-Path -Leaf $object
        $proof = @($profileEvidence.irNativeObjects | Where-Object Name -eq $name)
        if ($proof.Count -ne 1) { throw "Missing the measured native object record for $name." }
        $coff = [IO.File]::ReadAllBytes($object)
        if ($coff.Length -lt 20) { throw "Truncated COFF object $name." }
        $first = [BitConverter]::ToUInt16($coff, 0)
        if ($first -eq 0x8664) {
            $clockOffset = 4
        } elseif ($first -eq 0 -and [BitConverter]::ToUInt16($coff, 2) -eq 0xffff -and
                  [BitConverter]::ToUInt16($coff, 6) -eq 0x8664) {
            $clockOffset = 8
        } else {
            throw "Unexpected COFF header in $name."
        }
        $stamp = [BitConverter]::ToUInt32($coff, $clockOffset)
        [Array]::Clear($coff, $clockOffset, 4)
        [ordered]@{
            name=$name; sha256=$hash; measuredSha256=$proof[0].sha256
            coffTimestamp=$stamp
            sha256WithoutCoffTimestamp=([Convert]::ToHexString([Security.Cryptography.SHA256]::HashData($coff))).ToLowerInvariant()
        }
    }
)
$environment | ConvertTo-Json -Depth 8 | Set-Content -LiteralPath (Join-Path $out 'environment.json')
$check = Join-Path $work 'check-packed-lookups.exe'
& $clang @cc (Join-Path $scriptRoot 'check-packed-lookups.c') @packed $standaloneAllocator @windowsLibraries -o $check
if ($LASTEXITCODE -ne 0) { throw 'Could not link the independent lookup comparison.' }
& $check | Tee-Object -FilePath (Join-Path $out 'packed-lookup-comparison.log') | Out-Host
if ($LASTEXITCODE -ne 0) { throw 'The compiled C# lookup differs from the original.' }

$fingerprints = [ordered]@{}
$editProofs = [ordered]@{}
Push-Location -LiteralPath $work
try {
    foreach ($arm in @('base','pgo-packed','pgo-ir')) {
        $parse = Join-Path $work "$arm/fingerprint.exe"
        $regression = Join-Path $work "$arm/edit-fingerprint.exe"
        $armObjects = $objectsByArm[$arm]
        & $clang @cc (Join-Path $scriptRoot 'parse.c') @armObjects $standaloneAllocator @windowsLibraries -o $parse
        if ($LASTEXITCODE -ne 0) { throw "Could not link the $arm parser." }
        & $clang @cc (Join-Path $scriptRoot 'linear-reduction-regression.c') @armObjects $standaloneAllocator @windowsLibraries -o $regression
        if ($LASTEXITCODE -ne 0) { throw "Could not link the $arm edit verifier." }
        $measurements = @(& $parse)
        if ($LASTEXITCODE -ne 0 -or $measurements.Count -ne 12) { throw "Could not fingerprint the $arm trees." }
        $measurements | Set-Content -LiteralPath (Join-Path $out "fingerprint-$arm.csv")
        $fingerprint = @($measurements | ForEach-Object { ($_ -split ',')[3..4] -join ',' } | Sort-Object -Unique)
        if ($fingerprint.Count -ne 1 -or $fingerprint[0] -ne '253017,2cc4a8fe7f30415b') {
            throw "The $arm fixture trees differ from the original."
        }
        $fingerprints[$arm] = $fingerprint[0]
        $edits = Join-Path $out "edits-$arm.csv"
        & $regression | Set-Content -LiteralPath $edits
        if ($LASTEXITCODE -ne 0) { throw "Could not fingerprint the $arm edited trees." }
        $editProofs[$arm] = (Get-FileHash -LiteralPath $edits).Hash.ToLowerInvariant()
    }
} finally { Pop-Location }
if ($editProofs.base -ne $editProofs['pgo-packed'] -or $editProofs.base -ne $editProofs['pgo-ir']) {
    throw 'The parse or edit fingerprints differ.'
}

$environment['profileSha256'] = $expectedProfile
$environment['candidateProfileSha256'] = (Get-FileHash -LiteralPath $variantProfile).Hash.ToLowerInvariant()
$environment['packedProfileSha256'] = (Get-FileHash -LiteralPath $packedTraining).Hash.ToLowerInvariant()
$environment['irProfileSha256'] = (Get-FileHash -LiteralPath $irTraining).Hash.ToLowerInvariant()
$environment['pgoComparison'] = [ordered]@{
    packed=@{ generate='-fprofile-instr-generate'; use='-fprofile-instr-use' }
    ir=@{ generate='-fprofile-generate'; use='-fprofile-use' }
}
$environment['nativeArms'] = @{ base='original stack'; 'pgo-packed'='front-end PGO'; 'pgo-ir'='IR PGO' }
$environment['irNativeObjects'] = @(
    Get-FileHash -LiteralPath $ir |
        ForEach-Object { @{name=(Split-Path -Leaf $_.Path); sha256=$_.Hash.ToLowerInvariant()} }
)
if ((Get-FileHash -LiteralPath (Join-Path $out 'packed-training.log')).Hash -ne
    (Get-FileHash -LiteralPath (Join-Path $out 'ir-training.log')).Hash) {
    throw 'Native trainers did not complete the same input count.'
}
$environment['packedActions'] = $packing
$environment['grammarSources'] = @{ grouped=$grammarBefore; packed=(Get-FileHash -LiteralPath $parserPath).Hash.ToLowerInvariant() }
$environment['packedNativeObjects'] = @(
    Get-FileHash -LiteralPath $packed |
        ForEach-Object { @{name=(Split-Path -Leaf $_.Path); sha256=$_.Hash.ToLowerInvariant()} }
)
$environment['nativeChange'] = @{
    baseline=(Get-FileHash -LiteralPath $before).Hash.ToLowerInvariant()
    candidate=(Get-FileHash -LiteralPath $stack).Hash.ToLowerInvariant()
    translationUnit='stack.c'
}
$environment['fixtureTreeFingerprint'] = $fingerprints
$environment['editFingerprint'] = $editProofs
$environment['nativeObjects'] = @(
    Get-FileHash -LiteralPath $objectsByArm.pgo |
        ForEach-Object { @{name=(Split-Path -Leaf $_.Path); sha256=$_.Hash.ToLowerInvariant()} }
)
$environment['sharedGrammarObjects'] = @(
    Get-FileHash -LiteralPath $shared |
        ForEach-Object { @{name=(Split-Path -Leaf $_.Path); sha256=$_.Hash.ToLowerInvariant()} }
)
$environment['hostCpu'] = @(Get-CimInstance Win32_Processor |
    Select-Object Name, NumberOfCores, NumberOfLogicalProcessors)
$environment['imageVersion'] = $env:ImageVersion
$environment | ConvertTo-Json -Depth 8 | Set-Content -LiteralPath (Join-Path $out 'environment.json')
