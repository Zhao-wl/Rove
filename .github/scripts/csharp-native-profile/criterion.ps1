param([switch] $OfficialBudget, [switch] $ExportBenchmark, [switch] $ExportSymbols, [switch] $ExportPair, [switch] $TestPair)

$ErrorActionPreference = 'Stop'
$work = Join-Path $env:RUNNER_TEMP 'rove-native-profile'
$source = Join-Path $work 'reference'
$out = Join-Path $env:GITHUB_WORKSPACE 'profile-results'
$cm = Join-Path $work 'native-profile.toml'
$core = Join-Path $work 'tree-sitter-0.25.10'
$grammar = Join-Path $work 'tree-sitter-c-sharp-0.23.5'
$liveCriterion = Join-Path $source 'target/criterion/syntax/csharp_visible_1mb_unity/new'

$vswhere = Join-Path ([Environment]::GetEnvironmentVariable('ProgramFiles(x86)')) 'Microsoft Visual Studio/Installer/vswhere.exe'
$installation = & $vswhere -latest -products '*' -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath
if ($LASTEXITCODE -ne 0 -or -not $installation) { throw 'Visual Studio was not found.' }
Import-Module (Join-Path $installation 'Common7/Tools/Microsoft.VisualStudio.DevShell.dll')
Enter-VsDevShell -VsInstallPath $installation -SkipAutomaticLocation -DevCmdArguments '-arch=x64 -host_arch=x64'
$sdkBins = Join-Path ([Environment]::GetEnvironmentVariable('ProgramFiles(x86)')) 'Windows Kits/10/bin'
$fxc = Get-ChildItem -LiteralPath $sdkBins -Directory |
    Sort-Object Name -Descending |
    ForEach-Object { Join-Path $_.FullName 'x64/fxc.exe' } |
    Where-Object { Test-Path -LiteralPath $_ -PathType Leaf } |
    Select-Object -First 1
if (-not $fxc) { throw 'Windows SDK fxc.exe was not found.' }
$env:PATH = "$(Split-Path -Parent $fxc);$env:PATH"

if ($TestPair) {
    $env:ROVE_PARTS_PER_WORKER_BENCH = '8'
    $env:ROVE_CSHARP_FOLD_WALK = 'native'
    $env:ROVE_NATIVE_PROFILE_LIBS = Join-Path $work 'pgo'
    Push-Location -LiteralPath $source
    try {
        foreach ($variant in @('standard','fused')) {
            $env:ROVE_CSHARP_ROW_PLAN = $variant
            & cargo --config $cm test --locked --no-fail-fast -p rove-syntax -p rove-lang-cs 2>&1 |
                Tee-Object -FilePath (Join-Path $out "syntax-tests-$variant.log") |
                Out-Host
            if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
        }
        Remove-Item Env:ROVE_PARTS_PER_WORKER_BENCH, Env:ROVE_CSHARP_FOLD_WALK, Env:ROVE_CSHARP_ROW_PLAN
        exit 0
    } finally { Pop-Location }
}

$foldObject = Join-Path $work 'fold-walk.obj'
$clang = Join-Path $env:ProgramFiles 'LLVM/bin/clang.exe'
& $clang --target=x86_64-pc-windows-msvc -O2 -DNDEBUG "-I$core/include" "-I$core/src" -c (Join-Path $PSScriptRoot 'fold-walk.c') -o $foldObject
if ($LASTEXITCODE -ne 0) { throw 'Could not compile the native fold traversal.' }
(Get-FileHash -LiteralPath $foldObject).Hash.ToLowerInvariant() |
    Set-Content -LiteralPath (Join-Path $out 'native-fold-object.sha256')

$archiveHashes = [ordered]@{}
$archiveArms = if ($OfficialBudget -or $ExportBenchmark) { @('pgo') } else { @('base','pgo') }
foreach ($arm in $archiveArms) {
    $dir = Join-Path $work $arm
    Push-Location -LiteralPath $dir
    try {
        & lib.exe /nologo /out:tree-sitter.lib tree-sitter.obj $foldObject (Join-Path $work 'mimalloc.obj')
        if ($LASTEXITCODE -ne 0) { throw "tree-sitter archive failed for $arm." }
        & lib.exe /nologo /out:tree-sitter-c-sharp.lib csharp-parser.obj csharp-scanner.obj
        if ($LASTEXITCODE -ne 0) { throw "C# grammar archive failed for $arm." }
        $archiveHashes[$arm] = @(
            Get-FileHash -LiteralPath 'tree-sitter.lib','tree-sitter-c-sharp.lib' |
                ForEach-Object { [ordered]@{ name=(Split-Path -Leaf $_.Path); sha256=$_.Hash.ToLowerInvariant() } }
        )
    } finally { Pop-Location }
}

function Set-NativeLibrary(
    [string] $BuildFile, [string] $Start, [string] $End, [string] $Library
) {
    $original = Get-Content -LiteralPath $BuildFile -Raw
    $left = $original.IndexOf($Start, [StringComparison]::Ordinal)
    $right = $original.IndexOf($End, [StringComparison]::Ordinal)
    if ($left -lt 0 -or $right -le $left) { throw "Unexpected pinned build script layout at $BuildFile." }
    $link = @"
    assert_eq!(std::env::var("TARGET").unwrap(), "x86_64-pc-windows-msvc");
    assert!(std::env::var_os("CARGO_FEATURE_WASM").is_none());
    println!("cargo:rerun-if-env-changed=ROVE_NATIVE_PROFILE_LIBS");
    let libraries = std::env::var("ROVE_NATIVE_PROFILE_LIBS").unwrap();
    println!("cargo:rustc-link-search=native={libraries}");
    println!("cargo:rustc-link-lib=static=$Library");
    if "$Library" == "tree-sitter" {
        for system in ["advapi32", "bcrypt", "psapi", "shell32", "user32"] {
            println!("cargo:rustc-link-lib={system}");
        }
    }

"@
    Set-Content -LiteralPath $BuildFile -Value ($original.Substring(0,$left) + $link + [Environment]::NewLine + $original.Substring($right))
}
# Tree-sitter owns the FFI strings and ranges returned by its C API. Match the
# Rust binding's default and reset free handler to the selected native default.
$binding = Join-Path $core 'binding_rust/lib.rs'
$rustSource = Get-Content -LiteralPath $binding -Raw
$rustPatched = $rustSource
$freeSites = [ordered]@{
    'fn free(ptr: *mut c_void);' = 'fn mi_free(ptr: *mut c_void);'
    'fn(ptr: *mut c_void) = free;' = 'fn(ptr: *mut c_void) = mi_free;'
    'new_free.unwrap_or(free);' = 'new_free.unwrap_or(mi_free);'
}
foreach ($site in $freeSites.GetEnumerator()) {
    if ([regex]::Matches($rustPatched, [regex]::Escape($site.Key)).Count -ne 1) {
        throw "Unexpected release site near '$($site.Key)'."
    }
    $rustPatched = $rustPatched.Replace($site.Key, $site.Value)
}
$originalBinding = Join-Path $work 'tree-sitter-binding-original.rs'
Set-Content -LiteralPath $originalBinding -Value $rustSource -NoNewline
Set-Content -LiteralPath $binding -Value $rustPatched -NoNewline
git --no-pager diff --no-index -- $originalBinding $binding |
    Set-Content -LiteralPath (Join-Path $out 'rust-binding-native-allocator.diff')
if ($LASTEXITCODE -ne 1) { throw 'Expected an allocator-only Rust binding diff.' }

$coreBuildFile = Join-Path $core 'binding_rust/build.rs'
Set-NativeLibrary $coreBuildFile '    let mut config = cc::Build::new();' '    println!("cargo:include=' 'tree-sitter'
$coreBuild = Get-Content -LiteralPath $coreBuildFile -Raw
$includeDeclaration = '    let include_path = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap()).join("include");'
$coreBuild = $coreBuild.Replace('    println!("cargo:include=', $includeDeclaration + [Environment]::NewLine + '    println!("cargo:include=')
Set-Content -LiteralPath $coreBuildFile -Value $coreBuild
Set-NativeLibrary (Join-Path $grammar 'bindings/rust/build.rs') '    let src_dir' '    println!("cargo:rustc-check-cfg=' 'tree-sitter-c-sharp'
@"
[patch.crates-io]
tree-sitter = { path = "$($core.Replace('\','/'))" }
tree-sitter-c-sharp = { path = "$($grammar.Replace('\','/'))" }
"@ | Set-Content -LiteralPath $cm

Push-Location -LiteralPath $source
try {
    if (git rev-parse 'HEAD:xtask/benches/syntax.rs' | Where-Object { $_ -ne 'b5124d33717eef9c5326207463299ee4e4a6494f' }) {
        throw 'Unexpected benchmark source.'
    }
    $lock = Get-Content -LiteralPath Cargo.lock -Raw
    $regex = '(?m)(^name = "tree-sitter(?:-c-sharp)?"\r?\nversion = "(?:0\.25\.10|0\.23\.5)"\r?\n)source = "registry\+https://github\.com/rust-lang/crates\.io-index"\r?\nchecksum = "[a-f0-9]{64}"\r?\n'
    if ([regex]::Matches($lock, $regex).Count -ne 2) { throw 'Expected exactly two pinned registry lock entries.' }
    Set-Content -LiteralPath Cargo.lock -NoNewline -Value ([regex]::Replace($lock, $regex, '$1'))
    git --no-pager diff -- Cargo.lock | Set-Content -LiteralPath (Join-Path $out 'lock-native-libraries.diff')

    if ($OfficialBudget) {
        & (Join-Path $PSScriptRoot 'official-budget.ps1') -Config $cm -ArtifactDirectory $out `
            -LibraryDirectory (Join-Path $work 'pgo') -CriterionDirectory $liveCriterion -ArchiveHashes $archiveHashes
        exit $LASTEXITCODE
    }

    if ($ExportBenchmark) {
        $syntaxSource = Join-Path $source 'crates/rove-syntax/src/highlight/csharp_parts.rs'
        & python (Join-Path $PSScriptRoot 'configure-partitions.py') $syntaxSource
        if ($LASTEXITCODE -ne 0) { throw 'Could not configure the diagnostic partition count.' }
        git --no-pager diff -- crates/rove-syntax/src/highlight/csharp_parts.rs |
            Set-Content -LiteralPath (Join-Path $out 'partition-planner.diff')
        $foldSource = Join-Path $source 'crates/rove-syntax/src/highlight/folds.rs'
        & python (Join-Path $PSScriptRoot 'configure-fold-walk.py') $foldSource
        if ($LASTEXITCODE -ne 0) { throw 'Could not enable the native fold experiment.' }
        git --no-pager diff -- crates/rove-syntax/src/highlight/folds.rs |
            Set-Content -LiteralPath (Join-Path $out 'fold-walk.diff')
        Copy-Item -LiteralPath (Join-Path $PSScriptRoot 'fold-walk.c') -Destination (Join-Path $out 'fold-walk.c')
        Copy-Item -LiteralPath (Join-Path $PSScriptRoot 'fold-walk.rs') -Destination (Join-Path $out 'fold-walk.rs')
        $highlightDir = Split-Path -Parent $foldSource
        & python (Join-Path $PSScriptRoot 'configure-fold-rows.py') $highlightDir
        if ($LASTEXITCODE -ne 0) { throw 'Could not enable the fused row table experiment.' }
        git --no-pager diff -- crates/rove-syntax/src/highlight |
            Set-Content -LiteralPath (Join-Path $out 'fused-row-plan.diff')
        $example = Join-Path $source 'xtask/examples/partition_fingerprint.rs'
        $null = New-Item -ItemType Directory -Force -Path (Split-Path -Parent $example)
        Copy-Item -LiteralPath (Join-Path $PSScriptRoot 'partition-fingerprint.rs') -Destination $example
        if ($ExportSymbols) {
            @"
[profile.bench.package.xtask]
debug = 2
[profile.bench.package.rove-syntax]
debug = 2
[profile.bench.package.tree-sitter]
debug = 2
[profile.bench.package.tree-sitter-c-sharp]
debug = 2
"@ | Add-Content -LiteralPath $cm
        }
        $env:ROVE_NATIVE_PROFILE_LIBS = Join-Path $work 'pgo'
        $compiled = @(
            & cargo --config $cm bench --locked -p xtask --bench syntax --no-run --message-format=json |
                Tee-Object -FilePath (Join-Path $out 'build-pgo.jsonl') |
                Where-Object { $_ -like '*"executable":"*' -and $_ -like '*"name":"syntax"*' } |
                ForEach-Object { ($_ | ConvertFrom-Json).executable }
        )
        if ($LASTEXITCODE -ne 0 -or $compiled.Count -ne 1 -or -not (Test-Path -LiteralPath $compiled[0] -PathType Leaf)) {
            throw 'The exact syntax benchmark failed to compile.'
        }
        $exportDir = Join-Path $env:GITHUB_WORKSPACE 'portable-benchmark'
        $null = New-Item -ItemType Directory -Path $exportDir
        $exe = Join-Path $exportDir 'syntax.exe'
        Copy-Item -LiteralPath $compiled[0] -Destination $exe
        $digest = (Get-FileHash -LiteralPath $exe).Hash.ToLowerInvariant()
        $env:ROVE_TRACE_CSHARP_PLAN = '1'
        $env:ROVE_SYNTAX_TRACE = '1'
        $env:ROVE_PARTS_PER_WORKER_BENCH = '8'
        $env:ROVE_CSHARP_FOLD_WALK = 'native'
        try {
            foreach ($variant in @('standard','fused')) {
                $env:ROVE_CSHARP_ROW_PLAN = $variant
                & cargo --config $cm run --locked -p xtask --example partition_fingerprint --profile bench -- (Join-Path $work 'sample.cs') 2> (Join-Path $out "partition-plan-$variant.log") |
                    Tee-Object -FilePath (Join-Path $out "partition-fingerprint-$variant.txt") | Out-Host
                if ($LASTEXITCODE -ne 0) { throw "Fold correctness probe failed for $variant." }
                $nativeUsed = Select-String -LiteralPath (Join-Path $out "partition-plan-$variant.log") -Quiet -SimpleMatch 'ROVE_NATIVE_FOLD executed'
                $rowsWereFused = Select-String -LiteralPath (Join-Path $out "partition-plan-$variant.log") -Quiet -SimpleMatch 'ROVE_FUSED_ROWS reused'
                if (-not $nativeUsed -or $rowsWereFused -ne ($variant -eq 'fused')) { throw "Unexpected row plan for $variant." }
            }
        } finally { Remove-Item Env:ROVE_TRACE_CSHARP_PLAN, Env:ROVE_SYNTAX_TRACE, Env:ROVE_PARTS_PER_WORKER_BENCH, Env:ROVE_CSHARP_FOLD_WALK, Env:ROVE_CSHARP_ROW_PLAN }
        $fingerprint = (Get-FileHash -LiteralPath (Join-Path $out 'partition-fingerprint-standard.txt')).Hash
        if ((Get-FileHash -LiteralPath (Join-Path $out 'partition-fingerprint-fused.txt')).Hash -ne $fingerprint) {
            throw 'The fused row table changed whole-document folds or tokens.'
        }
        $buildEnvironment = Get-Content -LiteralPath (Join-Path $out 'environment.json') -Raw | ConvertFrom-Json
        if ($buildEnvironment.measurementSource -ne $env:GITHUB_SHA) { throw 'Unexpected build commit.' }
        $manifest = [ordered]@{
            source=$buildEnvironment.source; diagnosticSource=$env:GITHUB_SHA
            benchmarkBlob=$buildEnvironment.originalBenchmarkGitBlob
            fixtureSha256=$buildEnvironment.fixtureSha256
            profileSha256=$buildEnvironment.candidateProfileSha256
            semanticOutputSha256=$fingerprint.ToLowerInvariant()
            executableSha256=$digest
            libraries=$archiveHashes.pgo
            rustc=@(rustc -vV); cargo=@(cargo -vV)
        }
        if ($ExportSymbols) {
            $debugSymbols = [IO.Path]::ChangeExtension($compiled[0], '.pdb')
            if (-not (Test-Path -LiteralPath $debugSymbols -PathType Leaf) -or -not $buildEnvironment.exportedSymbols) {
                throw 'Native and Rust benchmark symbols are required for the transferred profile.'
            }
            $manifest['debugFile'] = Split-Path -Leaf $debugSymbols
            $manifest['debugSha256'] = (Get-FileHash -LiteralPath $debugSymbols).Hash.ToLowerInvariant()
            Copy-Item -LiteralPath $debugSymbols -Destination $exportDir
        }
        $manifest | ConvertTo-Json -Depth 5 |
            Set-Content -LiteralPath (Join-Path $exportDir 'benchmark-manifest.json')
        "sha256=$digest" | Out-File -FilePath $env:GITHUB_OUTPUT -Append -Encoding utf8
        exit 0
    }

    $armExecutables = @{}
    foreach ($arm in @('base','pgo')) {
        $env:ROVE_NATIVE_PROFILE_LIBS = Join-Path $work $arm
        $rawLog = Join-Path $out "build-$arm.jsonl"
        $compiled = @(
            & cargo --config $cm bench --locked -p xtask --bench syntax --no-run --message-format=json |
                Tee-Object -FilePath $rawLog |
                Where-Object { $_ -like '*"executable":"*' -and $_ -like '*"name":"syntax"*' } |
                ForEach-Object { ($_ | ConvertFrom-Json).executable }
        )
        if ($LASTEXITCODE -ne 0 -or $compiled.Count -ne 1 -or -not (Test-Path -LiteralPath $compiled[0] -PathType Leaf)) {
            throw "Exact xtask benchmark compilation failed for $arm."
        }
        $armExecutables[$arm] = Join-Path $env:ROVE_NATIVE_PROFILE_LIBS 'rove-syntax-benchmark.exe'
        Copy-Item -LiteralPath $compiled[0] -Destination $armExecutables[$arm]
    }
    Remove-Item Env:ROVE_NATIVE_PROFILE_LIBS
    $hashes = foreach ($arm in @('base','pgo')) {
        [ordered]@{
            arm=$arm; libraries=$archiveHashes[$arm]
            exeSha256=(Get-FileHash -LiteralPath $armExecutables[$arm]).Hash.ToLowerInvariant()
        }
    }
    if ($hashes[0].exeSha256 -eq $hashes[1].exeSha256) { throw 'Both built benchmark binaries have the same digest.' }
    $hashes | ConvertTo-Json -Depth 6 | Set-Content -LiteralPath (Join-Path $out 'criterion-binaries.json')
    if ($ExportPair) {
        $pair = Join-Path $env:GITHUB_WORKSPACE 'portable-benchmark'
        $null = New-Item -ItemType Directory -Path $pair
        foreach ($arm in @('base', 'pgo')) {
            Copy-Item -LiteralPath $armExecutables[$arm] -Destination (Join-Path $pair "$arm.exe")
        }
        $manifest = Get-Content -LiteralPath (Join-Path $out 'environment.json') -Raw | ConvertFrom-Json
        if ($manifest.measurementSource -ne $env:GITHUB_SHA) { throw 'Unexpected pair source.' }
        $manifest | Add-Member -NotePropertyName 'builds' -NotePropertyValue @($hashes)
        $manifest | ConvertTo-Json -Depth 9 | Set-Content -LiteralPath (Join-Path $pair 'benchmark-manifest.json')
        exit 0
    }
    $round = 0
    $summary = foreach ($arm in @('base','pgo','pgo','base','pgo','base','base','pgo')) {
        $round++
        $cpu = @((Get-CimInstance Win32_Processor).LoadPercentage)
        $roundDir = Join-Path $out "criterion-$round-$arm"
        $null = New-Item -ItemType Directory -Path $roundDir
        $argsForBench = @('--bench', '--noplot', '--sample-size', '20', '--measurement-time', '1', '--warm-up-time', '0.3',
            'syntax/csharp_visible_1mb_unity')
        & $armExecutables[$arm] @argsForBench 2>&1 |
            Tee-Object -FilePath (Join-Path $roundDir 'benchmark.log') |
            Out-Host
        if ($LASTEXITCODE -ne 0) { throw "Exact benchmark failed for round $round." }
        foreach ($name in @('benchmark.json','estimates.json','sample.json','tukey.json')) {
            Copy-Item -LiteralPath (Join-Path $liveCriterion $name) -Destination $roundDir
        }
        $estimate = Get-Content -LiteralPath (Join-Path $roundDir 'estimates.json') -Raw | ConvertFrom-Json
        $data = Get-Content -LiteralPath (Join-Path $roundDir 'sample.json') -Raw | ConvertFrom-Json
        if ($data.iters.Count -ne 20 -or $data.times.Count -ne 20) { throw "Invalid Criterion sample count for $round." }
        [ordered]@{ round=$round; arm=$arm; meanMs=$estimate.mean.point_estimate / 1000000.0; cpuBefore=($cpu -join '/') }
    }
    $summary | ConvertTo-Json -Depth 6 | Tee-Object -FilePath (Join-Path $out 'criterion-summary.json')
    $env:ROVE_NATIVE_PROFILE_LIBS = Join-Path $work 'pgo'
    & cargo --config $cm test --locked --no-fail-fast -p rove-syntax -p rove-lang-cs 2>&1 |
        Tee-Object -FilePath (Join-Path $out 'candidate-rovesyntax-tests.log') |
        Out-Host
    if ($LASTEXITCODE -ne 0) { throw 'PGO syntax or C# navigation regression failed.' }
} finally { Pop-Location }
