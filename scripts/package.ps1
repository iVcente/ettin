<#
 Build the programs and pack them for a release. Nothing is uploaded.
 The result is dist\ettin-<version>-win-x64.zip, the name that updates look for.
#>
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$version = (Select-String -LiteralPath "$root\Cargo.toml" -Pattern '^version = "([^"]+)"' | Select-Object -First 1).Matches[0].Groups[1].Value
$stage = Join-Path $root "dist\ettin-$version-win-x64"
$release = Join-Path $root 'target\release'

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
foreach ($file in "$release\ettin.exe", "$release\ettin-ui.exe", "$root\README.md") { Copy-Item -LiteralPath $file -Destination $stage }
if (Test-Path -LiteralPath "$root\LICENSE") { Copy-Item -LiteralPath "$root\LICENSE" -Destination $stage }
$said = & "$stage\ettin.exe" --version
if ($said -ne "ettin $version") { throw "The program calls itself '$said' instead of 'ettin $version'." }
Compress-Archive -Path "$stage\*" -DestinationPath "$stage.zip" -Force
Write-Host "Wrote $stage.zip"
Write-Host "SHA-256 $((Get-FileHash -LiteralPath "$stage.zip" -Algorithm SHA256).Hash.ToLower())"
