$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
$reference = '4d43e9e91dd6881ec4404f9b3fcfdff2c9f7df40'
$benchBlob = 'b5124d33717eef9c5326207463299ee4e4a6494f'
$case = 'syntax/csharp_visible_1mb_unity'
$root = Join-Path $env:RUNNER_TEMP 'rove-395-allocator'
$output = Join-Path $env:GITHUB_WORKSPACE 'allocator-results'
$source = Join-Path $root 'source'
$lab = Join-Path $root 'lab'
$null = New-Item -ItemType Directory -Path $root,$output
$null = New-Item -ItemType Directory -Path (Join-Path $lab 'benches')
git -C $env:GITHUB_WORKSPACE worktree add --detach $source $reference
if ($LASTEXITCODE -ne 0 -or (git -C $source rev-parse HEAD) -ne $reference -or
    (git -C $source rev-parse 'HEAD:xtask/benches/syntax.rs') -ne $benchBlob -or (git -C $source status --porcelain)) {
    throw 'Source or original benchmark differs from the signed reference.'
}
$relative = (Resolve-Path -LiteralPath $source).Path.Replace('\','/')
$manifest = @"
[package]
name = "rove-syntax-allocator-diagnostic"
version = "0.0.0"
edition = "2024"
publish = false

[workspace]

[dependencies]
rove-base = { path = "$relative/crates/rove-base" }
rove-buffer = { path = "$relative/crates/rove-buffer" }
rove-syntax = { path = "$relative/crates/rove-syntax" }
futures-lite = "=2.6.1"
criterion = { version = "=0.5.1", default-features = false, features = ["cargo_bench_support"] }
tree-sitter = "=0.25.10"
libmimalloc-sys = "=0.1.49"

[[bench]]
name = "syntax"
harness = false

[profile.release]
lto = "fat"
codegen-units = 1
debug = "line-tables-only"

[profile.bench]
lto = "thin"
"@
$manifestPath = Join-Path $lab 'Cargo.toml'
$manifest | Set-Content -LiteralPath $manifestPath -Encoding utf8NoBOM
$lock = Join-Path $lab 'Cargo.lock'
Copy-Item -LiteralPath (Join-Path $PSScriptRoot 'Cargo.lock') -Destination $lock
$original = Join-Path $source 'xtask/benches/syntax.rs'
$content = [IO.File]::ReadAllText($original)
$entry = @'
unsafe extern "C" {
    fn mi_calloc(count: usize, size: usize) -> *mut std::ffi::c_void;
}

fn main() {
    if std::env::var_os("ROVE_DIAG_ALLOCATION").as_deref() == Some(std::ffi::OsStr::new("mi")) {
        // Install all four matching functions before any Tree-sitter allocation.
        unsafe {
            tree_sitter::set_allocator(
                Some(libmimalloc_sys::mi_malloc),
                Some(mi_calloc),
                Some(libmimalloc_sys::mi_realloc),
                Some(libmimalloc_sys::mi_free),
            );
        }
        eprintln!("allocator=mi");
    } else {
        eprintln!("allocator=crt");
    }
    benches();
    Criterion::default().configure_from_args().final_summary();
}
'@
if ([regex]::Matches($content,'criterion_main!\(benches\);').Count -ne 1 -or
    [regex]::Matches($content,'criterion_group, criterion_main, ').Count -ne 1) {
    throw 'Original benchmark entry point differs.'
}
$instrumented = $content.Replace('criterion_main!(benches);', $entry).Replace('criterion_group, criterion_main, ', 'criterion_group, ')
if ($instrumented.Replace($entry,'criterion_main!(benches);').Replace('criterion_group, ', 'criterion_group, criterion_main, ') -cne $content) {
    throw 'The benchmark body changed with the allocator wrapper.'
}
$bench = Join-Path $lab 'benches/syntax.rs'
[IO.File]::WriteAllText($bench,$instrumented)
$env:CARGO_TARGET_DIR = Join-Path $lab 'target'
$env:CARGO_TERM_COLOR = 'never'
$environment = [ordered]@{
    exactSource = $reference
    originalBenchmarkGitBlob = $benchBlob
    originalBenchHash = (Get-FileHash -LiteralPath $original).Hash.ToLowerInvariant()
    harnessSha256 = (Get-FileHash -LiteralPath $bench).Hash.ToLowerInvariant()
    lockSha256 = (Get-FileHash -LiteralPath $lock).Hash.ToLowerInvariant()
    os = (Get-CimInstance Win32_OperatingSystem).Caption
    processorCount = [Environment]::ProcessorCount
    processor = @((Get-CimInstance Win32_Processor).Name)
    rust = @(rustc -Vv)
    benchmark = $case
    thresholdMs = 50
}
$environment | ConvertTo-Json -Depth 4 | Set-Content -LiteralPath (Join-Path $output 'environment.json') -Encoding utf8
$events = @(cargo bench --manifest-path $manifestPath --locked --bench syntax --no-run --message-format=json)
if ($LASTEXITCODE -ne 0) { throw 'Sandboxed benchmark compilation failed.' }
$selected = @($events | ForEach-Object {
    $event = ConvertFrom-Json -InputObject $_
    if ($event.reason -eq 'compiler-artifact' -and $event.target.name -eq 'syntax' -and $event.target.kind -contains 'bench' -and $event.executable) { $event.executable }
})
if ($selected.Count -ne 1 -or $selected[0] -notlike '*.exe') { throw 'Expected one compiled benchmark executable.' }
$binary = $selected[0]
$environment['benchmarkSha256'] = (Get-FileHash -LiteralPath $binary).Hash.ToLowerInvariant()
$environment | ConvertTo-Json -Depth 4 | Set-Content -LiteralPath (Join-Path $output 'environment.json') -Encoding utf8

$results = [Collections.Generic.List[object]]::new()
$round = 0
foreach ($allocator in @('crt','mi','mi','crt','mi','crt','crt','mi')) {
    $trial = Join-Path $output ("{0}-{1}" -f (++$round), $allocator)
    $null = New-Item -ItemType Directory -Path $trial
    $env:CRITERION_HOME = $trial
    $env:ROVE_DIAG_ALLOCATION = $allocator
    $cpu = @((Get-CimInstance Win32_Processor).LoadPercentage)
    $log = Join-Path $trial 'stdout.log'
    & $binary --bench --noplot --color never --sample-size 20 --warm-up-time 0.3 --measurement-time 1 $case 2>&1 |
        Tee-Object -FilePath $log | Out-Host
    if ($LASTEXITCODE -ne 0 -or -not (Select-String -LiteralPath $log -SimpleMatch "allocator=$allocator")) {
        throw "Original benchmark did not report the selected allocator on round $round."
    }
    $record = Join-Path $trial "$case/new"
    $sample = Join-Path $record 'sample.json'
    $estimate = Get-Content -LiteralPath (Join-Path $record 'estimates.json') -Raw | ConvertFrom-Json
    $raw = Get-Content -LiteralPath $sample -Raw | ConvertFrom-Json
    if (@($raw.times).Count -ne 20) { throw "Round $round does not contain 20 samples." }
    $results.Add([pscustomobject]@{
        round = $round
        allocator = $allocator
        runBeforeCpuLoad = $cpu
        samples = @($raw.times).Count
        meanMs = $estimate.mean.point_estimate / 1e6
        lowerMs = $estimate.mean.confidence_interval.lower_bound / 1e6
        upperMs = $estimate.mean.confidence_interval.upper_bound / 1e6
        sampleSha256 = (Get-FileHash -LiteralPath $sample).Hash.ToLowerInvariant()
    })
    $results.ToArray() | ConvertTo-Json -Depth 5 | Set-Content -LiteralPath (Join-Path $output 'results.json') -Encoding utf8
}
Get-Content -LiteralPath (Join-Path $output 'results.json')
