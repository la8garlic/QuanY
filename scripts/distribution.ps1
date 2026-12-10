# Assemble the per-user NSIS installer that is the only distributed artefact.
# License texts are embedded by Vite into the binary.
param([switch]$InstallerOnly, [switch]$CliBuilt)

$ErrorActionPreference = 'Stop'
[Console]::OutputEncoding = [Text.Encoding]::UTF8
$packageVersion = (Get-Content -Raw -LiteralPath (Join-Path $PWD 'package.json') | ConvertFrom-Json).version
$tauriVersion = (Get-Content -Raw -LiteralPath (Join-Path $PWD 'tauri.conf.json') | ConvertFrom-Json).version
$cargoFiles = @('Cargo.toml') + @(Get-ChildItem -LiteralPath (Join-Path $PWD 'crates') -Filter Cargo.toml -File -Recurse | ForEach-Object { $_.FullName })
$cargoVersions = foreach ($file in $cargoFiles) {
    $cargoText = Get-Content -Raw -LiteralPath $file
    if ($cargoText -notmatch '(?ms)^\[package\]\s*.*?^version\s*=\s*"([^"]+)"') { throw "Missing package version in $file" }
    [pscustomobject]@{ File = $file; Version = $Matches[1] }
}
$versions = @($packageVersion, $tauriVersion) + @($cargoVersions | ForEach-Object { $_.Version })
if ($versions.Count -ne 6 -or @($versions | Select-Object -Unique).Count -ne 1) {
    throw "package.json, tauri.conf.json, and all four Cargo.toml package versions must match: $($versions -join ', ')"
}
$meta = cargo metadata --locked --no-deps --format-version 1 | ConvertFrom-Json
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
$version = ($meta.packages | Where-Object name -eq 'quany').version
$exe = Join-Path $meta.target_directory 'release/quany.exe'
if ((Get-Item $exe).VersionInfo.ProductVersion -ne $version) { throw 'EXE version does not match Cargo.toml' }

if (-not $CliBuilt) {
    cargo build -p quany-cli --release --locked
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
}
$cli = Join-Path $meta.target_directory 'release/quany-cli.exe'

$output = if ($InstallerOnly) { 'release/installer' } else { 'release/distribution' }
$dir = [IO.Directory]::CreateDirectory((Join-Path $PWD $output)).FullName
$setup = Join-Path $dir 'QuanY-Setup.exe'

# The portable executable is no longer produced. Drop anything an older run left behind so the
# output directory only ever holds the installer and its checksum.
foreach ($stale in @('QuanY.exe', 'SHA256SUMS.txt')) {
    $stalePath = Join-Path $dir $stale
    if (Test-Path -LiteralPath $stalePath) { Remove-Item -LiteralPath $stalePath -Force }
}
$tauri = Join-Path $PWD 'node_modules/.bin/tauri.cmd'
$tauriConfig = [IO.File]::ReadAllText((Join-Path $PWD 'tauri.conf.json'), [Text.UTF8Encoding]::new($false)) | ConvertFrom-Json
$productName = $tauriConfig.productName

# NSIS patches the bundle marker in its input EXE. Stage a fresh copy so Cargo's cached
# executable stays reusable across consecutive builds and distributions.
$stagingParent = [IO.Directory]::CreateDirectory((Join-Path $PWD 'release/nsis-build')).FullName
$staging = [IO.Directory]::CreateDirectory((Join-Path $stagingParent ([IO.Path]::GetRandomFileName()))).FullName
$previousTarget = $env:CARGO_TARGET_DIR
try {
    $stagedRelease = [IO.Directory]::CreateDirectory((Join-Path $staging 'release')).FullName
    Copy-Item -LiteralPath $exe -Destination (Join-Path $stagedRelease 'quany.exe')
    $stagedCli = Join-Path $stagedRelease 'quany-cli.exe'
    Copy-Item -LiteralPath $cli -Destination $stagedCli
    $bundleConfig = Join-Path $staging 'cli.conf.json'
    $resources = @{}
    $resources[$stagedCli] = 'bin/quany.exe'
    $override = @{ bundle = @{ resources = $resources } } | ConvertTo-Json -Depth 4
    [IO.File]::WriteAllText($bundleConfig, $override)
    $env:CARGO_TARGET_DIR = $staging
    & $tauri bundle --config $bundleConfig --bundles nsis --no-sign --ci
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
    $builtSetup = Join-Path $stagedRelease "bundle/nsis/${productName}_${version}_x64-setup.exe"
    if ((Get-Item -LiteralPath $builtSetup).VersionInfo.ProductVersion -ne $version) { throw 'Installer version does not match Cargo.toml' }
    Copy-Item -LiteralPath $builtSetup -Destination $setup -Force
} finally {
    $env:CARGO_TARGET_DIR = $previousTarget
    if ([IO.Path]::GetDirectoryName($staging) -eq $stagingParent) {
        Remove-Item -LiteralPath $staging -Recurse -Force
    }
}

if ($InstallerOnly) {
    Write-Output $setup
    return
}

$hasher = [Security.Cryptography.SHA256]::Create()
$stream = [IO.File]::OpenRead($setup)
try {
    $sha = [BitConverter]::ToString($hasher.ComputeHash($stream)).Replace('-', '').ToLowerInvariant()
} finally {
    $stream.Dispose()
    $hasher.Dispose()
}
Write-Output "QuanY-Setup.exe  SHA256=$sha"
[IO.File]::WriteAllText((Join-Path $dir 'SHA256SUMS.txt'), "$sha  QuanY-Setup.exe" + [char]10)
