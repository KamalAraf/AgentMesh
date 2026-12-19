@echo off
rem Install AgentMesh for Factory-Droid only: build if needed, put agentmesh on the user PATH
rem and write its MCP configuration. Same as "install.cmd droid" in the AgentMesh root.
call "%~dp0..\..\..\install.cmd" droid
exit /b %errorlevel%
