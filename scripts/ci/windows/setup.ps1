# Applies the pipeline version, then installs the pinned Rust toolchain and Inno Setup.
# CARGO_HOME, RUSTUP_HOME and INNO_DIR come from .circleci/config.yml.
. (Join-Path $PSScriptRoot 'common.ps1')

$sha = (Get-Content (Join-Path $Workspace 'version\sha.txt') -TotalCount 1).Trim()
$head = (& git -C $Root rev-parse HEAD)
if ($head -ne $sha) { throw 'This checkout is not the commit the version was made for' }
Copy-Item -Path (Join-Path $Workspace 'version\files\*') -Destination $Root -Recurse -Force
Write-Host "Version $(Get-Version)"

$downloads = Join-Path ([IO.Path]::GetTempPath()) 'wadesk-ci'
New-Item -ItemType Directory -Force $downloads | Out-Null

$rustup = Join-Path $downloads 'rustup-init.exe'
Get-VerifiedFile "https://static.rust-lang.org/rustup/archive/$($Pins.RUSTUP_VERSION)/x86_64-pc-windows-msvc/rustup-init.exe" `
    $Pins.RUSTUP_SHA256_WINDOWS_X64 $rustup
# The image has its own Rust; this one lives in separate folders.
$env:RUSTUP_INIT_SKIP_PATH_CHECK = 'yes'
Invoke-Native $rustup @('-y', '--no-modify-path', '--profile', 'minimal', '--default-toolchain', $Pins.RUST_VERSION)
Invoke-Native "$env:CARGO_HOME\bin\rustc.exe" @('--version')

$inno = Join-Path $downloads 'innosetup.exe'
$tag = 'is-' + $Pins.INNO_VERSION.Replace('.', '_')
Get-VerifiedFile "https://github.com/jrsoftware/issrc/releases/download/$tag/innosetup-$($Pins.INNO_VERSION).exe" `
    $Pins.INNO_SHA256 $inno
$arguments = '/VERYSILENT', '/SUPPRESSMSGBOXES', '/NORESTART', '/CURRENTUSER', "/DIR=$env:INNO_DIR"
$process = Start-Process -FilePath $inno -ArgumentList $arguments -Wait -PassThru
if ($process.ExitCode -ne 0) { throw "Inno Setup installation failed with exit code $($process.ExitCode)" }
if (-not (Test-Path "$env:INNO_DIR\ISCC.exe")) { throw 'ISCC.exe was not installed' }
