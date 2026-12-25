<#
 Build the programs and the installer, which updates use too. Nothing is uploaded.
 The result is dist\ettin-<version>-setup.exe, the name that updates look for.
 The test builds in target\debug are deleted at the end, so the next one takes longer.
 It needs Inno Setup 6, for example from: winget install JRSoftware.InnoSetup
#>
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$version = (Select-String -LiteralPath "$root\Cargo.toml" -Pattern '^version = "([^"]+)"' | Select-Object -First 1).Matches[0].Groups[1].Value
$stage = Join-Path $root 'target\installer'
$release = Join-Path $root 'target\release'
$compiler = "$env:LOCALAPPDATA\Programs\Inno Setup 6\ISCC.exe", "${env:ProgramFiles(x86)}\Inno Setup 6\ISCC.exe" | Where-Object { Test-Path -LiteralPath $_ } | Select-Object -First 1
if (-not $compiler) { throw 'Inno Setup 6 is missing.' }

# Cargo reports progress on the error stream, which is not a failure
$ErrorActionPreference = 'Continue'
# Paths of this computer would otherwise end up in the messages of the programs
$env:RUSTFLAGS = "--remap-path-prefix=$env:USERPROFILE=~ --remap-path-prefix=$root=ettin"
cargo build --release --locked --bin ettin --bin ettin-ui --manifest-path (Join-Path $root 'Cargo.toml')
$built = $LASTEXITCODE
Remove-Item Env:RUSTFLAGS
$ErrorActionPreference = 'Stop'
if ($built -ne 0) { throw 'The build failed.' }

if (Test-Path -LiteralPath $stage) { Remove-Item -LiteralPath $stage -Recurse -Force }
[void][IO.Directory]::CreateDirectory($stage)
foreach ($file in "$release\ettin.exe", "$release\ettin-ui.exe", "$root\README.md", "$root\LICENSE", "$root\assets\font\OFL.txt") { Copy-Item -LiteralPath $file -Destination $stage }
$said = & "$stage\ettin.exe" --version
if ($said -ne "ettin $version") { throw "The program calls itself '$said' instead of 'ettin $version'." }
& $compiler /Qp "/DVersion=$version" "/DSource=$stage" "/DOutput=$root\dist" "$PSScriptRoot\installer.iss"
if ($LASTEXITCODE -ne 0) { throw 'The installer could not be compiled.' }
$installer = "$root\dist\ettin-$version-setup.exe"
# Cargo never removes old test builds, which grew to more than 60 GB in three days
$ErrorActionPreference = 'Continue'
cargo clean --profile dev --manifest-path (Join-Path $root 'Cargo.toml')
$ErrorActionPreference = 'Stop'
Write-Host "Wrote $installer"
Write-Host "SHA-256 $((Get-FileHash -LiteralPath $installer -Algorithm SHA256).Hash.ToLower())"
