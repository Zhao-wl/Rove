param(
    [Parameter(Mandatory)] [string] $OutputDirectory,
    [string] $Channel = 'stable',
    [switch] $RunChecks,
    [switch] $KeepUnsignedPackageOnBudgetFailure,
    [switch] $PerfOnly,
    [switch] $SyntaxOnly,
    [switch] $BuildFiveDecorationProbe,
    [string] $BaselinePath
)

$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
$PSNativeCommandUseErrorActionPreference = $false
$scriptRoot = $PSScriptRoot
$repo = (Resolve-Path -LiteralPath (Join-Path $scriptRoot '../../..')).Path
$commit = git -C $repo rev-parse HEAD
if ($LASTEXITCODE -ne 0 -or $commit -notmatch '^[0-9a-f]{40}$') { throw '无法读取候选提交。' }
$date = git -C $repo log -1 '--date=format:%Y-%m-%d' '--format=%cd' $commit
if ($LASTEXITCODE -ne 0 -or $date -notmatch '^\d{4}-\d{2}-\d{2}$') { throw '无法读取候选日期。' }
$changes = @(git -C $repo status --porcelain=v1)
if ($LASTEXITCODE -ne 0 -or $changes.Count) { throw '发布构建需要干净的工作区。' }
$output = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($OutputDirectory)
$null = New-Item -ItemType Directory -Path $output -Force
$irTraining = Join-Path $scriptRoot 'ir.profdata'
$profileHash = (Get-FileHash -LiteralPath $irTraining).Hash.ToLowerInvariant()
if ($profileHash -ne '5b53e1d740dcb263044373f18b4cfe3feb8f657095f4e0eb99332d4b2b90440a') {
    throw 'IR PGO 配置与已验收的 SHA-256 不一致。'
}
$llvmBin = if ($env:ROVE_RELEASE_LLVM_BIN) { $env:ROVE_RELEASE_LLVM_BIN } else { Join-Path $env:ProgramFiles 'LLVM/bin' }
$clang = Join-Path $llvmBin 'clang.exe'
$profdata = Join-Path $llvmBin 'llvm-profdata.exe'
if (-not (Test-Path -LiteralPath $clang -PathType Leaf)) { throw '发布构建需要 Clang 20.1.8。' }
$compiler = @(& $clang --version)
if ($LASTEXITCODE -ne 0 -or $compiler[0] -notmatch '^clang version 20\.1\.8\b') { throw '发布构建需要 Clang 20.1.8。' }
$irLevel = @(& $profdata show $irTraining)
if ($LASTEXITCODE -ne 0 -or -not ($irLevel -match '^Instrumentation level:\s+IR\b')) {
    throw '配置必须使用 LLVM 的 IR 插桩格式。'
}

function Invoke-SyntaxBudget([string] $Report, [string] $Log) {
    # cargo xtask 使用 dev profile。先编好调度工具和 bench，再采集 CPU 占用率。
    & cargo build --locked -p xtask | Out-Host
    if ($LASTEXITCODE -ne 0) { throw '无法编译性能测量工具。' }
    & cargo bench --locked -p xtask --bench syntax --no-run | Out-Host
    if ($LASTEXITCODE -ne 0) { throw '无法编译 C# 语法基准。' }
    $idleDeadline = [DateTime]::UtcNow.AddSeconds(60)
    do {
        $cpuPercent = @(for ($i = 0; $i -lt 3; $i++) {
            Start-Sleep -Seconds 1
            (Get-CimInstance Win32_PerfFormattedData_PerfOS_Processor -Filter "Name='_Total'").PercentProcessorTime
        })
    } until (($cpuPercent.Count -eq 3 -and ($cpuPercent | Measure-Object -Maximum).Maximum -le 15) -or
             [DateTime]::UtcNow -ge $idleDeadline)
    Write-Host "语法预算测量前 CPU 占用率：$($cpuPercent -join ', ')"
    & cargo xtask bench --quick --only syntax --no-startup --check-budgets --save $Report 2>&1 |
        Tee-Object -FilePath $Log | Out-Host
    return @{ exitCode = $LASTEXITCODE; cpuPercent = $cpuPercent }
}

$previousEnvironment = @{}
foreach ($key in @('PATH','CARGO_TARGET_DIR','ROVE_NATIVE_PROFILE_LIBS','ROVE_BUILD_COMMIT','ROVE_BUILD_DATE','ROVE_BUILD_CHANNEL')) {
    $previousEnvironment[$key] = [Environment]::GetEnvironmentVariable($key)
}
# 隔离 Cargo 路径依赖，不修改仓库里的 Cargo.lock 和配置。
$compareReference = $env:GITHUB_ACTIONS -eq 'true'
if ($compareReference) {
    # Clang 的 COFF 对象可能包含源文件路径。托管发布沿用性能验收的编译目录。
    $parent = (Resolve-Path -LiteralPath $env:RUNNER_TEMP).Path
    $work = Join-Path $parent 'rove-native-profile'
    $null = New-Item -ItemType Directory -Path $work
} else {
    $parent = [IO.Path]::GetTempPath().TrimEnd('\')
    $work = [IO.Directory]::CreateTempSubdirectory('rove-native-release-').FullName
}
try {
    $source = Join-Path $work 'source'
    $null = New-Item -ItemType Directory -Path $source
    $sourceArchive = Join-Path $work 'source.tar'
    git -C $repo archive --format=tar "--output=$sourceArchive" $commit
    if ($LASTEXITCODE -ne 0) { throw '无法归档候选源码。' }
    tar -xf $sourceArchive -C $source
    if ($LASTEXITCODE -ne 0) { throw '无法展开候选源码。' }
    Remove-Item -LiteralPath $sourceArchive

    $vswhere = Join-Path ([Environment]::GetEnvironmentVariable('ProgramFiles(x86)')) 'Microsoft Visual Studio/Installer/vswhere.exe'
    $installation = & $vswhere -latest -products '*' -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath
    if ($LASTEXITCODE -ne 0 -or -not $installation) { throw 'The hosted Visual Studio C toolchain was not found.' }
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
    Set-Content -LiteralPath $allocSource -Value $alloc -NoNewline

    $miPackage = 'libmimalloc-sys-0.1.49'
    $miSha = '6a45a52f43e1c16f667ccfe4dd8c85b7f7c204fd5e3bf46c5b0db9a5c3c0b8e9'
    $miArchive = Join-Path $work "$miPackage.crate"
    Invoke-WebRequest -Uri "https://static.crates.io/crates/libmimalloc-sys/$miPackage.crate" -OutFile $miArchive
    if ((Get-FileHash -LiteralPath $miArchive).Hash -ine $miSha) { throw 'mimalloc does not match the previously verified experiment.' }
    tar -xzf $miArchive -C $work
    if ($LASTEXITCODE -ne 0) { throw 'Could not extract the locked allocator.' }
    $mi = Join-Path $work "$miPackage/c_src/mimalloc/v3"
    $miObj = Join-Path $work 'mimalloc.obj'
    & cl.exe /nologo /c /TP /std:c++17 /Zc:__cplusplus /utf-8 /MD /O2 /DNDEBUG /DMI_DEBUG=0 /DMI_BUILD_RELEASE "/I$mi/include" "/I$mi/src" (Join-Path $mi 'src/static.c') "/Fo:$miObj"
    if ($LASTEXITCODE -ne 0) { throw 'Could not compile mimalloc.' }
    $native = @(
        @{ name='tree-sitter'; path=(Join-Path $core 'src/lib.c') },
        @{ name='csharp-parser'; path=(Join-Path $grammar 'src/parser.c') },
        @{ name='csharp-scanner'; path=(Join-Path $grammar 'src/scanner.c') }
    )
    $cc = @('--target=x86_64-pc-windows-msvc', '-O2', '-DNDEBUG', '-D_POSIX_C_SOURCE=200112L',
        '-D_DEFAULT_SOURCE', '-D_DARWIN_C_SOURCE', "-I$core/include", "-I$core/src", "-I$core/wasm", "-I$grammar/src", "-I$mi/include")


    $license = Join-Path $mi 'LICENSE'
    $licenseHash = (Get-FileHash -LiteralPath $license).Hash.ToLowerInvariant()
    if ($licenseHash -ne '82ade5d7d9b029044b5fbbc326207fc47c2d44ee4dd71e8a559c36d728217de9') {
        throw 'mimalloc 许可的 SHA-256 已改变。'
    }
    $licenseText = ([IO.File]::ReadAllText($license) -replace '\r\n', [string][char]10).TrimEnd()
    $notices = [IO.File]::ReadAllText((Join-Path $source 'THIRD_PARTY_NOTICES.md')) -replace '\r\n', [string][char]10
    if (-not $notices.Contains($licenseText)) { throw '发布包缺少 mimalloc 许可。' }

    $stack = Join-Path $core 'src/stack.c'
    foreach ($transform in @('stack-initialization.py','linear-reduction.py')) {
        & python (Join-Path $scriptRoot $transform) $stack
        if ($LASTEXITCODE -ne 0) { throw "原生源码变换失败：$transform" }
    }
    $languageHeader = Join-Path $core 'src/language.h'
    $packingReport = Join-Path $work 'packed-actions.json'
    & python (Join-Path $scriptRoot 'pack-csharp-actions.py') $parserPath $languageHeader $packingReport
    if ($LASTEXITCODE -ne 0) { throw '无法生成固定版本的 C# 解析动作表。' }
    $packing = Get-Content -LiteralPath $packingReport -Raw | ConvertFrom-Json
    if ($packing.checkedLookups -ne 2097210 -or $packing.packedDataSha256 -ne '3e970655888ee4af2ce204e6aa2ad327b66bab1648567e13fa4bc6eada77d1cf') {
        throw 'C# 解析动作表与已验证的版本不一致。'
    }

    $libraries = Join-Path $work 'lib'
    $null = New-Item -ItemType Directory -Path $libraries
    $expected = @{
        'tree-sitter' = 'b71b28d44ea45245f967292ec11240f91bf9d8067244b0e6fc2fa0530018496d'
        'csharp-parser' = 'bab50a95b868818adfde5a71d732e94ec499be8002f76131a63579dcc61aa42e'
        'csharp-scanner' = '82dffdfeec1d9f2f3c3c20372583810fc9622fdf4db7abcd7de834a79b56753b'
    }
    $objects = foreach ($unit in $native) {
        $obj = Join-Path $libraries ($unit.name + '.obj')
        & $clang @cc "-fprofile-use=$irTraining" -Werror=profile-instr-out-of-date -c $unit.path -o $obj | Out-Host
        if ($LASTEXITCODE -ne 0) { throw "无法编译原生解析器：$($unit.name)" }
        $coff = [IO.File]::ReadAllBytes($obj)
        if ($coff.Length -lt 20) { throw "原生对象不完整：$obj" }
        $header = [BitConverter]::ToUInt16($coff, 0)
        if ($header -eq 0x8664) {
            $offset = 4
        } elseif ($header -eq 0 -and [BitConverter]::ToUInt16($coff, 2) -eq 0xffff -and
                  [BitConverter]::ToUInt16($coff, 6) -eq 0x8664) {
            $offset = 8
        } else {
            throw "原生对象缺少 x64 COFF 头：$obj"
        }
        [Array]::Clear($coff, $offset, 4)
        $digest = [Convert]::ToHexString([Security.Cryptography.SHA256]::HashData($coff)).ToLowerInvariant()
        if ($compareReference -and $digest -ne $expected[$unit.name]) {
            throw "原生解析器对象偏离已验收的构建：$($unit.name) $digest"
        }
        [ordered]@{
            name = "$($unit.name).obj"
            sha256WithoutCoffTimestamp = $digest
            matchesBenchmarkObject = $digest -eq $expected[$unit.name]
        }
    }
    $fold = Join-Path $libraries 'fold-walk.obj'
    & $clang --target=x86_64-pc-windows-msvc -O2 -DNDEBUG "-I$core/include" "-I$core/src" -c (Join-Path $scriptRoot 'fold-walk.c') -o $fold
    if ($LASTEXITCODE -ne 0) { throw '无法编译 C# 折叠遍历。' }
    Push-Location -LiteralPath $libraries
    try {
        & lib.exe /nologo /out:tree-sitter.lib tree-sitter.obj $fold $miObj
        if ($LASTEXITCODE -ne 0) { throw '无法创建 Tree-sitter 静态库。' }
        & lib.exe /nologo /out:tree-sitter-c-sharp.lib csharp-parser.obj csharp-scanner.obj
        if ($LASTEXITCODE -ne 0) { throw '无法创建 C# 语法静态库。' }
    } finally { Pop-Location }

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
    Set-Content -LiteralPath $binding -Value $rustPatched -NoNewline

    $coreBuildFile = Join-Path $core 'binding_rust/build.rs'
    Set-NativeLibrary $coreBuildFile '    let mut config = cc::Build::new();' '    println!("cargo:include=' 'tree-sitter'
    $coreBuild = Get-Content -LiteralPath $coreBuildFile -Raw
    $includeDeclaration = '    let include_path = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap()).join("include");'
    $coreBuild = $coreBuild.Replace('    println!("cargo:include=', $includeDeclaration + [Environment]::NewLine + '    println!("cargo:include=')
    Set-Content -LiteralPath $coreBuildFile -Value $coreBuild
    Set-NativeLibrary (Join-Path $grammar 'bindings/rust/build.rs') '    let src_dir' '    println!("cargo:rustc-check-cfg=' 'tree-sitter-c-sharp'


    Push-Location -LiteralPath $source
    try {
        Add-Content -LiteralPath '.cargo/config.toml' -Value @"

[patch.crates-io]
tree-sitter = { path = "$($core.Replace('\','/'))" }
tree-sitter-c-sharp = { path = "$($grammar.Replace('\','/'))" }
"@
        $lock = Get-Content -LiteralPath Cargo.lock -Raw
        $regex = '(?m)(^name = "tree-sitter(?:-c-sharp)?"\r?\nversion = "(?:0\.25\.10|0\.23\.5)"\r?\n)source = "registry\+https://github\.com/rust-lang/crates\.io-index"\r?\nchecksum = "[a-f0-9]{64}"\r?\n'
        if ([regex]::Matches($lock, $regex).Count -ne 2) { throw '候选锁文件必须包含两个固定版本的解析器依赖。' }
        Set-Content -LiteralPath Cargo.lock -NoNewline -Value ([regex]::Replace($lock, $regex, '$1'))
        $env:ROVE_NATIVE_PROFILE_LIBS = $libraries
        $env:ROVE_BUILD_COMMIT = $commit
        $env:ROVE_BUILD_DATE = $date
        $env:ROVE_BUILD_CHANNEL = $Channel
        $env:CARGO_TARGET_DIR = Join-Path $work 'target'
        if ($PerfOnly) {
            $report = Join-Path $output 'bench.json'
            $log = Join-Path $output 'perf-report.txt'
            $cpuPercent = @()
            if ($SyntaxOnly) {
                $budget = Invoke-SyntaxBudget $report $log
                $exitCode = $budget.exitCode
                $cpuPercent = $budget.cpuPercent
            } else {
                & cargo build --locked --release -p rove-app | Out-Host
                if ($LASTEXITCODE -ne 0) { throw '无法构建完整 Perf 的启动测量候选。' }
                $testData = Join-Path $repo 'target/perf-testdata'
                $arguments = @('bench', '--quick', '--save', $report, '--check-budgets', '--testdata', $testData)
                if ($BaselinePath) { $arguments += @('--baseline', $BaselinePath) }
                & cargo xtask @arguments 2>&1 | Tee-Object -FilePath $log | Out-Host
                $exitCode = $LASTEXITCODE
            }
            [ordered]@{
                source = $commit
                syntaxOnly = [bool]$SyntaxOnly
                budgetExit = $exitCode
                profileSha256 = $profileHash
                nativeObjects = @($objects)
                benchmarkCpuPercent = @($cpuPercent)
                hostCpu = @(Get-CimInstance Win32_Processor | Select-Object Name,NumberOfCores,NumberOfLogicalProcessors)
            } | ConvertTo-Json -Depth 5 | Set-Content -LiteralPath (Join-Path $output 'native-perf.json')
            if ($exitCode -ne 0) { throw 'Windows Perf 预算检查失败。' }
            return
        }

        $syntaxBudgetExit = $null
        $benchmarkCpuPercent = @()
        if ($RunChecks) {
            & cargo test --locked --release --no-fail-fast -p rove-syntax -p rove-lang-cs | Out-Host
            if ($LASTEXITCODE -ne 0) { throw '原生语法或 C# 导航回归失败。' }
            $budget = Invoke-SyntaxBudget (Join-Path $output 'syntax-budget.json') (Join-Path $output 'syntax-budget.log')
            $syntaxBudgetExit = $budget.exitCode
            $benchmarkCpuPercent = $budget.cpuPercent
            if ($syntaxBudgetExit -ne 0 -and -not $KeepUnsignedPackageOnBudgetFailure) {
                throw 'C# 语法预算检查失败。'
            }
        }
        $releaseArguments = @('build', '--locked', '--release', '-p', 'rove-app')
        if ($BuildFiveDecorationProbe) { $releaseArguments += @('--features', 'native-five-decoration-probe') }
        & cargo @releaseArguments | Out-Host
        if ($LASTEXITCODE -ne 0) { throw '原生发布构建失败。' }
        if ($BuildFiveDecorationProbe) {
            $listProof = Join-Path $output 'list-row-allocations.log'
            & cargo test --locked --release -p rove-ui --features native-five-decoration-probe --test list_row_allocations -- --nocapture 2>&1 |
                Tee-Object -FilePath $listProof | Out-Host
            if ($LASTEXITCODE -ne 0) { throw '列表文本复用回归失败。' }
        }
        $exe = Join-Path $env:CARGO_TARGET_DIR 'release/rove.exe'
        $version = [Diagnostics.FileVersionInfo]::GetVersionInfo($exe).ProductVersion
        if (-not $version.Contains($commit.Substring(0, 12))) { throw '可执行文件的版本资源没有包含候选提交。' }
        Copy-Item -LiteralPath $exe -Destination $output -Force
        [ordered]@{
            source = $commit
            version = $version
            compiler = $compiler[0]
            profileSha256 = $profileHash
            nativeObjects = @($objects)
            mimallocLicenseSha256 = $licenseHash
            executableSha256 = (Get-FileHash -LiteralPath $exe).Hash.ToLowerInvariant()
            fiveDecorationProbe = [bool]$BuildFiveDecorationProbe
            syntaxChecks = [bool]$RunChecks
            syntaxBudgetExit = $syntaxBudgetExit
            benchmarkCpuPercent = @($benchmarkCpuPercent)
            hostCpu = @(Get-CimInstance Win32_Processor | Select-Object Name,NumberOfCores,NumberOfLogicalProcessors)
        } | ConvertTo-Json -Depth 5 | Set-Content -LiteralPath (Join-Path $output 'native-build.json')
    } finally { Pop-Location }
} finally {
    foreach ($entry in $previousEnvironment.GetEnumerator()) {
        [Environment]::SetEnvironmentVariable($entry.Key, $entry.Value)
    }
    $leaf = [IO.Path]::GetFileName($work)
    if ([IO.Path]::GetDirectoryName($work) -ine $parent -or
        ($leaf -ne 'rove-native-profile' -and $leaf -notlike 'rove-native-release-*') -or
        (Get-Item -LiteralPath $work).Attributes.HasFlag([IO.FileAttributes]::ReparsePoint)) {
        throw "临时构建路径需要人工核对：$work"
    }
    Remove-Item -LiteralPath $work -Recurse -Force
}
