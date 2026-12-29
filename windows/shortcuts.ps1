# Ajoute Lucarne au Bureau et au menu Démarrer (donc à la recherche Windows), pour l'utilisateur courant.
$ErrorActionPreference = 'Stop'
$app = Join-Path $PSScriptRoot 'lucarne.exe'
if (-not (Test-Path $app)) { $app = Join-Path $PSScriptRoot 'target\release\lucarne.exe' }
$icon = Join-Path $PSScriptRoot 'lucarne.ico'
$shell = New-Object -ComObject WScript.Shell
foreach ($folder in [Environment]::GetFolderPath('Desktop'), [Environment]::GetFolderPath('Programs')) {
    $link = $shell.CreateShortcut((Join-Path $folder 'Lucarne.lnk'))
    $link.TargetPath = $app
    $link.WorkingDirectory = Split-Path $app
    if (Test-Path $icon) { $link.IconLocation = $icon }
    $link.Description = "L'iPhone en webcam"
    $link.Save()
    Write-Host "$folder\Lucarne.lnk -> $($link.TargetPath)"
}
