# Runs the pinned cargo and fails the step when cargo fails.
. (Join-Path $PSScriptRoot 'common.ps1')

$env:PATH = "$env:CARGO_HOME\bin;$env:PATH"
Push-Location $Root
try { Invoke-Native 'cargo' $args } finally { Pop-Location }
