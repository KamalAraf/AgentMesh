@echo off
rem Install AgentMesh for Kiro only: build if needed, put agentmesh on the user PATH
rem and write its MCP configuration. Same as "setup.cmd kiro" in the AgentMesh root.
call "%~dp0..\..\..\setup.cmd" kiro
exit /b %errorlevel%
