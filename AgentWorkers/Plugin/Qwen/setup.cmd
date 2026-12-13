@echo off
rem Install AgentMesh for Qwen only: build if needed, put agentmesh on the user PATH
rem and write its MCP configuration. Same as "setup.cmd qwen" in the AgentMesh root.
call "%~dp0..\..\..\setup.cmd" qwen
exit /b %errorlevel%
