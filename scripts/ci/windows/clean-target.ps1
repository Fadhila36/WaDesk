# Leaves only compiled dependencies in target\, so the saved cache stays small.
& (Join-Path $PSScriptRoot 'cargo.ps1') clean --locked --package wadesk
& (Join-Path $PSScriptRoot 'cargo.ps1') clean --locked --package wadesk --release
. (Join-Path $PSScriptRoot 'common.ps1')
foreach ($kind in 'debug', 'release') {
    $folder = Join-Path $Root "target\$kind\incremental"
    if (Test-Path $folder) { Remove-Item -Recurse -Force $folder }
}
