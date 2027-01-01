<#
.SYNOPSIS
    Per-user installer and uninstaller for RustSnip (zero elevation required).
.DESCRIPTION
    Installs RustSnip.exe to %LOCALAPPDATA%\Programs\RustSnip\RustSnip.exe (or -InstallDir),
    persists a local Uninstall-RustSnip.ps1 copy beside it, creates a Start Menu shortcut with
    AppUserModelID for Windows Search and Taskbar pinning, optionally creates a Desktop shortcut,
    optionally enables per-user background tray autostart (-AutoStart), and registers a clean
    per-user Apps & Features uninstall entry.
    Never modifies Win+Shift+S or Print Screen keys.
#>
[CmdletBinding()]
param(
    [switch]$DesktopShortcut,
    [switch]$AutoStart,
    [switch]$DryRun,
    [switch]$Uninstall,
    [string]$SourceExe = "",
    [string]$InstallDir = (Join-Path $env:LOCALAPPDATA "Programs\RustSnip")
)

$ErrorActionPreference = "Stop"
$ScriptPath = $MyInvocation.MyCommand.Path
$ScriptRoot = if ($PSScriptRoot) { $PSScriptRoot } else { Split-Path -Parent $ScriptPath }
if ([string]::IsNullOrWhiteSpace($SourceExe)) {
    $SourceExe = Join-Path $ScriptRoot "RustSnip.exe"
}

$UninstallKey = "HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\RustSnip"
$RunKey = "HKCU:\Software\Microsoft\Windows\CurrentVersion\Run"
$RunValueName = "RustSnip"
$InstallDirClean = $InstallDir.Trim().Trim('"').TrimEnd('\')
if ([string]::IsNullOrWhiteSpace($InstallDirClean)) { $InstallDirClean = $InstallDir }
$QuotedInstallDir = '"' + $InstallDirClean + '"'
$InstalledExe = Join-Path $InstallDirClean "RustSnip.exe"
$InstalledUninstaller = Join-Path $InstallDirClean "Uninstall-RustSnip.ps1"
$StartMenuLnk = Join-Path $env:APPDATA "Microsoft\Windows\Start Menu\Programs\RustSnip.lnk"
$DesktopLnk = Join-Path $env:USERPROFILE "Desktop\RustSnip.lnk"

if ($Uninstall) {
    if ($DryRun) {
        [pscustomobject]@{
            action             = "uninstall"
            dry_run            = $true
            remove_exe         = $InstalledExe
            remove_uninstaller = $InstalledUninstaller
            remove_start_lnk   = $StartMenuLnk
            remove_desk_lnk    = $DesktopLnk
            remove_reg_key     = $UninstallKey
            note               = "Dry-run only. No files, shortcuts, or registry keys were modified."
        } | ConvertTo-Json -Depth 4
        exit 0
    }

    # Stop any running RustSnip instance executing from the target install path.
    Get-Process -Name "RustSnip" -ErrorAction SilentlyContinue | ForEach-Object {
        try {
            if ($_.Path -and ([System.IO.Path]::GetFullPath($_.Path) -ieq [System.IO.Path]::GetFullPath($InstalledExe))) {
                Stop-Process -Id $_.Id -Force -ErrorAction Stop
            }
        } catch {
            # Ignore inaccessible or already-exited processes.
        }
    }
    Start-Sleep -Milliseconds 300

    $NativeTarget = if (Test-Path $InstalledExe) { $InstalledExe } elseif (Test-Path $SourceExe) { $SourceExe } else { $null }
    if ($NativeTarget) {
        $TmpOut = [System.IO.Path]::GetTempFileName()
        $TmpErr = [System.IO.Path]::GetTempFileName()
        try {
            $Proc = Start-Process -FilePath $NativeTarget -ArgumentList @("--uninstall", "--install-dir", $QuotedInstallDir) -Wait -PassThru -NoNewWindow -RedirectStandardOutput $TmpOut -RedirectStandardError $TmpErr
            if ($Proc.ExitCode -ne 0) {
                $ErrTxt = Get-Content -Path $TmpErr -Raw -ErrorAction SilentlyContinue
                throw "Native uninstall failed with exit code $($Proc.ExitCode): $ErrTxt"
            }
        } finally {
            Remove-Item $TmpOut, $TmpErr -Force -ErrorAction SilentlyContinue
        }
    }

    if (Test-Path $StartMenuLnk) { Remove-Item $StartMenuLnk -Force }
    if (Test-Path $DesktopLnk) { Remove-Item $DesktopLnk -Force }
    if (Test-Path $InstalledExe) {
        Remove-Item $InstalledExe -Force
    }
    if (Test-Path $InstalledExe) {
        throw "Could not remove $InstalledExe. Close RustSnip and try again."
    }

    if (Test-Path $UninstallKey) {
        Remove-Item -Path $UninstallKey -Force -ErrorAction Stop
    }
    if (Get-ItemProperty -Path $RunKey -Name $RunValueName -ErrorAction SilentlyContinue) {
        Remove-ItemProperty -Path $RunKey -Name $RunValueName -ErrorAction SilentlyContinue
    }
    if (Test-Path $InstalledUninstaller) {
        Remove-Item $InstalledUninstaller -Force -ErrorAction SilentlyContinue
    }
    if ((Test-Path $InstallDir) -and ((Get-ChildItem $InstallDir -Force | Measure-Object).Count -eq 0)) {
        Remove-Item $InstallDir -Force -ErrorAction SilentlyContinue
    }
    Write-Host "RustSnip uninstalled cleanly."
    exit 0
}

if (-not (Test-Path $SourceExe)) {
    throw "Source binary not found: $SourceExe"
}

$NativeArgs = @()
if ($DryRun) {
    $NativeArgs += "--install-dry-run"
} else {
    $NativeArgs += "--install"
}
$NativeArgs += "--install-dir"
$NativeArgs += $QuotedInstallDir
if ($DesktopShortcut) {
    $NativeArgs += "--desktop-shortcut"
}

$TmpOut = [System.IO.Path]::GetTempFileName()
$TmpErr = [System.IO.Path]::GetTempFileName()
try {
    $Proc = Start-Process -FilePath $SourceExe -ArgumentList $NativeArgs -Wait -PassThru -NoNewWindow -RedirectStandardOutput $TmpOut -RedirectStandardError $TmpErr
    $ExeJson = Get-Content -Path $TmpOut -Raw -ErrorAction SilentlyContinue
    $ExeErr = Get-Content -Path $TmpErr -Raw -ErrorAction SilentlyContinue
    if ($Proc.ExitCode -ne 0) {
        throw "RustSnip installer command failed with exit code $($Proc.ExitCode): $ExeErr"
    }
} finally {
    Remove-Item $TmpOut, $TmpErr -Force -ErrorAction SilentlyContinue
}

if ($DryRun) {
    $PlanObj = $ExeJson | ConvertFrom-Json
    [pscustomobject]@{
        action            = "install"
        dry_run           = $true
        install_exe       = $PlanObj.plan.install_exe
        uninstaller_copy  = $InstalledUninstaller
        start_menu_lnk    = $PlanObj.plan.start_menu_lnk
        desktop_lnk       = $PlanObj.plan.desktop_lnk
        app_user_model_id = $PlanObj.plan.app_user_model_id
        uninstall_key     = $UninstallKey
        auto_start        = [bool]$AutoStart
        run_key           = if ($AutoStart) { "$RunKey\$RunValueName" } else { $null }
        run_command       = if ($AutoStart) { "`"$InstalledExe`" --tray" } else { $null }
        note              = "Dry-run only. No files, shortcuts, or registry keys were modified."
    } | ConvertTo-Json -Depth 4
    exit 0
}

if (-not (Test-Path $InstalledExe)) {
    throw "Installed executable missing at expected path: $InstalledExe"
}
Copy-Item -Force -Path $ScriptPath -Destination $InstalledUninstaller

$SizeKb = [int][Math]::Ceiling((Get-Item $InstalledExe).Length / 1KB)
$DisplayVersion = (Get-Item $InstalledExe).VersionInfo.ProductVersion
if ([string]::IsNullOrWhiteSpace($DisplayVersion)) { $DisplayVersion = "1.4.2" }
New-Item -Path $UninstallKey -Force | Out-Null
New-ItemProperty -Path $UninstallKey -Name "DisplayName" -Value "RustSnip" -PropertyType String -Force | Out-Null
New-ItemProperty -Path $UninstallKey -Name "DisplayVersion" -Value $DisplayVersion -PropertyType String -Force | Out-Null
New-ItemProperty -Path $UninstallKey -Name "Publisher" -Value "RustSnip" -PropertyType String -Force | Out-Null
New-ItemProperty -Path $UninstallKey -Name "DisplayIcon" -Value "$InstalledExe,0" -PropertyType String -Force | Out-Null
New-ItemProperty -Path $UninstallKey -Name "InstallLocation" -Value $InstallDirClean -PropertyType String -Force | Out-Null
New-ItemProperty -Path $UninstallKey -Name "EstimatedSize" -Value $SizeKb -PropertyType DWord -Force | Out-Null
New-ItemProperty -Path $UninstallKey -Name "NoModify" -Value 1 -PropertyType DWord -Force | Out-Null
New-ItemProperty -Path $UninstallKey -Name "NoRepair" -Value 1 -PropertyType DWord -Force | Out-Null
New-ItemProperty -Path $UninstallKey -Name "UninstallString" -Value "powershell.exe -NoProfile -ExecutionPolicy Bypass -File `"$InstalledUninstaller`" -Uninstall -InstallDir `"$InstallDirClean`"" -PropertyType String -Force | Out-Null

if ($AutoStart) {
    if (-not (Test-Path $RunKey)) {
        New-Item -Path $RunKey -Force | Out-Null
    }
    New-ItemProperty -Path $RunKey -Name $RunValueName -Value "`"$InstalledExe`" --tray" -PropertyType String -Force | Out-Null
}

Write-Output $ExeJson
Write-Host "RustSnip installed to $InstalledExe and registered in Start Menu."
