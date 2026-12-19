@echo off
rem Install AgentMesh for Claude Code only: build if needed, add agentmesh to the user's PATH,
rem and install the plugin, skill, and MCP server. Safe to run again at any time.
rem Equivalent to "install.cmd claude" in the AgentMesh project root.
call "%~dp0..\..\..\install.cmd" claude
exit /b %errorlevel%
