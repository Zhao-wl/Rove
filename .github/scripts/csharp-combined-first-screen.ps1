$ErrorActionPreference = 'Stop'
$work = Join-Path $env:RUNNER_TEMP 'rove-combined-first-screen'
$out = Join-Path $env:GITHUB_WORKSPACE 'csharp-combined-results'
$null = New-Item -ItemType Directory -Path $work,$out
$reference = '3bee6587ad6c123851a3e333f7bbf7803ff5d336'
$head = git rev-parse HEAD
$case = 'syntax/csharp_visible_1mb_unity'
$blob = git rev-parse 'HEAD:xtask/benches/syntax.rs'
if ($LASTEXITCODE -or $blob -ne 'b5124d33717eef9c5326207463299ee4e4a6494f') {
    throw 'The original benchmark or fixture changed.'
}
git merge-base --is-ancestor $reference $head
if ($LASTEXITCODE) { throw 'Missing signed reference in checkout history.' }


$syntaxTree = git rev-parse 'HEAD:crates/rove-syntax'
if ($LASTEXITCODE -or $syntaxTree -ne '26bdef27e10626274d3ada5e977e433353e106b5') {
    throw 'The measured fold traversal source differs.'
}
$foldFiles = @(git diff --name-only $reference HEAD -- crates/rove-syntax)
$otherChanges = @(git diff --name-only $reference HEAD -- crates xtask perf | Where-Object { $_ -notin $foldFiles })
if ($LASTEXITCODE -or $foldFiles.Count -ne 4 -or $otherChanges) {
    throw 'Only the measured four folding files may differ in the product.'
}
git --no-pager diff $reference HEAD -- $foldFiles | Set-Content -LiteralPath (Join-Path $out 'fold-difference.diff')

function Get-Crate([string]$Name, [string]$Version, [string]$Sha256) {
    $archive = Join-Path $work "$Name-$Version.crate"
    Invoke-WebRequest -Uri "https://static.crates.io/crates/$Name/$Name-$Version.crate" -OutFile $archive
    if ((Get-FileHash -LiteralPath $archive).Hash -ine $Sha256) { throw "Digest differs for $Name." }
    tar -xzf $archive -C $work
    if ($LASTEXITCODE) { throw "Extraction failed for $Name." }
    Join-Path $work "$Name-$Version"
}

function Edit-Once([string]$Source, [string]$Old, [string]$New) {
    if ([regex]::Matches($Source, [regex]::Escape($Old)).Count -ne 1) {
        throw "Locked source did not contain exactly one matching fragment: $Old"
    }
    $Source.Replace($Old, $New)
}

function Set-Source([string]$Path, [string]$Source) {
    if ([IO.File]::ReadAllText($Path) -cne $Source) {
        [IO.File]::WriteAllText($Path, $Source)
    }
}

function Read-Digest([string]$Path) {
    (Get-FileHash -LiteralPath $Path).Hash.ToLowerInvariant()
}

$coreVersion = '0.25.10'
$grammarVersion = '0.23.5'
$allocatorVersion = '0.1.49'
$coreSha = '78f873475d258561b06f1c595d93308a7ed124d9977cb26b148c2084a4a3cc87'
$grammarSha = 'c1aac67f1ad71de1d6d39708d34811081c26dfa495658de6c14c34200849357c'
$allocatorSha = '6a45a52f43e1c16f667ccfe4dd8c85b7f7c204fd5e3bf46c5b0db9a5c3c0b8e9'
$core = Get-Crate tree-sitter $coreVersion $coreSha
$grammar = Get-Crate tree-sitter-c-sharp $grammarVersion $grammarSha
$allocator = Get-Crate libmimalloc-sys $allocatorVersion $allocatorSha
$parserPath = Join-Path $grammar 'src/parser.c'
$allocPath = Join-Path $core 'src/alloc.c'
$bindingPath = Join-Path $core 'binding_rust/lib.rs'
$buildPath = Join-Path $core 'binding_rust/build.rs'
$parserStock = [IO.File]::ReadAllText($parserPath)
$allocStock = [IO.File]::ReadAllText($allocPath)
$bindingStock = [IO.File]::ReadAllText($bindingPath)
$buildStock = [IO.File]::ReadAllText($buildPath)
$parserOptimized = Edit-Once $parserStock '#pragma optimize("", off)' '#pragma optimize("", on)'
$allocMimal = Edit-Once $allocStock '#include <stdlib.h>' ('#include <stdlib.h>' + [char]10 + '#include <mimalloc.h>')
$allocMimal = Edit-Once $allocMimal '= malloc(size);' '= mi_malloc(size);'
$allocMimal = Edit-Once $allocMimal '= calloc(count, size);' '= mi_calloc(count, size);'
$allocMimal = Edit-Once $allocMimal '= realloc(buffer, size);' '= mi_realloc(buffer, size);'
$allocMimal = Edit-Once $allocMimal ')(void *) = free;' ')(void *) = mi_free;'
$allocMimal = Edit-Once $allocMimal 'new_free ? new_free : free;' 'new_free ? new_free : mi_free;'
$bindingMimal = Edit-Once $bindingStock 'fn free(ptr: *mut c_void);' 'fn mi_free(ptr: *mut c_void);'
$bindingMimal = Edit-Once $bindingMimal 'fn(ptr: *mut c_void) = free;' 'fn(ptr: *mut c_void) = mi_free;'
$bindingMimal = Edit-Once $bindingMimal 'new_free.unwrap_or(free);' 'new_free.unwrap_or(mi_free);'
$probeBuild = @'
    println!("cargo:rerun-if-env-changed=ROVE_DIAG_MIMALLOC_DIR");
    let mimalloc_dir = env::var_os("ROVE_DIAG_MIMALLOC_DIR").map(PathBuf::from);
    if let Some(dir) = &mimalloc_dir {
        config.include(dir.join("include"));
    }
'@
$probeLinks = @'
    if let Some(dir) = &mimalloc_dir {
        println!("cargo:rustc-link-search=native={}", dir.display());
        println!("cargo:rustc-link-lib=static=mimalloc-rove");
        for lib in ["advapi32", "bcrypt", "psapi", "shell32", "user32"] {
            println!("cargo:rustc-link-lib={lib}");
        }
    }
'@
$beforeBuild = "    config" + [char]10 + '        .flag_if_supported("-std=c11")'
$buildProbed = Edit-Once $buildStock $beforeBuild ($probeBuild + [char]10 + [char]10 + $beforeBuild)
$compile = '        .compile("tree-sitter");'
$buildProbed = Edit-Once $buildProbed $compile ($compile + [char]10 + [char]10 + $probeLinks)
[IO.File]::WriteAllText($buildPath, $buildProbed)

$sourceHashes = @{
    crateArchives = @{ core=$coreSha; grammar=$grammarSha; mimalloc=$allocatorSha }
    stock = @{ parser=(Read-Digest $parserPath); alloc=(Read-Digest $allocPath); binding=(Read-Digest $bindingPath) }
    scanner = Read-Digest (Join-Path $grammar 'src/scanner.c')
    buildScript = Read-Digest $buildPath
}
$cfg = Join-Path $work 'local-source.toml'
@"
[patch.crates-io]
tree-sitter = { path = "$($core.Replace('\','/'))" }
tree-sitter-c-sharp = { path = "$($grammar.Replace('\','/'))" }
"@ | Set-Content -LiteralPath $cfg
$lockFile = Join-Path $env:GITHUB_WORKSPACE 'Cargo.lock'
$lockText = [IO.File]::ReadAllText($lockFile)
foreach ($item in @(
    @{ name='tree-sitter'; version=$coreVersion; sha=$coreSha }
    @{ name='tree-sitter-c-sharp'; version=$grammarVersion; sha=$grammarSha }
)) {
    $lockPattern = '(?m)(^name = "' + $item.name + '"\r?\nversion = "' +
        [regex]::Escape($item.version) + '"\r?\n)source = "registry\+https://github\.com/rust-lang/crates\.io-index"\r?\nchecksum = "' +
        $item.sha + '"\r?\n'
    if ([regex]::Matches($lockText, $lockPattern).Count -ne 1) {
        throw "Did not find exactly one locked record for $($item.name)."
    }
    $lockText = [regex]::Replace($lockText, $lockPattern, '$1')
}
[IO.File]::WriteAllText($lockFile, $lockText)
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

$mimallocRoot = Join-Path $allocator 'c_src/mimalloc/v3'
$include = Join-Path $mimallocRoot 'include'
$obj = Join-Path $mimallocRoot 'mimalloc-rove.obj'
$lib = Join-Path $mimallocRoot 'mimalloc-rove.lib'
$static = Join-Path $mimallocRoot 'src/static.c'
& $cl /nologo /c /TP /std:c++17 /Zc:__cplusplus /utf-8 /MD /O2 /DNDEBUG /DMI_DEBUG=0 /DMI_BUILD_RELEASE "/I$include" "/Fo$obj" $static
if ($LASTEXITCODE) { throw 'mimalloc compilation failed.' }
& lib.exe /nologo "/OUT:$lib" $obj
if ($LASTEXITCODE) { throw 'mimalloc archive creation failed.' }
$sourceHashes.mimallocLibrary = Read-Digest $lib

$environment = [ordered]@{
    source=$head; reference=$reference; originalBenchmarkGitBlob=$blob; case=$case
    sources=$sourceHashes
    cCompiler=(Get-Item -LiteralPath $cl).VersionInfo.FileVersion
    rustCompiler=(rustc --version)
    processors=[Environment]::ProcessorCount
    processor=@(Get-CimInstance Win32_Processor | Select-Object Name,NumberOfCores,NumberOfLogicalProcessors)
    arms=@{}
}
$envPath = Join-Path $out 'environment.json'
$environment | ConvertTo-Json -Depth 8 | Set-Content -LiteralPath $envPath

$executables = @{}
foreach ($arm in @('stock','combined')) {
    $optimizeLexer = $arm -eq 'combined'
    $useMimalloc = $optimizeLexer
    $syntaxSource = if ($optimizeLexer) { $head } else { $reference }
    git restore --source=$syntaxSource -- $foldFiles
    if ($LASTEXITCODE) { throw "Cannot load the tracked folding files for $arm." }
    git diff --exit-code $syntaxSource -- crates/rove-syntax
    if ($LASTEXITCODE) { throw "The tracked syntax source tree differs for $arm." }
    $armSyntaxTree = git rev-parse ("{0}:crates/rove-syntax" -f $syntaxSource)
    if ($LASTEXITCODE) { throw "Cannot identify the syntax source tree for $arm." }
    if ($optimizeLexer) {
        Set-Source $parserPath $parserOptimized
    } else {
        Set-Source $parserPath $parserStock
    }
    if ($useMimalloc) {
        $env:ROVE_DIAG_MIMALLOC_DIR = $mimallocRoot
        Set-Source $allocPath $allocMimal
        Set-Source $bindingPath $bindingMimal
    } else {
        Remove-Item Env:ROVE_DIAG_MIMALLOC_DIR -ErrorAction SilentlyContinue
        Set-Source $allocPath $allocStock
        Set-Source $bindingPath $bindingStock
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
    $environment.arms[$arm] = @{
        lexerOptimized=$optimizeLexer; mimalloc=$useMimalloc; executableSha256=(Read-Digest $executables[$arm])
        syntaxSource=$syntaxSource; syntaxTree=$armSyntaxTree
        parser=(Read-Digest $parserPath); alloc=(Read-Digest $allocPath); binding=(Read-Digest $bindingPath)
    }
    $environment | ConvertTo-Json -Depth 8 | Set-Content -LiteralPath $envPath
}
if (@($environment.arms.Values.executableSha256 | Sort-Object -Unique).Count -ne 2) {
    throw 'Expected two distinct linked benchmark binaries.'
}

$round = 0
$current = Join-Path $env:GITHUB_WORKSPACE 'target/criterion/syntax/csharp_visible_1mb_unity/new'
$rounds = foreach ($arm in @('stock','combined','combined','stock','combined','stock','stock','combined')) {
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

& cargo --config $cfg test --locked --no-fail-fast -p rove-syntax -p rove-lang-cs 2>&1 |
    Tee-Object -FilePath (Join-Path $out 'candidate-syntax-tests.log') |
    Out-Host
if ($LASTEXITCODE) { throw 'Combined candidate syntax or C# navigation regression failed.' }
