$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'host-cpu.ps1')
$work = Join-Path $env:RUNNER_TEMP 'rove-native-profile'
$out = Join-Path $env:GITHUB_WORKSPACE 'profile-results'
$envReport = Get-Content -LiteralPath (Join-Path $out 'environment.json') -Raw | ConvertFrom-Json

if ($envReport.profileSha256 -ne 'b7281c493dc4ce6f3ac23eb409d391d26a63a991f42816083ea9f22d1e0da95b') {
    throw 'The regenerated profile differs from the reference.'
}

$proofs = @{}
foreach ($arm in @('o2','o3')) {
    $image = Join-Path $work "core-$arm.exe"
    $digest = (Get-FileHash -LiteralPath $image).Hash.ToLowerInvariant()
    if ($digest -ne $envReport.optimizationArms.$arm.exeSha256) { throw 'The measured image differs.' }
    $proofs[$arm] = (Get-FileHash -LiteralPath (Join-Path $out "regression-$arm.csv")).Hash.ToLowerInvariant()
}
if ($proofs.o2 -ne $proofs.o3) { throw 'The syntax trees or incremental edit results differ.' }

$round = 0
$trials = foreach ($arm in @('o2','o3','o3','o2','o3','o2','o2','o3')) {
    $round++
    $deadline = [DateTimeOffset]::UtcNow.AddSeconds(60)
    do {
        $before = @(Get-RoveHostCpu -Samples 3)
        $admitted = ($before.Count -eq 3 -and ($before | Measure-Object -Maximum).Maximum -le 15)
    } while (-not $admitted -and [DateTimeOffset]::UtcNow -lt $deadline)
    if (-not $admitted) { throw "The runner was not idle before round $round." }
    Push-Location -LiteralPath $work
    try {
        $samples = @(& (Join-Path $work "core-$arm.exe") contiguous)
        if ($LASTEXITCODE -ne 0 -or $samples.Count -ne 9) { throw "Invalid round $round." }
        $samples | Set-Content -LiteralPath (Join-Path $out "round-$round.csv")
    } finally { Pop-Location }
    [ordered]@{number=$round; variant=$arm; cpuBefore=$before; samples=$samples.Count}
}
[ordered]@{ regressionSha256=$proofs.o2; trials=$trials } |
    ConvertTo-Json -Depth 6 | Set-Content -LiteralPath (Join-Path $out 'trials.json')

