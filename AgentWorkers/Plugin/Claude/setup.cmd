@echo off
rem Installa AgentMesh solo per Claude Code: compila se serve, mette agentmesh nel PATH
rem dell'utente e installa plugin, skill e server MCP. Si puo' rilanciare quando si vuole.
rem Equivale a "setup.cmd claude" nella radice del progetto AgentMesh.
call "%~dp0..\..\..\setup.cmd" claude
exit /b %errorlevel%
