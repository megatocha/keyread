#!/usr/bin/env pwsh
# Quiet `up -d --build`: builds the image showing only the cargo-bar
# progress lines, warnings/errors and the outcome, then starts the stack.
# BuildKit step spam ([internal], resolve, CACHED, ...) is hidden; on
# failure the full log is dumped so nothing is lost.
# Extra arguments are forwarded to `docker compose build`.
$out = @(docker compose build @args 2>&1)
$code = $LASTEXITCODE
$shown = @($out | Where-Object { "$_" -match 'progress |Finished |error|warning|ERROR|FAIL|fail' })
if ($shown.Count -gt 0) { $shown | ForEach-Object { "$_" } }
if ($code -ne 0) {
    Write-Host '--- build failed, full log: ---'
    $out | ForEach-Object { "$_" }
    exit $code
}
Write-Host '--- build ok, starting: ---'
docker compose up -d
exit $LASTEXITCODE
