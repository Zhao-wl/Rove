$ErrorActionPreference = 'Stop'
$compiler = Join-Path $env:ProgramFiles 'LLVM/bin/llvm-profdata.exe'
$root = $env:GITHUB_WORKSPACE
$out = Join-Path $root 'profile-results'
$existing = Join-Path $root 'prior-profile/training.profdata'
$recreated = Join-Path $out 'training.profdata'
$expected = 'b7281c493dc4ce6f3ac23eb409d391d26a63a991f42816083ea9f22d1e0da95b'
$sourceHash = (Get-FileHash -LiteralPath $existing).Hash.ToLowerInvariant()
$recreatedHash = (Get-FileHash -LiteralPath $recreated).Hash.ToLowerInvariant()
if ($sourceHash -ne $expected) { throw 'The archived reference differs.' }
$old = Join-Path $out 'reference-counters.txt'
$new = Join-Path $out 'recreated-counters.txt'
& $compiler merge --text "-o=$old" $existing
if ($LASTEXITCODE -ne 0) { throw 'Failed to materialize counters from the reference.' }
& $compiler merge --text "-o=$new" $recreated
if ($LASTEXITCODE -ne 0) { throw 'Failed to materialize counters from the rebuilt profile.' }
$oldTextHash = (Get-FileHash -LiteralPath $old).Hash.ToLowerInvariant()
$newTextHash = (Get-FileHash -LiteralPath $new).Hash.ToLowerInvariant()
[ordered]@{
    reference=$sourceHash; recreated=$recreatedHash
    exactBinary=$sourceHash -eq $recreatedHash
    referenceCounters=$oldTextHash; recreatedCounters=$newTextHash
    exactCounterText=$oldTextHash -eq $newTextHash
} | ConvertTo-Json | Tee-Object -FilePath (Join-Path $out 'reproduction.json')

