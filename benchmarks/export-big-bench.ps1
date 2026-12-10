param(
    [string]$RunRoot = (Join-Path $env:LOCALAPPDATA 'MartekoBenchmarks\runs\20261210-184401-3eaa8f3-delta'),
    [string]$CoveragePath = (Join-Path $env:LOCALAPPDATA 'MartekoBenchmarks\coverage.jsonl')
)
$ErrorActionPreference = 'Stop'
$repo = Split-Path -Parent $MyInvocation.MyCommand.Path
$latest = @{}
$coverage = Get-Content -LiteralPath $CoveragePath | Where-Object { $_ } | ForEach-Object { $_ | ConvertFrom-Json }
foreach ($group in ($coverage | Where-Object run_id -eq '20261210-184401-3eaa8f3-delta' | Group-Object scenario_id)) {
    $latest[$group.Name] = @($group.Group)[-1]
}
if ($latest.Count -ne 62 -or @($latest.Values | Where-Object result_status -ne 'tested-big-bench').Count) {
    throw 'The benchmark archive does not show all 62 scenarios as successful.'
}
$measurements = Import-Csv -LiteralPath (Join-Path $RunRoot 'measurements.csv')
$rows = @(
    foreach ($row in $measurements) {
        if ($latest.ContainsKey($row.scenario_id) -and
            [IO.Path]::GetFileName($latest[$row.scenario_id].evidence_log) -eq $row.log) {
            $row
        }
    }
)
if ($rows.Count -ne 384) { throw "Expected 384 final metric rows, found $($rows.Count)." }

$bigFields = @(
    'scenario_id','platform','backend','workload','visitors','marteko_requests_per_second','baseline_requests_per_second','ratio',
    'marteko_p50_us','marteko_p99_us','marteko_max_us','baseline_p50_us','baseline_p99_us','baseline_max_us',
    'marteko_cpu_us_per_request','baseline_cpu_us_per_request','marteko_memory_mb','baseline_memory_mb',
    'rounds','warmup_seconds','measure_seconds','source_patch','log'
)
$rows | Select-Object $bigFields | Export-Csv -LiteralPath (Join-Path $repo 'results-big-bench.csv') -NoTypeInformation -Encoding utf8

$header = 'task,visitors,server,requests per second,half waits (us),99% waits (us),longest wait (us),memory (MB)'
function LegacyLines($source) {
    $lines = [System.Collections.Generic.List[string]]::new()
    foreach ($row in $source) {
        $lines.Add("$($row.workload),$($row.visitors),Marteko,$([math]::Round([double]$row.marteko_requests_per_second)),$($row.marteko_p50_us),$($row.marteko_p99_us),$($row.marteko_max_us),$($row.marteko_memory_mb)")
        $lines.Add("$($row.workload),$($row.visitors),.NET,$([math]::Round([double]$row.baseline_requests_per_second)),$($row.baseline_p50_us),$($row.baseline_p99_us),$($row.baseline_max_us),$($row.baseline_memory_mb)")
    }
    return $lines
}

$profiles = @(
    @{ Platform='Windows 11'; Backend='SQLite'; File='results.csv'; Merge=$true },
    @{ Platform='Ubuntu 24.04 WSL2'; Backend='SQLite'; File='results-linux.csv'; Merge=$true },
    @{ Platform='Windows 11'; Backend='MartekoDB local'; File='results-marteko.csv'; Merge=$false },
    @{ Platform='Ubuntu 24.04 WSL2'; Backend='MartekoDB local'; File='results-linux-marteko.csv'; Merge=$false },
    @{ Platform='Windows 11'; Backend='MartekoDB server'; File='results-marteko-server.csv'; Merge=$false },
    @{ Platform='Ubuntu 24.04 WSL2'; Backend='MartekoDB server'; File='results-linux-marteko-server.csv'; Merge=$false },
    @{ Platform='Windows 11'; Backend='PostgreSQL 17'; File='results-postgres.csv'; Merge=$false },
    @{ Platform='Ubuntu 24.04 WSL2'; Backend='PostgreSQL 17'; File='results-linux-postgres.csv'; Merge=$false },
    @{ Platform='Windows 11'; Backend='SQL Server 2022 Developer'; File='results-sql-server.csv'; Merge=$false },
    @{ Platform='Ubuntu 24.04 WSL2'; Backend='SQL Server 2022 Developer'; File='results-linux-sql-server.csv'; Merge=$false },
    @{ Platform='Windows 11'; Backend='MongoDB 9.0'; File='results-mongodb.csv'; Merge=$false },
    @{ Platform='Ubuntu 24.04 WSL2'; Backend='MongoDB 9.0'; File='results-linux-mongodb.csv'; Merge=$false }
)
$replaceTasks = @('db one','db 20','db store','db set below','db remove below','far','far slow')
foreach ($profile in $profiles) {
    $selected = @($rows | Where-Object { $_.platform -eq $profile.Platform -and $_.backend -eq $profile.Backend })
    $databaseRows = @($selected | Where-Object { $_.workload -like 'db *' })
    if ($databaseRows.Count -ne 30) { throw "Incomplete profile for $($profile.Platform) / $($profile.Backend)." }
    $outputPath = Join-Path $repo $profile.File
    $newLines = @(LegacyLines $databaseRows)
    if ($profile.Merge) {
        $newLines += @(LegacyLines @($selected | Where-Object { $_.workload -in @('far','far slow') }))
        $kept = @(Import-Csv -LiteralPath $outputPath | Where-Object { $_.task -notin $replaceTasks })
        $oldLines = @($kept | ForEach-Object {
            "$($_.task),$($_.visitors),$($_.server),$($_.'requests per second'),$($_.'half waits (us)'),$($_.'99% waits (us)'),$($_.'longest wait (us)'),$($_.'memory (MB)')"
        })
        [IO.File]::WriteAllLines($outputPath, @($header) + $oldLines + $newLines, [Text.UTF8Encoding]::new($false))
    } else {
        [IO.File]::WriteAllLines($outputPath, @($header) + $newLines, [Text.UTF8Encoding]::new($false))
    }
}
Write-Output "Exported $($rows.Count) verified Big Bench rows and refreshed all 12 platform/backend data files."
