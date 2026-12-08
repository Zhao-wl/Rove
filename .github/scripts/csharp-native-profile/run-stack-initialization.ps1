$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'host-cpu.ps1')
$root = $env:GITHUB_WORKSPACE
$out = Join-Path $root 'reduction-results'
$null = New-Item -ItemType Directory -Path $out
$arms = @{}
foreach ($arm in @('reference','usedLinks')) {
    $dir = Join-Path $root "reduction-$arm"
    $work = Join-Path $env:RUNNER_TEMP "rove-reduction-$arm"
    $metadata = Get-Content -LiteralPath (Join-Path $dir 'environment.json') -Raw | ConvertFrom-Json
    $probe = Join-Path $work 'reduction-bench.exe'
    if ($metadata.reductionProbe -ne $arm -or (Get-FileHash -LiteralPath $probe).Hash -ine $metadata.reductionBenchSha256) {
        throw "Unexpected $arm benchmark binary."
    }
    $arms[$arm] = @{
        exe=$probe; work=$work; env=$metadata
        events=(Get-FileHash -LiteralPath (Join-Path $dir 'reduction-regression.csv')).Hash.ToLowerInvariant()
    }
}
if ($arms.reference.events -ne $arms.usedLinks.events) { throw 'AST or incremental parse fingerprint changed.' }
if ($arms.reference.env.profileSha256 -ne 'b7281c493dc4ce6f3ac23eb409d391d26a63a991f42816083ea9f22d1e0da95b' -or
    $arms.reference.env.originalStackSha256 -ne $arms.usedLinks.env.originalStackSha256 -or
    $arms.usedLinks.env.compiledStackSha256 -eq $arms.reference.env.compiledStackSha256) {
    throw 'The native control or isolated source change differs.'
}

$round = 0
$trials = foreach ($arm in @('reference','usedLinks','usedLinks','reference','usedLinks','reference','reference','usedLinks')) {
    $round++
    $deadline = [DateTimeOffset]::UtcNow.AddSeconds(60)
    do {
        $before = @(Get-RoveHostCpu -Samples 3)
        $admitted = ($before.Count -eq 3 -and ($before | Measure-Object -Maximum).Maximum -le 15)
    } while (-not $admitted -and [DateTimeOffset]::UtcNow -lt $deadline)
    if (-not $admitted) { throw "The runner was not idle before round $round." }
    Push-Location -LiteralPath $arms[$arm].work
    try {
        $bench = $arms[$arm].exe
        $samples = @(& $bench contiguous)
        if ($LASTEXITCODE -ne 0 -or $samples.Count -ne 9) { throw "Round $round did not produce nine samples." }
        $samples | Set-Content -LiteralPath (Join-Path $out "round-$round.csv")
    } finally { Pop-Location }
    [ordered]@{number=$round; variant=$arm; cpuBefore=$before; samples=$samples.Count}
}
[ordered]@{ regressionSha256=$arms.reference.events; trials=$trials } |
    ConvertTo-Json -Depth 6 | Set-Content -LiteralPath (Join-Path $out 'trials.json')

