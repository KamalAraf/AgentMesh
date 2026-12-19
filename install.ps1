# AgentMesh installer for Windows (run by install.cmd; on Linux and macOS: ./install.sh).
#   install.cmd            guided: system, prerequisites, AI CLIs
#   install.cmd <cli|all>  unattended: build and set up that CLI (all: the installed ones)
$ErrorActionPreference = 'Stop'
Set-Location $PSScriptRoot

$clis = 'claude', 'copilot', 'opencode', 'gemini', 'qwen', 'codex', 'cursor', 'kiro', 'droid'
$npm = @{ claude = '@anthropic-ai/claude-code'; copilot = '@github/copilot'; opencode = 'opencode-ai'
    gemini = '@google/gemini-cli'; qwen = '@qwen-code/qwen-code'; codex = '@openai/codex' }

# [Console]::ReadLine also reads redirected input (scripted runs).
function Ask($question, $default) {
    Write-Host -NoNewline "$question [$default] "
    $a = [Console]::ReadLine()
    if ([string]::IsNullOrWhiteSpace($a)) { $default } else { $a.Trim() }
}
function Confirm($question, $default = 'y') { (Ask "$question (y/n)" $default) -match '^(y|yes)$' }
function Have($name) { [bool](Get-Command $name -ErrorAction SilentlyContinue) }
function Fail($message) { Write-Host $message -ForegroundColor Red; exit 1 }
# Programs installed by winget are on the saved PATH, not yet in this process.
function Update-Path {
    $env:Path = [Environment]::GetEnvironmentVariable('Path', 'Machine') + ';' +
        [Environment]::GetEnvironmentVariable('Path', 'User') + ";$env:USERPROFILE\.cargo\bin"
}
function Test-Installed($cli) {
    switch ($cli) {
        'cursor' { Test-Path "$env:USERPROFILE\.cursor" }
        'kiro' { Test-Path "$env:USERPROFILE\.kiro" }
        'droid' { Test-Path "$env:USERPROFILE\.factory" }
        default { Have $cli }
    }
}
function Test-Git {
    if (-not (Have git)) { return $false }
    $v = ((git version) -split ' ')[2] -split '\.'
    [int]$v[0] -gt 2 -or ([int]$v[0] -eq 2 -and [int]$v[1] -ge 38)
}
function Install-Winget($id, $what, $extra = @()) {
    if (-not (Have winget)) { Fail "Install $what yourself, then run install.cmd again (winget is not available)." }
    if (-not (Confirm "Install $what with winget?")) { Fail "Install $what, then run install.cmd again." }
    winget install --id $id -e --source winget --accept-package-agreements --accept-source-agreements @extra
    if ($LASTEXITCODE -ne 0) { Fail "winget could not install $what." }
    Update-Path
}

$interactive = $args.Count -eq 0
$target = if ($interactive) { 'all' } else { $args[0] }

# --- 1. System -------------------------------------------------------------
if ($interactive) {
    Write-Host "AgentMesh installer`n"
    Write-Host "System:"
    Write-Host "  1) Windows"
    Write-Host "  2) macOS"
    Write-Host "  3) Linux or Raspberry Pi"
    switch (Ask 'Choose' '1') {
        '1' {}
        { $_ -in '2', '3' } { Fail "On that machine, clone AgentMesh and run ./install.sh in its folder." }
        default { Fail "Unknown choice: $_" }
    }
}

# --- 2. Prerequisites: git >= 2.38, Rust, the MSVC linker ------------------
Update-Path
if (-not (Test-Git)) {
    if (Have git) { Write-Host "git >= 2.38 is required (found $(git version))." }
    if ($interactive) { Install-Winget 'Git.Git' 'Git' } else { Fail 'Install Git >= 2.38 (https://git-scm.com).' }
}
$vswhere = "${env:ProgramFiles(x86)}\Microsoft Visual Studio\Installer\vswhere.exe"
$msvc = (Test-Path $vswhere) -and (& $vswhere -products * -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath)
if (-not $msvc) {
    if (-not $interactive) { Fail 'Install the Visual Studio Build Tools with the C++ workload, then run this again.' }
    Write-Host 'Rust needs the Microsoft C++ build tools (a large download, a few GB).'
    Install-Winget 'Microsoft.VisualStudio.2022.BuildTools' 'the Visual Studio C++ build tools' @('--override', '--passive --wait --add Microsoft.VisualStudio.Workload.VCTools --includeRecommended')
}
if (-not (Have cargo)) {
    if ($interactive) { Install-Winget 'Rustlang.Rustup' 'Rust (rustup)' } else { Fail 'Install Rust from https://rustup.rs.' }
    rustup default stable
}

# --- 3. AI CLIs ------------------------------------------------------------
$selected = @()
if ($interactive) {
    Write-Host "`nAI CLIs to connect (* = installed):"
    for ($i = 0; $i -lt $clis.Count; $i++) {
        $mark = if (Test-Installed $clis[$i]) { '*' } else { ' ' }
        Write-Host "  $($i + 1)) $($clis[$i]) $mark"
    }
    $reply = Ask 'Numbers separated by spaces, or a for all installed' 'a'
    $chosen = if ($reply -eq 'a') { $clis | Where-Object { Test-Installed $_ } } else {
        foreach ($n in $reply -split '\s+') {
            if ($n -notmatch '^\d+$' -or [int]$n -lt 1 -or [int]$n -gt $clis.Count) { Fail "Unknown choice: $n" }
            $clis[[int]$n - 1]
        }
    }
    foreach ($c in $chosen) {
        if (-not (Test-Installed $c)) {
            if (-not $npm[$c]) { Write-Host "${c}: install it from its website, open it once, then run this again. Skipped."; continue }
            if (-not (Have npm)) {
                if (-not (Confirm "$c needs Node.js. Install Node.js LTS with winget?")) { Write-Host "${c}: skipped."; continue }
                Install-Winget 'OpenJS.NodeJS.LTS' 'Node.js LTS'
            }
            if (-not (Confirm "$c is not installed. Install it with: npm install -g $($npm[$c]) ?")) { continue }
            npm install -g $npm[$c]
            if ($LASTEXITCODE -ne 0) { Write-Host "${c}: npm install failed. Skipped."; continue }
            Update-Path
        }
        $selected += $c
    }
    if (-not $selected) { Write-Host 'No AI CLI selected: AgentMesh is installed without plugins.' }
}

# --- 4. Build and set up (setup also adds the bin folder to the user PATH) ----
Write-Host "`nBuilding AgentMesh (release)..."
cargo build --release
if ($LASTEXITCODE -ne 0) { Fail 'The build failed: read the messages above.' }
$exe = Join-Path $(if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { 'target' }) 'release\agentmesh.exe'
$failed = @()
$targets = if (-not $interactive) { @($target) } elseif ($selected) { $selected } else { @('none') }
foreach ($t in $targets) {
    & $exe setup $t
    if ($LASTEXITCODE -ne 0) { $failed += $t }
}
if ($failed) { Fail "Setup failed for: $($failed -join ', ') (read the messages above)." }
Write-Host "`nDone."
if ($selected) { Write-Host "Log in once to each CLI if you have not yet: $($selected -join ' ')" }
Write-Host 'Open a new terminal, then in each project: cd your-project; agentmesh start'
Write-Host 'Helpers on other devices (a Raspberry Pi, a Mac): see docs\nodes.md.'
