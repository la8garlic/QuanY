# Assemble a user-level NSIS installer, optionally with the single-file portable executable.
# License texts are embedded by Vite into the binary.
param([switch]$InstallerOnly)

$ErrorActionPreference = 'Stop'
$meta = cargo metadata --locked --no-deps --format-version 1 | ConvertFrom-Json
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
$version = $meta.packages[0].version
$exe = Join-Path $meta.target_directory 'release/quany.exe'
if ((Get-Item $exe).VersionInfo.ProductVersion -ne $version) { throw 'EXE version does not match Cargo.toml' }

$output = if ($InstallerOnly) { 'release/installer' } else { 'release/distribution' }
$dir = [IO.Directory]::CreateDirectory((Join-Path $PWD $output)).FullName
$setup = Join-Path $dir 'QuanY-Setup.exe'
$tauri = Join-Path $PWD 'node_modules/.bin/tauri.cmd'
$tauriConfig = [IO.File]::ReadAllText((Join-Path $PWD 'tauri.conf.json'), [Text.UTF8Encoding]::new($false)) | ConvertFrom-Json
$productName = $tauriConfig.productName

# NSIS patches the bundle marker in its input EXE. Stage a fresh copy so Cargo's cached
# executable stays portable across consecutive builds and distributions.
$stagingParent = [IO.Directory]::CreateDirectory((Join-Path $PWD 'release/nsis-build')).FullName
$staging = [IO.Directory]::CreateDirectory((Join-Path $stagingParent ([IO.Path]::GetRandomFileName()))).FullName
$previousTarget = $env:CARGO_TARGET_DIR
try {
    $stagedRelease = [IO.Directory]::CreateDirectory((Join-Path $staging 'release')).FullName
    Copy-Item -LiteralPath $exe -Destination (Join-Path $stagedRelease 'quany.exe')
    $env:CARGO_TARGET_DIR = $staging
    & $tauri bundle --bundles nsis --no-sign --ci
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

$portable = Join-Path $dir 'QuanY.exe'
Copy-Item -LiteralPath $exe -Destination $portable -Force

$checksums = [System.Collections.Generic.List[string]]::new()
foreach ($entry in @(
    @{ Name = 'QuanY-Setup.exe'; Path = $setup },
    @{ Name = 'QuanY.exe'; Path = $portable }
)) {
    $hasher = [Security.Cryptography.SHA256]::Create()
    $stream = [IO.File]::OpenRead($entry.Path)
    try {
        $sha = [BitConverter]::ToString($hasher.ComputeHash($stream)).Replace('-', '').ToLowerInvariant()
    } finally {
        $stream.Dispose()
        $hasher.Dispose()
    }
    $checksums.Add("$sha  $($entry.Name)")
    Write-Output "$($entry.Name)  SHA256=$sha"
}
[IO.File]::WriteAllText((Join-Path $dir 'SHA256SUMS.txt'), ($checksums -join [char]10) + [char]10)
