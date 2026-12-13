@echo off
rem Install AgentMesh for Gemini only: build if needed, put agentmesh on the user PATH
rem and write its MCP configuration. Same as "setup.cmd gemini" in the AgentMesh root.
call "%~dp0..\..\..\setup.cmd" gemini
exit /b %errorlevel%
