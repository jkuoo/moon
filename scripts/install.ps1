# Installs the local-model agent, the llamactl helper and the Zeron plugin for the current user.
# Run from a normal (not administrator) PowerShell window, in the project folder:
#   powershell.exe -NoProfile -ExecutionPolicy Bypass -File .\scripts\install.ps1
# (Windows blocks script files by default; that flag allows this one run only.)
# Add -SkipBuild to install what is already built.
# Add -PluginOnly to copy just the plugin (Zeron reloads it by itself).
# Safe to run again after a rebuild, also while Zeron is open: the plugin reloads at once,
# llamactl is picked up on its next run, and chats already open keep the agent they started
# with until Zeron is restarted.
param(
    [switch]$SkipBuild,
    [switch]$PluginOnly
)
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$cargoBin = Join-Path $env:USERPROFILE '.cargo\bin'
$zeronData = if ($env:ZERON_DATA_DIR) { $env:ZERON_DATA_DIR } else { Join-Path $env:LOCALAPPDATA 'Zeron' }

# Copies one built program next to cargo. A program that is running cannot be overwritten,
# but Windows lets its file be renamed, so the old copy is moved aside and removed on a
# later run once nothing uses it.
function Install-Program([string]$name) {
    $source = Join-Path $root "target\release\$name"
    $target = Join-Path $cargoBin $name
    Get-ChildItem $cargoBin -Filter "$name.old-*" -ErrorAction SilentlyContinue | ForEach-Object {
        try { Remove-Item $_.FullName -Force -ErrorAction Stop } catch { }
    }
    try {
        Copy-Item $source $target -Force
        Write-Host "Installed $name -> $cargoBin"
    }
    catch {
        Rename-Item $target ("$name.old-" + (Get-Date -Format 'yyyyMMddHHmmss'))
        Copy-Item $source $target -Force
        Write-Host "Installed $name -> $cargoBin (the old copy was in use; whatever is running keeps it until restarted)"
    }
}

if (-not $PluginOnly) {
    if (-not $SkipBuild) {
        Write-Host 'Building (release)...'
        & (Join-Path $cargoBin 'cargo.exe') build --release -p harness-agent -p llamactl --manifest-path (Join-Path $root 'Cargo.toml')
        if ($LASTEXITCODE -ne 0) { throw 'The build failed.' }
    }

    # 1. The two programs go next to cargo, which is already on PATH (the plugin finds llamactl by name).
    Install-Program 'harness-agent.exe'
    Install-Program 'llamactl.exe'

    # 2. Register the agent with Zeron (same record Zeron writes for "Run your own agent").
    $agentDir = Join-Path $zeronData 'agents\own.local-model'
    New-Item -ItemType Directory -Force $agentDir | Out-Null
    $record = [ordered]@{
        id          = 'own.local-model'
        name        = 'Local model'
        version     = '0.1.0'
        kind        = 'own'
        description = 'Talks straight to the local llama-server'
        authors     = @()
        program     = (Join-Path $cargoBin 'harness-agent.exe')
        args        = @()
        env         = @{}
        verified    = $false
    }
    $json = $record | ConvertTo-Json -Depth 4
    [IO.File]::WriteAllText((Join-Path $agentDir 'agent.json'), $json, (New-Object Text.UTF8Encoding($false)))
    Write-Host "Registered the agent -> $agentDir"
}

# 3. The plugin (settings, the "Local model" page and the floating card).
$pluginSource = Join-Path $root 'plugin\local-model'
$pluginDir = Join-Path $zeronData 'plugins\local-model'
$statePath = Join-Path $zeronData 'plugins\.state.json'
$zeronOpen = [bool](Get-Process zeron -ErrorAction SilentlyContinue)

# What Zeron has on record for the plugin: whether it was allowed, and whether it is marked
# as the person's own ("It's mine"). This script only reads that file.
function Get-PluginRecord {
    $record = @{ Decided = $false; Mine = $false }
    if (Test-Path $statePath) {
        try {
            $state = Get-Content $statePath -Raw | ConvertFrom-Json
            $record.Mine = @($state.own) -contains 'local-model'
            $record.Decided = $null -ne $state.decisions.'local-model'
        }
        catch { }
    }
    $record
}

function Test-PluginChanged {
    foreach ($file in Get-ChildItem $pluginSource -File -Recurse) {
        $installed = Join-Path $pluginDir $file.FullName.Substring($pluginSource.Length + 1)
        if (-not (Test-Path $installed)) { return $true }
        if ((Get-FileHash $file.FullName).Hash -ne (Get-FileHash $installed).Hash) { return $true }
    }
    $false
}

# Zeron stops a plugin whose files changed after it was allowed, unless the plugin is marked
# as the person's own, and it will not let a changed one be allowed again as it is. It does
# forget its record of a plugin whose folder is gone. So a changed plugin that is not "mine"
# is taken out first; Zeron then treats the new files as a fresh plugin and asks about it.
$record = Get-PluginRecord
$askAgain = $false
if ((Test-Path $pluginDir) -and $record.Decided -and -not $record.Mine -and (Test-PluginChanged)) {
    Remove-Item $pluginDir -Recurse -Force
    $askAgain = $true
    if ($zeronOpen) {
        Write-Host 'Waiting for Zeron to notice the old plugin is gone...'
        $deadline = (Get-Date).AddSeconds(20)
        while ((Get-PluginRecord).Decided -and (Get-Date) -lt $deadline) { Start-Sleep -Milliseconds 500 }
        if ((Get-PluginRecord).Decided) {
            Write-Warning 'Zeron still remembers the old plugin. If it says "Changed since you allowed it", choose Remove there and run this script again with -PluginOnly.'
        }
    }
}

if ($askAgain -and -not $zeronOpen) {
    Write-Host ''
    Write-Host 'The plugin changed and Zeron is closed, so the old copy was removed and the new one was NOT installed yet.'
    Write-Host 'Open Zeron, then run:  powershell.exe -NoProfile -ExecutionPolicy Bypass -File .\scripts\install.ps1 -PluginOnly'
    return
}

New-Item -ItemType Directory -Force $pluginDir | Out-Null
Copy-Item (Join-Path $pluginSource '*') $pluginDir -Recurse -Force
Write-Host "Installed the plugin -> $pluginDir"

Write-Host ''
if ($askAgain -or -not $record.Decided) {
    Write-Host 'Done. In Zeron, the plugin now needs your approval (Settings > Plugins > Local model):'
    Write-Host '  choose "It''s mine..." and allow its permissions. Marked as yours, later updates load without asking.'
}
elseif ($zeronOpen) {
    Write-Host 'Done. Zeron is open: the plugin reloads by itself.'
}
else {
    Write-Host 'Done. Start Zeron and pick the "Local model" agent in a chat.'
}
if ($zeronOpen -and -not $PluginOnly) {
    Write-Host 'Restart Zeron for chats that are already open to use the new agent.'
}
