@echo off
rem Install AgentMesh for Qwen only: build if needed, put agentmesh on the user PATH
rem and write its MCP configuration. Same as "install.cmd qwen" in the AgentMesh root.
call "%~dp0..\..\..\install.cmd" qwen
exit /b %errorlevel%
