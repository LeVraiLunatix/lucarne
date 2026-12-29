# Installe la caméra virtuelle « Lucarne » dans Windows 11 (droits administrateur).
#   .\install-camera.ps1          installer ou mettre à jour
#   .\install-camera.ps1 -Remove  désinstaller
param([switch]$Remove, [switch]$Elevated)
$ErrorActionPreference = 'Stop'

# Le rôle, pas le nom du groupe : il est traduit (« Administrateurs »).
$identity = [Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()
$admin = $identity.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)
if (-not $admin) {
    # Une seule relance, jamais en boucle.
    if ($Elevated) {
        Write-Host 'Droits administrateur refusés : rien n''a été installé.' -ForegroundColor Red
        Start-Sleep -Seconds 8
        exit 1
    }
    $arguments = "-NoProfile -ExecutionPolicy Bypass -File `"$PSCommandPath`" -Elevated"
    if ($Remove) { $arguments += ' -Remove' }
    Start-Process powershell -Verb RunAs -Wait -ArgumentList $arguments
    return
}

try {
    $folder = Join-Path $env:ProgramFiles 'Lucarne'
    $installed = Join-Path $folder 'lucarne_vcam.dll'
    $plugin = Join-Path $env:ProgramData 'obs-studio\plugins\lucarne_obs'
    # Windows garde la DLL ouverte tant que son service caméra tourne (il redémarre à la demande).
    Stop-Service FrameServer, FrameServerMonitor -Force -ErrorAction SilentlyContinue

    if ($Remove) {
        # D'abord la retirer de la liste des caméras, sinon elle y reste, cassée.
        $app = Join-Path $PSScriptRoot 'lucarne.exe'
        if (-not (Test-Path $app)) { $app = Join-Path $PSScriptRoot 'target\release\lucarne.exe' }
        if (Test-Path $app) { Start-Process $app --remove-camera -Wait }
        if (Test-Path $installed) {
            $result = Start-Process regsvr32 -ArgumentList "/s /u `"$installed`"" -Wait -PassThru
            if ($result.ExitCode -ne 0) { throw "regsvr32 a échoué ($($result.ExitCode))" }
            Remove-Item $installed -Confirm:$false
        }
        if (Test-Path $plugin) { Remove-Item $plugin -Recurse -Confirm:$false }
        return
    }

    # À côté du script (version téléchargée) ou dans le dossier de compilation.
    $source = Join-Path $PSScriptRoot 'lucarne_vcam.dll'
    if (-not (Test-Path $source)) { $source = Join-Path $PSScriptRoot 'target\release\lucarne_vcam.dll' }
    New-Item -ItemType Directory -Force $folder | Out-Null
    Copy-Item $source $installed -Force
    $result = Start-Process regsvr32 -ArgumentList "/s `"$installed`"" -Wait -PassThru
    if ($result.ExitCode -ne 0) { throw "regsvr32 a échoué ($($result.ExitCode))" }

    # Le plugin OBS (source « Lucarne (iPhone) »). Fermer OBS pour le mettre à jour.
    $obs = Join-Path $PSScriptRoot 'lucarne_obs.dll'
    if (-not (Test-Path $obs)) { $obs = Join-Path $PSScriptRoot 'target\release\lucarne_obs.dll' }
    if (Test-Path $obs) {
        New-Item -ItemType Directory -Force (Join-Path $plugin 'bin\64bit') | Out-Null
        Copy-Item $obs (Join-Path $plugin 'bin\64bit') -Force
    }
} catch {
    Write-Host $_ -ForegroundColor Red
    Read-Host 'Entrée pour fermer'
    exit 1
}
