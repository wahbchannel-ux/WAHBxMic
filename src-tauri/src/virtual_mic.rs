//! "Create WAHBxMic microphone": rename the signed VB-CABLE endpoints so
//! Discord/OBS show **"WAHBxMic Virtual Microphone"** as a selectable mic.
//!
//! Honest architecture: this is NOT a custom driver. VB-CABLE (signed,
//! by VB-Audio) provides the virtual cable; we only change the Windows
//! endpoint friendly names in
//! `HKLM\SOFTWARE\Microsoft\Windows\CurrentVersion\MMDevices\Audio\
//! {Capture,Render}\{guid}\Properties`:
//!   `{a45c254e-df1c-4efd-8020-67d146a850e0},2`  = device description
//!   `{a45c254e-df1c-4efd-8020-67d146a850e0},14` = friendly name
//!   `{b3f8fa53-0004-438e-9003-51a46e139bfc},6`  = adapter (parenthetical)
//! Writing there needs elevation, and the Windows Audio service must be
//! restarted afterwards for apps to see the new name (audio stops for a
//! few seconds). Original names are backed up to
//! `%ProgramData%\WAHBxMic\virtual-mic-backup.json` for one-click undo.

use serde::Serialize;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VirtualMicResult {
    pub ok: bool,
    pub message: String,
}

pub const VB_CABLE_URL: &str = "https://vb-audio.com/Cable/";

/// Open the official VB-CABLE download page in the default browser.
pub fn open_download() -> Result<VirtualMicResult, String> {
    #[cfg(target_os = "windows")]
    {
        std::process::Command::new("cmd")
            .args(["/C", "start", "", VB_CABLE_URL])
            .spawn()
            .map_err(|e| format!("Could not open the VB-CABLE page: {e}"))?;
    }
    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("open")
            .arg(VB_CABLE_URL)
            .spawn()
            .map_err(|e| e.to_string())?;
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        std::process::Command::new("xdg-open")
            .arg(VB_CABLE_URL)
            .spawn()
            .map_err(|e| e.to_string())?;
    }
    Ok(VirtualMicResult {
        ok: true,
        message: "Opened vb-audio.com/Cable — download VB-CABLE, run its setup as administrator, restart Windows, then press Recheck here.".into(),
    })
}

/// PowerShell helper that does the rename (mode=rename) or undo
/// (mode=restore). Runs elevated; writes a log + backup under ProgramData.
const HELPER_PS1: &str = r#"
param([string]$Mode)
$ErrorActionPreference = 'Stop'
$descKey     = '{a45c254e-df1c-4efd-8020-67d146a850e0},2'
$friendlyKey = '{a45c254e-df1c-4efd-8020-67d146a850e0},14'
$adapterKey  = '{b3f8fa53-0004-438e-9003-51a46e139bfc},6'
$backupDir   = Join-Path $env:ProgramData 'WAHBxMic'
$backupFile  = Join-Path $backupDir 'virtual-mic-backup.json'
$logFile     = Join-Path $backupDir 'virtual-mic.log'
New-Item -ItemType Directory -Force -Path $backupDir | Out-Null
function Log($m) { Add-Content -Path $logFile -Value "$(Get-Date -Format o) $m" }

# MMDevices Properties keys are often owned by SYSTEM; take ownership of
# just that endpoint's Properties key if a plain write is denied.
Add-Type @"
using System;
using System.Runtime.InteropServices;
using System.Security.AccessControl;
using System.Security.Principal;
using Microsoft.Win32;
public class WahbxRegOwner {
    public static void TakeOwnerAndGrant(string subKey) {
        using (var key = Registry.LocalMachine.OpenSubKey(subKey,
            RegistryKeyPermissionCheck.ReadWriteSubTree, RegistryRights.TakeOwnership)) {
            var acl = key.GetAccessControl(AccessControlSections.None);
            acl.SetOwner(new SecurityIdentifier(WellKnownSidType.BuiltinAdministratorsSid, null));
            key.SetAccessControl(acl);
        }
        using (var key = Registry.LocalMachine.OpenSubKey(subKey,
            RegistryKeyPermissionCheck.ReadWriteSubTree, RegistryRights.ChangePermissions)) {
            var acl = key.GetAccessControl(AccessControlSections.Access);
            acl.SetAccessRule(new RegistryAccessRule(
                new SecurityIdentifier(WellKnownSidType.BuiltinAdministratorsSid, null),
                RegistryRights.FullControl, AccessControlType.Allow));
            key.SetAccessControl(acl);
        }
    }
}
"@

function Set-EndpointName($propsPath, $desc, $friendly, $adapter) {
    try {
        Set-ItemProperty -Path $propsPath -Name $descKey -Value $desc
    } catch {
        $native = $propsPath -replace '^Microsoft\.PowerShell\.Core\\Registry::HKEY_LOCAL_MACHINE\\', ''
        [WahbxRegOwner]::TakeOwnerAndGrant($native)
        Set-ItemProperty -Path $propsPath -Name $descKey -Value $desc
    }
    Set-ItemProperty -Path $propsPath -Name $friendlyKey -Value $friendly
    if ($null -ne $adapter) {
        Set-ItemProperty -Path $propsPath -Name $adapterKey -Value $adapter
    }
}

function Find-Endpoints {
    $found = @()
    foreach ($flow in @('Capture','Render')) {
        $base = "HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\MMDevices\Audio\$flow"
        Get-ChildItem $base -ErrorAction SilentlyContinue | ForEach-Object {
            $propsPath = Join-Path $_.PSPath 'Properties'
            $props = Get-ItemProperty -Path $propsPath -ErrorAction SilentlyContinue
            if (-not $props) { return }
            $desc = [string]$props.$descKey
            $friendly = [string]$props.$friendlyKey
            $adapter = [string]$props.$adapterKey
            $all = "$desc $friendly $adapter"
            $isCable = $false
            if ($flow -eq 'Capture' -and ($all -match 'CABLE Output' -or $all -match 'WAHBxMic Virtual Microphone')) { $isCable = $true }
            if ($flow -eq 'Render' -and ($all -match 'CABLE Input' -or $desc -eq 'WAHBxMic')) { $isCable = $true }
            # Extra safety: only ever touch VB-Audio endpoints (or ones we renamed).
            if ($isCable -and ($adapter -match 'VB-Audio' -or $adapter -eq 'WAHBx' -or $all -match 'WAHBxMic')) {
                $found += [pscustomobject]@{
                    flow = $flow; guid = $_.PSChildName; propsPath = $propsPath
                    desc = $desc; friendly = $friendly; adapter = $adapter
                }
            }
        }
    }
    return $found
}

try {
    if ($Mode -eq 'rename') {
        $endpoints = @(Find-Endpoints)
        if ($endpoints.Count -eq 0) { Log 'rename: no VB-CABLE endpoints found'; exit 2 }
        # Back up originals once; never overwrite an existing backup with
        # already-renamed values.
        if (-not (Test-Path $backupFile)) {
            $endpoints | Select-Object flow, guid, desc, friendly, adapter |
                ConvertTo-Json | Set-Content -Path $backupFile -Encoding UTF8
            Log "backup written: $backupFile"
        }
        foreach ($ep in $endpoints) {
            if ($ep.flow -eq 'Capture') {
                Set-EndpointName $ep.propsPath 'WAHBxMic Virtual Microphone' 'WAHBxMic Virtual Microphone' 'WAHBx'
                Log "renamed Capture $($ep.guid): '$($ep.desc)' -> 'WAHBxMic Virtual Microphone'"
            } else {
                Set-EndpointName $ep.propsPath 'WAHBxMic' 'WAHBxMic' 'WAHBx'
                Log "renamed Render $($ep.guid): '$($ep.desc)' -> 'WAHBxMic'"
            }
        }
    } elseif ($Mode -eq 'restore') {
        if (-not (Test-Path $backupFile)) { Log 'restore: no backup found'; exit 3 }
        $saved = @(Get-Content $backupFile -Raw | ConvertFrom-Json)
        foreach ($ep in $saved) {
            $propsPath = "HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\MMDevices\Audio\$($ep.flow)\$($ep.guid)\Properties"
            Set-EndpointName $propsPath $ep.desc $ep.friendly $ep.adapter
            Log "restored $($ep.flow) $($ep.guid) -> '$($ep.desc)'"
        }
        Remove-Item $backupFile -Force -ErrorAction SilentlyContinue
    } else {
        Log "unknown mode $Mode"; exit 4
    }
    # Apps only pick up the new endpoint name after the audio service
    # restarts. This briefly stops all Windows audio.
    Restart-Service audiosrv -Force
    Log "$Mode done, audiosrv restarted"
    exit 0
} catch {
    Log "$Mode FAILED: $($_.Exception.Message)"
    exit 1
}
"#;

#[cfg(target_os = "windows")]
fn run_elevated(mode: &str) -> Result<VirtualMicResult, String> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    let script_path = std::env::temp_dir().join("wahbxmic-virtual-mic.ps1");
    std::fs::write(&script_path, HELPER_PS1)
        .map_err(|e| format!("Could not write the setup helper: {e}"))?;

    // Outer (non-elevated) PowerShell launches the helper elevated and
    // waits, so we learn the real exit code. Windows shows the UAC prompt.
    let outer = format!(
        "$p = Start-Process powershell -Verb RunAs -Wait -PassThru -WindowStyle Hidden \
         -ArgumentList '-NoProfile','-ExecutionPolicy','Bypass','-File','{}','{}'; exit $p.ExitCode",
        script_path.display(),
        mode
    );
    let status = std::process::Command::new("powershell")
        .args([
            "-NoProfile",
            "-ExecutionPolicy",
            "Bypass",
            "-Command",
            &outer,
        ])
        .creation_flags(CREATE_NO_WINDOW)
        .status()
        .map_err(|e| format!("Could not start the setup helper: {e}"))?;

    match status.code() {
        Some(0) => Ok(VirtualMicResult {
            ok: true,
            message: if mode == "rename" {
                "Done! Windows audio restarted. Now choose \"WAHBxMic Virtual Microphone\" as your microphone in Discord / OBS (restart Discord if it was open). If it still shows the old name, restart Windows once.".into()
            } else {
                "Original VB-CABLE names restored and Windows audio restarted.".into()
            },
        }),
        Some(2) => Err(
            "VB-CABLE endpoints were not found in Windows. Install VB-CABLE, restart Windows, then try again."
                .into(),
        ),
        Some(3) => Err("No saved original names found, so there is nothing to restore.".into()),
        _ => Err(
            "The rename did not complete (UAC may have been declined). Details are in C:\\ProgramData\\WAHBxMic\\virtual-mic.log — try again and accept the administrator prompt."
                .into(),
        ),
    }
}

#[cfg(not(target_os = "windows"))]
fn run_elevated(_mode: &str) -> Result<VirtualMicResult, String> {
    Err("Creating the WAHBxMic microphone is a Windows feature.".into())
}

pub fn rename() -> Result<VirtualMicResult, String> {
    run_elevated("rename")
}

pub fn restore() -> Result<VirtualMicResult, String> {
    run_elevated("restore")
}
