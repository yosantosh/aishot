<#
.SYNOPSIS
    Run AIShot Rust checks/builds remotely inside your GitHub Codespace over SSH.
.EXAMPLE
    .\scripts\cs-build.cmd -Action test
    .\scripts\cs-build.cmd -Action win-release -DownloadExe
#>
param(
    [ValidateSet("test", "check", "win-release", "linux-release", "fmt-clippy")]
    [string]$Action = "test",
    [string]$Codespace = "",
    [string]$Repo = "yosantosh/aishot",
    [string]$CodespaceUser = "Tufankadevta-v2",
    [string]$Package = "",
    [string]$RemoteDir = "/workspaces/aishot",
    [switch]$DownloadExe
)

$ErrorActionPreference = "Stop"
$RepoRoot = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path

# Ensure active gh account has codespace scope (auto-switch to $CodespaceUser if needed)
$prevPref = $ErrorActionPreference
$ErrorActionPreference = "Continue"
$probeOut = gh codespace list --limit 1 --json name 2>&1
$probeExit = $LASTEXITCODE
if ($probeExit -ne 0 -and ($probeOut -match "codespace" -or $probeOut -match "403") -and $CodespaceUser) {
    Write-Host "Switching gh CLI to Codespace account '$CodespaceUser'..." -ForegroundColor Yellow
    gh auth switch -u $CodespaceUser
}
$ErrorActionPreference = $prevPref

if (-not $Codespace) {
    $listJson = gh codespace list -R $Repo --json name,state 2>&1
    if ($LASTEXITCODE -ne 0) {
        if ($listJson -match "codespace") {
            Write-Host "GitHub CLI needs the 'codespace' scope. Run once:" -ForegroundColor Yellow
            Write-Host "  gh auth refresh -h github.com -s codespace" -ForegroundColor Cyan
        }
        throw "Failed to list codespaces: $listJson"
    }
    $csList = $listJson | ConvertFrom-Json
    $active = $csList | Where-Object { $_.state -eq "Available" } | Select-Object -First 1
    if (-not $active) { $active = $csList | Select-Object -First 1 }
    if (-not $active) {
        Write-Host "No Codespace found for $Repo. Creating one..." -ForegroundColor Yellow
        $Codespace = (gh codespace create -R $Repo -m standardLinux32gb).Trim()
    } else {
        $Codespace = $active.name
    }
}

# Check Codespace state and wake it if stopped/shutdown
$state = (gh api "/user/codespaces/$Codespace" --jq .state 2>$null).Trim()
if ($state -and $state -ne "Available") {
    Write-Host "Codespace '$Codespace' is '$state'. Starting it..." -ForegroundColor Yellow
    if ($state -eq "Shutdown" -or $state -eq "Stopped") {
        $null = gh api -X POST "/user/codespaces/$Codespace/start"
    }
    $deadline = (Get-Date).AddMinutes(4)
    while ((Get-Date) -lt $deadline) {
        Start-Sleep -Seconds 3
        $state = (gh api "/user/codespaces/$Codespace" --jq .state 2>$null).Trim()
        Write-Host "  state: $state"
        if ($state -eq "Available") { break }
    }
    if ($state -ne "Available") {
        throw "Timed out waiting for Codespace '$Codespace' to become Available (last state: $state)."
    }
    # Give sshd a moment to accept connections after wake-up
    for ($i = 0; $i -lt 10; $i++) {
        $null = gh codespace ssh -c $Codespace -- "true" 2>$null
        if ($LASTEXITCODE -eq 0) { break }
        Start-Sleep -Seconds 2
    }
}

Write-Host "Using Codespace: $Codespace (state: $state)" -ForegroundColor Cyan

# Package tracked + untracked non-ignored files and sync to Codespace cleanly
$tarFile = Join-Path $env:TEMP "aishot-sync.tar.gz"
Push-Location $RepoRoot
try {
    $files = git ls-files --cached --others --exclude-standard
    if (-not $files) { throw "No files to sync." }
    $listFile = Join-Path $env:TEMP "aishot-sync-files.txt"
    [System.IO.File]::WriteAllLines($listFile, [string[]]$files, [System.Text.UTF8Encoding]::new($false))
    tar -czf $tarFile -T $listFile
} finally {
    Pop-Location
}

gh codespace cp -c $Codespace --expand "$tarFile" "remote:$RemoteDir/aishot-sync.tar.gz"

$scopeFlag = if ($Package) { "-p $Package" } else { "--workspace" }

$cargoCmd = switch ($Action) {
    "test"          { "cargo test $scopeFlag" }
    "check"         { "cargo check $scopeFlag --all-targets" }
    "fmt-clippy"    { "cargo fmt --check && cargo clippy $scopeFlag --all-targets -- -D warnings" }
    "linux-release" { "cargo build --release $scopeFlag" }
    "win-release"   { "cargo xwin build --release --target x86_64-pc-windows-msvc $scopeFlag" }
}

$remoteScript = "set -euo pipefail; [ -f `"`$HOME/.cargo/env`" ] && . `"`$HOME/.cargo/env`"; export PATH=`"`$HOME/.cargo/bin:`$PATH`"; mkdir -p '$RemoteDir'; cd '$RemoteDir'; tar -xzf aishot-sync.tar.gz && rm -f aishot-sync.tar.gz; $cargoCmd"
gh codespace ssh -c $Codespace -- $remoteScript
if ($LASTEXITCODE -ne 0) {
    throw "Remote Cargo command failed with exit code $LASTEXITCODE"
}

if ($DownloadExe -and $Action -eq "win-release") {
    $distDir = Join-Path $RepoRoot "dist"
    New-Item -ItemType Directory -Force -Path $distDir | Out-Null
    $relDir = "$RemoteDir/target/x86_64-pc-windows-msvc/release"
    $exes = gh codespace ssh -c $Codespace -- "find '$relDir' -maxdepth 1 -type f -name '*.exe'"
    foreach ($exe in ($exes -split "`r?`n" | Where-Object { $_.Trim() -ne "" })) {
        $name = [System.IO.Path]::GetFileName($exe.Trim())
        gh codespace cp -c $Codespace --expand "remote:$($exe.Trim())" "$distDir/$name"
    }
    Write-Host "Downloaded Windows binaries to $distDir" -ForegroundColor Green
}
