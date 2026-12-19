@echo off
rem AgentMesh installer for Windows: double-click it (Linux, macOS, Raspberry Pi: ./install.sh).
rem Usage: install.cmd            guided: prerequisites, AI CLIs to connect
rem        install.cmd claude     unattended, one CLI: claude copilot opencode gemini qwen codex cursor kiro droid, or all
powershell -NoProfile -ExecutionPolicy Bypass -File "%~dp0install.ps1" %*
set "CODE=%ERRORLEVEL%"
rem Keeps the window open when double-clicked (here or from a plugin's setup.cmd).
pause
exit /b %CODE%
