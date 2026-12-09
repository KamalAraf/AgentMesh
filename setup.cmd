@echo off
rem Installa AgentMesh per l'utente corrente, senza permessi di amministratore:
rem compila la release (se c'e' Rust), copia l'eseguibile in %LOCALAPPDATA%\AgentMesh\bin,
rem lo aggiunge al PATH e installa i plugin nelle CLI.
rem Uso: setup.cmd            tutte le CLI (Claude Code, Copilot CLI, OpenCode)
rem      setup.cmd claude     solo una: claude, copilot oppure opencode
setlocal
cd /d "%~dp0"
set "TARGET=%~1"
if "%TARGET%"=="" set "TARGET=all"
set "EXE=%~dp0target\release\agentmesh.exe"

where cargo >nul 2>nul
if not errorlevel 1 (
    echo Compilo AgentMesh...
    cargo build --release
    if errorlevel 1 goto :fail
)
if not exist "%EXE%" (
    echo agentmesh.exe non trovato: installa Rust da https://rustup.rs e ripeti.
    goto :fail
)

"%EXE%" setup %TARGET%
if errorlevel 1 goto :fail
echo.
echo Fatto. Apri un nuovo terminale e, in ogni progetto, avvia una volta: agentmesh start
pause
exit /b 0

:fail
echo.
echo Installazione non completata: leggi il messaggio sopra.
pause
exit /b 1
