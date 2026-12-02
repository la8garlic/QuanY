# Sign a verified QuanY-Setup.exe offline and generate Tauri updater latest.json.
# The private key never leaves the maintainer's machine.
param(
    [Parameter(Mandatory = $true)]
    [string]$KeyPath,
    [string]$SetupPath = 'release-download\QuanY-Setup.exe',
    [string]$OutDir = '',
    [string]$Version = '',
    [string]$Notes = '',
    [string]$NotesFile = '',
    [string]$Repo = 'la8garlic/QuanY'
)

$ErrorActionPreference = 'Stop'

$setup = (Resolve-Path -LiteralPath $SetupPath).Path
$key = (Resolve-Path -LiteralPath $KeyPath).Path
$productVersion = (Get-Item -LiteralPath $setup).VersionInfo.ProductVersion
if (-not $productVersion) { throw "Could not read ProductVersion from $setup" }
if (-not $Version) {
    $Version = $productVersion
} elseif ($Version -ne $productVersion) {
    throw "Version mismatch: requested $Version, installer ProductVersion is $productVersion"
}

if ($NotesFile) {
    $Notes = [IO.File]::ReadAllText((Resolve-Path -LiteralPath $NotesFile).Path, [Text.UTF8Encoding]::new($false)).Trim()
}

$tauri = Join-Path $PWD 'node_modules\.bin\tauri.cmd'
if (-not (Test-Path -LiteralPath $tauri)) {
    throw 'Missing node_modules/.bin/tauri.cmd. Run npm ci first.'
}

$sigPath = "$setup.sig"
if (Test-Path -LiteralPath $sigPath) {
    Remove-Item -LiteralPath $sigPath -Force
}

& $tauri signer sign -f $key --app-version $Version $setup
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
if (-not (Test-Path -LiteralPath $sigPath)) {
    throw "Expected signature file was not created: $sigPath"
}

$signature = [IO.File]::ReadAllText($sigPath, [Text.UTF8Encoding]::new($false)).Trim()
if (-not $signature) { throw 'Generated signature is empty.' }

$manifest = [ordered]@{
    version   = $Version
    notes     = $Notes
    pub_date  = [DateTime]::UtcNow.ToString('yyyy-MM-ddTHH:mm:ssZ')
    platforms = [ordered]@{
        'windows-x86_64' = [ordered]@{
            signature = $signature
            url       = "https://github.com/$Repo/releases/download/v$Version/QuanY-Setup.exe"
        }
    }
}

$targetDir = if ($OutDir) { [IO.Directory]::CreateDirectory($OutDir).FullName } else { Split-Path -Parent $setup }
$manifestPath = Join-Path $targetDir 'latest.json'
$json = ($manifest | ConvertTo-Json -Depth 5) -replace "`r`n", "`n"
[IO.File]::WriteAllText($manifestPath, $json + "`n", [Text.UTF8Encoding]::new($false))
Write-Output "Generated $manifestPath for v$Version"
