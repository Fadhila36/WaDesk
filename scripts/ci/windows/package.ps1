# Builds the installer and the portable ZIP from target\release\wadesk.exe.
. (Join-Path $PSScriptRoot 'common.ps1')

$version = Get-Version
$exe = Join-Path $Root 'target\release\wadesk.exe'
$built = (Get-Item $exe).VersionInfo.ProductVersion
if ($built -ne $version) { throw "wadesk.exe has version '$built', expected '$version'" }
New-Item -ItemType Directory -Force $Assets | Out-Null

Invoke-Native "$env:INNO_DIR\ISCC.exe" @('/Qp', "/O$Assets", (Join-Path $Root 'installer\windows\wadesk.iss'))
$setup = Join-Path $Assets "WaDesk-Setup-$version-x86_64.exe"
if (-not (Test-Path $setup)) { throw "Inno Setup did not create $setup" }

$files = $exe, (Join-Path $Root 'assets\icon.ico'), (Join-Path $Root 'README.md')
Compress-Archive -Path $files -DestinationPath (Join-Path $Assets "WaDesk-$version-Windows-x86_64.zip")
Get-ChildItem $Assets | Select-Object Name, Length
