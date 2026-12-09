param(
    [Parameter(Mandatory)] [string] $Config,
    [Parameter(Mandatory)] [string] $ArtifactDirectory,
    [Parameter(Mandatory)] [string] $LibraryDirectory
)

$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $false
$reference = '9a4922d9f4e21bd303301dc0b500a24a64a4282c'
if ((git rev-parse HEAD) -ne $reference) { throw 'The product reference changed.' }
$configPath = Join-Path (Get-Location) '.cargo/config.toml'
Add-Content -LiteralPath $configPath -Value ([Environment]::NewLine + (Get-Content -LiteralPath $Config -Raw))
$env:ROVE_NATIVE_PROFILE_LIBS = $LibraryDirectory
$licenseSource = Join-Path (Split-Path -Parent $LibraryDirectory) 'libmimalloc-sys-0.1.49/c_src/mimalloc/v3/LICENSE'
$licenseHash = (Get-FileHash -LiteralPath $licenseSource).Hash.ToLowerInvariant()
if ($licenseHash -ne '82ade5d7d9b029044b5fbbc326207fc47c2d44ee4dd71e8a559c36d728217de9') {
    throw 'The pinned native dependency license differs.'
}
$noticePath = 'THIRD_PARTY_NOTICES.md'
if ((Get-Content -LiteralPath $noticePath -Raw) -match '(?i)\bmimalloc\b') {
    throw 'The release recipe would duplicate an existing notice.'
}
Add-Content -LiteralPath $noticePath -Value @(
    '', '## mimalloc', '',
    'Windows 原生解析器静态链接 mimalloc（libmimalloc-sys 0.1.49 随附的 mimalloc v3）。',
    '',
    (Get-Content -LiteralPath $licenseSource -Raw).TrimEnd()
)
& cargo xtask licenses --write 2>&1 |
    Tee-Object -FilePath (Join-Path $ArtifactDirectory 'license-regenerate.log') | Out-Host
if ($LASTEXITCODE -ne 0) { throw 'Could not regenerate the Cargo dependency notices.' }
$changed = @(git status --porcelain --untracked-files=all | ForEach-Object { $_.Substring(3) })
$expected = @(
    '.cargo/config.toml', 'Cargo.lock', 'THIRD_PARTY_NOTICES.md', 'packaging/licenses/rust-dependencies.md',
    'crates/rove-syntax/src/highlight/csharp_parts.rs', 'crates/rove-syntax/src/highlight/folds.rs',
    'crates/rove-syntax/src/highlight/folds/fold_walk_probe.rs'
)
if (Compare-Object $expected $changed) { throw 'Unexpected changes in the diagnostic release recipe.' }
git --no-pager diff -- @expected |
    Set-Content -LiteralPath (Join-Path $ArtifactDirectory 'dependency-overrides.diff')
git add -- @expected
if ($LASTEXITCODE -ne 0) { throw 'Could not stage the dependency overrides.' }
git -c user.name='Rove packaging diagnostic' -c user.email='noreply@users.noreply.github.com' commit -m 'test: pin diagnostic native dependency overrides locally' | Out-Host
if ($LASTEXITCODE -ne 0 -or (git status --porcelain)) { throw 'The diagnostic checkout is not clean.' }

$proof = [ordered]@{
    diagnosticSource=$env:GITHUB_SHA; reference=$reference; buildSource=(git rev-parse HEAD)
    onlySourceOverrides=$changed; signed=$false; published=$false; packages=@()
    nativeProfile=(Get-FileHash -LiteralPath (Join-Path $ArtifactDirectory 'ir.profdata')).Hash.ToLowerInvariant()
    irComparisonSource='160cd5344f2daad18bbb03e229ec4a82025685a1'
    normalizedObjectHashes=@((Get-Content -LiteralPath (Join-Path $ArtifactDirectory 'environment.json') -Raw |
        ConvertFrom-Json).defaultNativeObjects | Select-Object name,sha256WithoutCoffTimestamp)
    packedLookup=(Get-Content -LiteralPath (Join-Path $ArtifactDirectory 'packed-actions.json') -Raw | ConvertFrom-Json)
}
$proofPath = Join-Path $ArtifactDirectory 'package-proof.json'
function Save-Proof {
    $proof | ConvertTo-Json -Depth 10 | Set-Content -LiteralPath $proofPath
}
Save-Proof

$releaseRoot = Join-Path $env:RUNNER_TEMP 'rove-native-unsigned-release'
$componentOutput = @(& ./scripts/components/package-indexer.ps1)
$componentOutput | Set-Content -LiteralPath (Join-Path $ArtifactDirectory 'component.log')
$component = $componentOutput[-1]
if (-not $component -or -not (Test-Path -LiteralPath $component -PathType Leaf)) {
    throw 'The C# index component did not produce a distributable file.'
}

& cargo xtask licenses --check 2>&1 |
    Tee-Object -FilePath (Join-Path $ArtifactDirectory 'license-check.log') | Out-Host
$proof['cargoLicenseExit'] = $LASTEXITCODE
& cargo xtask check-deps 2>&1 |
    Tee-Object -FilePath (Join-Path $ArtifactDirectory 'dependency-check.log') | Out-Host
$proof['cargoDependencyExit'] = $LASTEXITCODE
Save-Proof

$proof['mimallocLicenseSha256'] = $licenseHash
$proof['thirdPartyNoticeMentionsMimalloc'] = (Get-Content -LiteralPath $noticePath -Raw) -match '(?i)\bmimalloc\b'
Save-Proof

$env:CARGO_TERM_VERBOSE = 'true'
$packageLog = Join-Path $env:RUNNER_TEMP 'rove-native-package.log'
& cargo xtask release --unsigned --require-installer --component $component --out $releaseRoot 2>&1 |
    Tee-Object -FilePath $packageLog | Out-Host
$proof['packageExit'] = $LASTEXITCODE
Remove-Item Env:CARGO_TERM_VERBOSE
Get-Content -LiteralPath $packageLog | Where-Object { $_ -notlike '* Running *' } |
    Set-Content -LiteralPath (Join-Path $ArtifactDirectory 'package.log')
$links = @(Select-String -LiteralPath $packageLog -Pattern '--crate-name (tree_sitter|tree_sitter_c_sharp) ' |
    Where-Object { $_.Line.Replace('\\','\').Replace('/','\') -like "*$LibraryDirectory*" })
$proof['rustcUsesPinnedNativeArchives'] = @($links | ForEach-Object {
    if ($_.Line -match '--crate-name (tree_sitter(?:_c_sharp)?) ') { $Matches[1] }
} | Sort-Object -Unique)
Save-Proof
if ($proof.packageExit -ne 0) { exit $proof.packageExit }

$versionDirs = @(Get-ChildItem -LiteralPath $releaseRoot -Directory)
if ($versionDirs.Count -ne 1 -or $versionDirs[0].Name -ne '1.0.0') { throw 'Unexpected output version directory.' }
$releaseOut = $versionDirs[0].FullName
$exe = Join-Path (Get-Location) 'target/release/rove.exe'
$manifestPath = Join-Path $releaseOut 'latest.json'
$manifest = Get-Content -LiteralPath $manifestPath -Raw | ConvertFrom-Json
if (Test-Path -LiteralPath "$manifestPath.sig") { throw 'This diagnostic must remain unsigned.' }
if (-not $manifest.installer -or -not $manifest.portable -or $manifest.components.Count -lt 1) {
    throw 'The release command omitted a packaged attachment.'
}
$portable = Join-Path $releaseOut $manifest.portable.file
$zip = [IO.Compression.ZipFile]::OpenRead($portable)
try {
    $entries = @($zip.Entries | Where-Object Name -IEQ 'rove.exe')
    if ($entries.Count -ne 1) { throw 'The portable package must contain one application executable.' }
    $stream = $entries[0].Open()
    try {
        $digest = [Convert]::ToHexString([Security.Cryptography.SHA256]::HashData($stream)).ToLowerInvariant()
    } finally { $stream.Dispose() }
    $notices = @($zip.Entries | Where-Object Name -IEQ 'THIRD_PARTY_NOTICES.md')
    if ($notices.Count -ne 1) { throw 'Missing third-party notices in portable release.' }
    $noticeStream = $notices[0].Open()
    try {
        $noticeDigest = [Convert]::ToHexString([Security.Cryptography.SHA256]::HashData($noticeStream)).ToLowerInvariant()
    } finally { $noticeStream.Dispose() }
} finally { $zip.Dispose() }
if ((Get-FileHash -LiteralPath $noticePath).Hash.ToLowerInvariant() -ne $noticeDigest) {
    throw 'The release omitted the verified native dependency notice.'
}
$proof['portableNoticeSha256'] = $noticeDigest
$exeHash = (Get-FileHash -LiteralPath $exe).Hash.ToLowerInvariant()
if ($digest -ne $exeHash) { throw 'The packaged portable application differs from the release executable.' }

$proof['application'] = @{
    bytes=(Get-Item -LiteralPath $exe).Length; sha256=$exeHash
    portableExeMatches=$true; version=[Diagnostics.FileVersionInfo]::GetVersionInfo($exe).ProductVersion
}
$proof['packages'] = @(Get-ChildItem -LiteralPath $releaseOut -File | Where-Object Extension -In '.zip','.exe' |
    ForEach-Object { @{
        name=$_.Name; bytes=$_.Length; sha256=(Get-FileHash -LiteralPath $_.FullName).Hash.ToLowerInvariant()
    } })
Copy-Item -LiteralPath $manifestPath,(Join-Path $releaseOut 'SHA256SUMS.txt') -Destination $ArtifactDirectory
$env:RELEASE_DIR = $releaseOut
& cargo xtask check-size 2>&1 |
    Tee-Object -FilePath (Join-Path $ArtifactDirectory 'size-check.log') | Out-Host
$proof['sizeExit'] = $LASTEXITCODE
$proof['checkoutCleanAfterPackage'] = @(git status --porcelain).Count -eq 0
Save-Proof
if ($proof.cargoLicenseExit -ne 0 -or $proof.cargoDependencyExit -ne 0 -or $proof.sizeExit -ne 0 -or -not $proof.checkoutCleanAfterPackage -or
    $proof.rustcUsesPinnedNativeArchives.Count -ne 2) { exit 1 }
exit 0
