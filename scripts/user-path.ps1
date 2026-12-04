param(
    [Parameter(Mandatory = $true)][string]$Bin,
    [Parameter(Mandatory = $true)][ValidateSet('install', 'uninstall')][string]$Action
)

$ErrorActionPreference = 'Stop'
$key = [Microsoft.Win32.Registry]::CurrentUser.CreateSubKey('Environment')
try {
    $raw = $key.GetValue('Path', '', [Microsoft.Win32.RegistryValueOptions]::DoNotExpandEnvironmentNames)
    $parts = $raw.Split(';')
    $target = $Bin.TrimEnd('\', '/')
    $matchesTarget = {
        $expanded = [Environment]::ExpandEnvironmentVariables($_.Trim().Trim('"')).TrimEnd('\', '/')
        [string]::Equals($expanded, $target, [StringComparison]::OrdinalIgnoreCase)
    }
    $kept = @($parts | Where-Object { -not (& $matchesTarget) })
    if ($Action -eq 'install') {
        if ($kept.Count -lt $parts.Count) { return }
        $newPath = if (-not $raw -or $raw.EndsWith(';')) { $raw + $Bin } else { $raw + ';' + $Bin }
        if ($newPath.Length -ge 32767) { throw 'User PATH is too long to append QuanY.' }
    } else {
        if ($kept.Count -eq $parts.Count) { return }
        $newPath = $kept -join ';'
    }
    $key.SetValue('Path', $newPath, [Microsoft.Win32.RegistryValueKind]::ExpandString)
} finally {
    $key.Dispose()
}
