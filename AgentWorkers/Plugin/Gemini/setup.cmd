@echo off
rem Install AgentMesh for Gemini only: build if needed, put agentmesh on the user PATH
rem and write its MCP configuration. Same as "install.cmd gemini" in the AgentMesh root.
call "%~dp0..\..\..\install.cmd" gemini
exit /b %errorlevel%
