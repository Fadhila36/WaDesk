# Dot-sourced by the other Windows scripts. Works in Windows PowerShell 5.1.
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version 2
$ProgressPreference = 'SilentlyContinue'

$Root = (Resolve-Path (Join-Path $PSScriptRoot '..\..\..')).Path
$Workspace = Join-Path $Root 'ci-workspace'
$Assets = Join-Path $Workspace 'assets\windows'

$Pins = @{}
foreach ($line in Get-Content (Join-Path $Root 'scripts\ci\versions.env')) {
    if ($line -match '^([A-Z0-9_]+)=(.+)$') { $Pins[$Matches[1]] = $Matches[2] }
}

function Invoke-Native([string]$Program, [string[]]$Arguments) {
    & $Program @Arguments
    if ($LASTEXITCODE -ne 0) { throw "$Program failed with exit code $LASTEXITCODE" }
}

function Get-VerifiedFile([string]$Url, [string]$Sha256, [string]$Path) {
    [Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12
    Invoke-WebRequest -UseBasicParsing -Uri $Url -OutFile $Path
    $actual = (Get-FileHash -Algorithm SHA256 -LiteralPath $Path).Hash
    if ($actual -ne $Sha256) {
        Remove-Item -LiteralPath $Path
        throw "Checksum mismatch for ${Url}: expected $Sha256, got $actual"
    }
}

function Get-Version {
    (Get-Content (Join-Path $Workspace 'version\version.txt') -TotalCount 1).Trim()
}
