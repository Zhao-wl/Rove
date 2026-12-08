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

# Build one allocator and startup shim for both binaries. The allocator is
# selected once per process before Criterion or Tree-sitter has initialized.
$miVersion = 'libmimalloc-sys-0.1.49'
$miHash = '6a45a52f43e1c16f667ccfe4dd8c85b7f7c204fd5e3bf46c5b0db9a5c3c0b8e9'
$miArchive = Join-Path $work "$miVersion.crate"
Invoke-WebRequest -Uri "https://static.crates.io/crates/libmimalloc-sys/$miVersion.crate" -OutFile $miArchive
if ((Get-FileHash -LiteralPath $miArchive).Hash -ine $miHash) { throw 'Allocator source archive did not match the previous experiment.' }
tar -xzf $miArchive -C $work
if ($LASTEXITCODE -ne 0) { throw 'Could not extract the pinned allocator.' }
$mi = Join-Path $work "$miVersion/c_src/mimalloc/v3"
$miObj = Join-Path $work 'mimalloc.obj'
$shimObj = Join-Path $work 'allocator-startup.obj'
& cl.exe /nologo /c /TP /std:c++17 /Zc:__cplusplus /utf-8 /MD /O2 /DNDEBUG /DMI_DEBUG=0 /DMI_BUILD_RELEASE "/I$mi/include" "/I$mi/src" (Join-Path $mi 'src/static.c') "/Fo:$miObj"
if ($LASTEXITCODE -ne 0) { throw 'Could not compile the allocator.' }
& cl.exe /nologo /c /std:c11 /utf-8 /MD /O2 "/I$mi/include" "/I$core/include" (Join-Path $PSScriptRoot 'allocator-startup.c') "/Fo:$shimObj"
if ($LASTEXITCODE -ne 0) { throw 'Could not compile the allocator startup shim.' }
[ordered]@{
    crateSha256=$miHash
    allocatorObjectSha256=(Get-FileHash -LiteralPath $miObj).Hash.ToLowerInvariant()
    shimObjectSha256=(Get-FileHash -LiteralPath $shimObj).Hash.ToLowerInvariant()
} | ConvertTo-Json | Set-Content -LiteralPath (Join-Path $out 'allocator-pins.json')

$archiveHashes = [ordered]@{}
foreach ($arm in @('base','pgo')) {
    $dir = Join-Path $work $arm
    Push-Location -LiteralPath $dir
    try {
        & lib.exe /nologo /out:tree-sitter.lib tree-sitter.obj $shimObj $miObj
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

"@
    Set-Content -LiteralPath $BuildFile -Value ($original.Substring(0,$left) + $link + [Environment]::NewLine + $original.Substring($right))
}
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
    $benchFile = Join-Path $source 'xtask/benches/syntax.rs'
    $original = Get-Content -LiteralPath $benchFile -Raw
    if ([regex]::Matches($original, 'criterion_main!\(benches\);').Count -ne 1) { throw 'Unexpected original Criterion main.' }
    $hook = @'
unsafe extern "C" {
    fn rove_diag_use_mimalloc();
}

fn main() {
    let mode = std::env::var("ROVE_DIAG_ALLOCATION").expect("allocator mode");
    match mode.as_str() {
        "crt" => {}
        // No Tree-sitter object exists when the start-up allocator is chosen.
        "mi" => unsafe { rove_diag_use_mimalloc() },
        _ => panic!("unknown allocator mode"),
    }
    println!("allocator={mode}");
    benches();
    Criterion::default().configure_from_args().final_summary();
}
'@
    $withHook = $original.Replace('criterion_main!(benches);', $hook).Replace('criterion_group, criterion_main, BatchSize', 'criterion_group, BatchSize')
    Set-Content -LiteralPath $benchFile -Value $withHook -NoNewline
    git --no-pager diff -- xtask/benches/syntax.rs | Set-Content -LiteralPath (Join-Path $out 'benchmark-allocator-wrapper.diff')
    $lock = Get-Content -LiteralPath Cargo.lock -Raw
    $regex = '(?m)(^name = "tree-sitter(?:-c-sharp)?"\r?\nversion = "(?:0\.25\.10|0\.23\.5)"\r?\n)source = "registry\+https://github\.com/rust-lang/crates\.io-index"\r?\nchecksum = "[a-f0-9]{64}"\r?\n'
    if ([regex]::Matches($lock, $regex).Count -ne 2) { throw 'Expected exactly two pinned registry lock entries.' }
    Set-Content -LiteralPath Cargo.lock -NoNewline -Value ([regex]::Replace($lock, $regex, '$1'))
    git --no-pager diff -- Cargo.lock | Set-Content -LiteralPath (Join-Path $out 'lock-native-libraries.diff')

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
    $round = 0
    # Each mode occurs once in each position over the four balanced blocks.
    $baseCrt = 'base-crt'
    $baseMi = 'base-mi'
    $pgoCrt = 'pgo-crt'
    $pgoMi = 'pgo-mi'
    $order = @($baseCrt,$baseMi,$pgoMi,$pgoCrt, $baseMi,$pgoCrt,$baseCrt,$pgoMi,
        $pgoCrt,$pgoMi,$baseMi,$baseCrt, $pgoMi,$baseCrt,$pgoCrt,$baseMi)
    $summary = foreach ($configuration in $order) {
        $arm, $allocation = $configuration.Split('-')
        $env:ROVE_DIAG_ALLOCATION = $allocation
        $round++
        $cpu = @((Get-CimInstance Win32_Processor).LoadPercentage)
        $roundDir = Join-Path $out "criterion-$round-$configuration"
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
        [ordered]@{ round=$round; arm=$arm; allocation=$allocation; meanMs=$estimate.mean.point_estimate / 1000000.0; cpuBefore=($cpu -join '/') }
    }
    $summary | ConvertTo-Json -Depth 6 | Tee-Object -FilePath (Join-Path $out 'criterion-summary.json')
    $env:ROVE_DIAG_ALLOCATION = 'mi'
    & $armExecutables.pgo --test --noplot 2>&1 |
        Tee-Object -FilePath (Join-Path $out 'candidate-all-bench-functions.log') |
        Out-Host
    if ($LASTEXITCODE -ne 0) { throw 'The combined build failed the original benchmark assertions.' }
    Remove-Item Env:ROVE_DIAG_ALLOCATION
    $env:ROVE_NATIVE_PROFILE_LIBS = Join-Path $work 'pgo'
    & cargo --config $cm test --locked -p rove-syntax 2>&1 |
        Tee-Object -FilePath (Join-Path $out 'candidate-rovesyntax-tests.log') |
        Out-Host
    if ($LASTEXITCODE -ne 0) { throw 'PGO syntax regression failed.' }
} finally { Pop-Location }
