@echo off
rem Install AgentMesh for Cursor only: build if needed, put agentmesh on the user PATH
rem and write its MCP configuration. Same as "setup.cmd cursor" in the AgentMesh root.
call "%~dp0..\..\..\setup.cmd" cursor
exit /b %errorlevel%
