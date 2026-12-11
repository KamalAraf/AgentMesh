@echo off
rem Installa AgentMesh solo per GitHub Copilot CLI: compila se serve, mette agentmesh nel PATH
rem dell'utente e installa plugin, skill e server MCP. Si puo' rilanciare quando si vuole.
rem Equivale a "setup.cmd copilot" nella radice del progetto AgentMesh.
call "%~dp0..\..\..\setup.cmd" copilot
exit /b %errorlevel%
