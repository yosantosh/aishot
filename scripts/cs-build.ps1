<#
.SYNOPSIS
    Run AIShot Rust checks/builds remotely inside your GitHub Codespace over SSH,
    or trigger the macOS GitHub Actions build.
.EXAMPLE
    .\scripts\cs-build.cmd -Action test
    .\scripts\cs-build.cmd -Action win-release -DownloadExe
    .\scripts\cs-build.cmd -Action audit
    .\scripts\cs-build.cmd -Action ci-mac -Ref phase-2-ci
#>
param(
    [ValidateSet("test", "check", "win-release", "linux-release", "fmt-clippy", "audit", "ci-mac")]
    [string]$Action = "test",
    [string]$Codespace = "",
    [string]$Repo = "yosantosh/aishot",
    [string]$CodespaceUser = "Tufankadevta-v2",
    [string]$Package = "",
    [string]$RemoteDir = "/workspaces/aishot",
    [string]$Ref = "",
    [switch]$DownloadExe
)

$ErrorActionPreference = "Stop"
$RepoRoot = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path

# Windows PowerShell turns any native stderr line into a terminating error when
# ErrorActionPreference is Stop, and gh/SSH calls fail transiently. Run gh with
# Continue, capture output, and retry on failure.
function Invoke-Gh {
    param(
        [Parameter(Mandatory)][string[]]$GhArgs,
        [int]$Retries = 3,
        [switch]$AllowFail
    )
    $prev = $ErrorActionPreference
    $ErrorActionPreference = "Continue"
    try {
        for ($attempt = 1; $attempt -le $Retries; $attempt++) {
            $out = & gh @GhArgs 2>&1
            $code = $LASTEXITCODE
            if ($code -eq 0) {
                return ($out | Where-Object { $_ -isnot [System.Management.Automation.ErrorRecord] } | ForEach-Object { "$_" })
            }
            if ($attempt -lt $Retries) {
                Write-Host "  gh $($GhArgs[0..1] -join ' ') failed (exit $code), retry $attempt/$($Retries - 1)..." -ForegroundColor DarkYellow
                Start-Sleep -Seconds (2 * $attempt)
            }
        }
        if ($AllowFail) { return $null }
        throw "gh $($GhArgs -join ' ') failed after $Retries attempts: $($out -join "`n")"
    } finally {
        $ErrorActionPreference = $prev
    }
}

# Streams output live (used for long remote commands). No retry: a failed build must not rerun.
function Invoke-GhStreaming {
    param([Parameter(Mandatory)][string[]]$GhArgs)
    $prev = $ErrorActionPreference
    $ErrorActionPreference = "Continue"
    try {
        & gh @GhArgs 2>&1 | ForEach-Object { Write-Host "$_" }
        return $LASTEXITCODE
    } finally {
        $ErrorActionPreference = $prev
    }
}

# Ensure the active gh account has the codespace scope (switch to $CodespaceUser if needed).
$probe = Invoke-Gh -GhArgs @("codespace", "list", "--limit", "1", "--json", "name") -Retries 1 -AllowFail
if ($null -eq $probe -and $CodespaceUser) {
    Write-Host "Switching gh CLI to Codespace account '$CodespaceUser'..." -ForegroundColor Yellow
    $null = Invoke-Gh -GhArgs @("auth", "switch", "-u", $CodespaceUser) -Retries 1
}

if ($Action -eq "ci-mac") {
    if (-not $Ref) {
        $Ref = (git -C $RepoRoot rev-parse --abbrev-ref HEAD).Trim()
    }
    Write-Host "Triggering macOS workflow on '$Ref' (the branch must be pushed)..." -ForegroundColor Cyan
    $null = Invoke-Gh -GhArgs @("workflow", "run", "macos.yml", "-R", $Repo, "--ref", $Ref)
    Start-Sleep -Seconds 8
    $runId = $null
    for ($i = 0; $i -lt 10 -and -not $runId; $i++) {
        $runId = (Invoke-Gh -GhArgs @("run", "list", "-R", $Repo, "--workflow", "macos.yml", "--branch", $Ref, "--limit", "1", "--json", "databaseId", "--jq", ".[0].databaseId") | Select-Object -First 1)
        if (-not $runId) { Start-Sleep -Seconds 3 }
    }
    if (-not $runId) { throw "Could not find the macOS workflow run." }
    Write-Host "Watching run $runId..." -ForegroundColor Cyan
    $code = Invoke-GhStreaming -GhArgs @("run", "watch", "$runId", "-R", $Repo, "--exit-status", "--interval", "20")
    if ($code -ne 0) { throw "macOS workflow run $runId failed. See: gh run view $runId -R $Repo --log-failed" }
    $macDir = Join-Path $RepoRoot "dist\macos"
    New-Item -ItemType Directory -Force -Path $macDir | Out-Null
    $null = Invoke-Gh -GhArgs @("run", "download", "$runId", "-R", $Repo, "-n", "aishot-macos", "-D", $macDir)
    Write-Host "Downloaded macOS artifacts to $macDir" -ForegroundColor Green
    return
}

if (-not $Codespace) {
    $listJson = Invoke-Gh -GhArgs @("codespace", "list", "-R", $Repo, "--json", "name,state")
    $csList = ($listJson -join "`n") | ConvertFrom-Json
    $active = $csList | Where-Object { $_.state -eq "Available" } | Select-Object -First 1
    if (-not $active) { $active = $csList | Select-Object -First 1 }
    if (-not $active) {
        Write-Host "No Codespace found for $Repo. Creating one..." -ForegroundColor Yellow
        $Codespace = ((Invoke-Gh -GhArgs @("codespace", "create", "-R", $Repo, "-m", "standardLinux32gb") -Retries 1) | Select-Object -Last 1).Trim()
    } else {
        $Codespace = $active.name
    }
}

function Get-CodespaceState {
    $s = Invoke-Gh -GhArgs @("api", "/user/codespaces/$Codespace", "--jq", ".state")
    return (($s | Select-Object -First 1) -as [string]).Trim()
}

# Wake the Codespace if it is stopped.
$state = Get-CodespaceState
if ($state -ne "Available") {
    Write-Host "Codespace '$Codespace' is '$state'. Starting it..." -ForegroundColor Yellow
    if ($state -eq "Shutdown" -or $state -eq "Stopped") {
        $null = Invoke-Gh -GhArgs @("api", "-X", "POST", "/user/codespaces/$Codespace/start")
    }
    $deadline = (Get-Date).AddMinutes(4)
    while ((Get-Date) -lt $deadline) {
        Start-Sleep -Seconds 3
        $state = Get-CodespaceState
        Write-Host "  state: $state"
        if ($state -eq "Available") { break }
    }
    if ($state -ne "Available") {
        throw "Timed out waiting for Codespace '$Codespace' to become Available (last state: $state)."
    }
    # Give sshd a moment to accept connections after wake-up.
    $null = Invoke-Gh -GhArgs @("codespace", "ssh", "-c", $Codespace, "--", "true") -Retries 10
}

Write-Host "Using Codespace: $Codespace (state: $state)" -ForegroundColor Cyan

# Package tracked + untracked non-ignored files and sync them to the Codespace.
$tarFile = Join-Path $env:TEMP "aishot-sync.tar.gz"
Push-Location $RepoRoot
try {
    $files = git ls-files --cached --others --exclude-standard | Where-Object { Test-Path -LiteralPath $_ -PathType Leaf }
    if (-not $files) { throw "No files to sync." }
    $listFile = Join-Path $env:TEMP "aishot-sync-files.txt"
    [System.IO.File]::WriteAllLines($listFile, [string[]]$files, [System.Text.UTF8Encoding]::new($false))
    tar -czf $tarFile -T $listFile
    if ($LASTEXITCODE -ne 0) { throw "tar failed with exit code $LASTEXITCODE" }
} finally {
    Pop-Location
}

$null = Invoke-Gh -GhArgs @("codespace", "cp", "-c", $Codespace, "--expand", "$tarFile", "remote:$RemoteDir/aishot-sync.tar.gz")

$scopeFlag = if ($Package) { "-p $Package" } else { "--workspace" }

$cargoCmd = switch ($Action) {
    "test"          { "cargo test $scopeFlag" }
    "check"         { "cargo check $scopeFlag --all-targets" }
    "fmt-clippy"    { "cargo fmt --all --check && cargo clippy $scopeFlag --all-targets -- -D warnings" }
    "linux-release" { "cargo build --release $scopeFlag" }
    "win-release"   { "cargo xwin build --release --target x86_64-pc-windows-msvc $scopeFlag" }
    "audit"         { "bash scripts/install-cargo-deny.sh && cargo deny check" }
}

# Free space guard: the Codespace disk is 32 GB and target/debug grows past 10 GB.
$diskGuard = "avail=`$(df --output=avail -k '$RemoteDir' | tail -1); if [ `"`$avail`" -lt 3000000 ]; then echo 'Low disk space in Codespace: removing target/debug' >&2; rm -rf '$RemoteDir/target/debug'; fi"

$remoteScript = "set -euo pipefail; [ -f `"`$HOME/.cargo/env`" ] && . `"`$HOME/.cargo/env`"; export PATH=`"`$HOME/.cargo/bin:`$PATH`"; mkdir -p '$RemoteDir'; cd '$RemoteDir'; tar -xzf aishot-sync.tar.gz && rm -f aishot-sync.tar.gz; $diskGuard; $cargoCmd"
$code = Invoke-GhStreaming -GhArgs @("codespace", "ssh", "-c", $Codespace, "--", $remoteScript)
if ($code -ne 0) {
    throw "Remote command failed with exit code $code"
}

if ($DownloadExe -and $Action -eq "win-release") {
    $distDir = Join-Path $RepoRoot "dist"
    New-Item -ItemType Directory -Force -Path $distDir | Out-Null
    $relDir = "$RemoteDir/target/x86_64-pc-windows-msvc/release"
    $exes = Invoke-Gh -GhArgs @("codespace", "ssh", "-c", $Codespace, "--", "find '$relDir' -maxdepth 1 -type f -name '*.exe'")
    foreach ($exe in ($exes | Where-Object { $_ -and $_.Trim() -like "*.exe" })) {
        $name = [System.IO.Path]::GetFileName($exe.Trim())
        $null = Invoke-Gh -GhArgs @("codespace", "cp", "-c", $Codespace, "--expand", "remote:$($exe.Trim())", "$distDir/$name")
        $hash = (Get-FileHash -Algorithm SHA256 -LiteralPath (Join-Path $distDir $name)).Hash.ToLower()
        "$hash  $name" | Out-File -Encoding ascii -LiteralPath (Join-Path $distDir "$name.sha256")
    }
    Write-Host "Downloaded Windows binaries (with .sha256) to $distDir" -ForegroundColor Green
}
