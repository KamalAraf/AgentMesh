@echo off
rem Install AgentMesh for the current user, without administrator privileges:
rem build the release (if Rust is installed), copy the executable to %LOCALAPPDATA%\AgentMesh\bin,
rem add it to PATH, and install the CLI plugins.
rem Usage: setup.cmd            all CLIs (Claude Code, Copilot CLI, OpenCode)
rem        setup.cmd claude     one CLI only: claude, copilot, or opencode
setlocal
cd /d "%~dp0"
set "TARGET=%~1"
if "%TARGET%"=="" set "TARGET=all"
set "EXE=%~dp0target\release\agentmesh.exe"

where cargo >nul 2>nul
if not errorlevel 1 (
    echo Building AgentMesh...
    cargo build --release
    if errorlevel 1 goto :fail
)
if not exist "%EXE%" (
    echo agentmesh.exe not found: install Rust from https://rustup.rs and try again.
    goto :fail
)

"%EXE%" setup %TARGET%
if errorlevel 1 goto :fail
echo.
echo Done. Open a new terminal and run this once in each project: agentmesh start
pause
exit /b 0

:fail
echo.
echo Installation did not complete: read the message above.
pause
exit /b 1
