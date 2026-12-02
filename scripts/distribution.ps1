# Assemble both the user-level NSIS installer and the single-file portable executable.
# License texts are embedded by Vite into the binary.
$ErrorActionPreference = 'Stop'
$meta = cargo metadata --locked --no-deps --format-version 1 | ConvertFrom-Json
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
$version = $meta.packages[0].version
$exe = Join-Path $meta.target_directory 'release/quany.exe'
if ((Get-Item $exe).VersionInfo.ProductVersion -ne $version) { throw 'EXE version does not match Cargo.toml' }

$dir = [IO.Directory]::CreateDirectory((Join-Path $PWD 'release/distribution')).FullName
$portable = Join-Path $dir 'QuanY.exe'
# Copy the portable executable before NSIS bundling patches the binary with bundle-type metadata.
Copy-Item -LiteralPath $exe -Destination $portable -Force

$tauri = Join-Path $PWD 'node_modules/.bin/tauri.cmd'
& $tauri bundle --bundles nsis --no-sign --ci
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

$tauriConfig = [IO.File]::ReadAllText((Join-Path $PWD 'tauri.conf.json'), [Text.UTF8Encoding]::new($false)) | ConvertFrom-Json
$productName = $tauriConfig.productName
$builtSetup = Join-Path $meta.target_directory "release/bundle/nsis/${productName}_${version}_x64-setup.exe"
if (-not (Test-Path -LiteralPath $builtSetup)) { throw "Missing NSIS installer: $builtSetup" }
if ((Get-Item -LiteralPath $builtSetup).VersionInfo.ProductVersion -ne $version) { throw 'Installer version does not match Cargo.toml' }

$setup = Join-Path $dir 'QuanY-Setup.exe'
Copy-Item -LiteralPath $builtSetup -Destination $setup -Force

$checksums = [System.Collections.Generic.List[string]]::new()
foreach ($entry in @(
    @{ Name = 'QuanY-Setup.exe'; Path = $setup },
    @{ Name = 'QuanY.exe'; Path = $portable }
)) {
    $sha = (Get-FileHash -LiteralPath $entry.Path -Algorithm SHA256).Hash.ToLowerInvariant()
    $checksums.Add("$sha  $($entry.Name)")
    Write-Output "$($entry.Name)  SHA256=$sha"
}
[IO.File]::WriteAllText((Join-Path $dir 'SHA256SUMS.txt'), ($checksums -join [char]10) + [char]10)
