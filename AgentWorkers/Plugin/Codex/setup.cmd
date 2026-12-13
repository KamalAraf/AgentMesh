@echo off
rem Install AgentMesh for Codex only: build if needed, put agentmesh on the user PATH
rem and write its MCP configuration. Same as "setup.cmd codex" in the AgentMesh root.
call "%~dp0..\..\..\setup.cmd" codex
exit /b %errorlevel%
