#!/usr/bin/env node
// agentmesh: runs the prebuilt AgentMesh binary for this system (the release workflow puts them in bin/<target>/).
'use strict';
const fs = require('node:fs');
const path = require('node:path');
const { spawnSync } = require('node:child_process');

const TARGETS = {
  'win32-x64': 'x86_64-pc-windows-msvc',
  'win32-arm64': 'x86_64-pc-windows-msvc', // runs under Windows' x64 emulation
  'linux-x64': 'x86_64-unknown-linux-musl',
  'linux-arm64': 'aarch64-unknown-linux-musl',
  'darwin-x64': 'x86_64-apple-darwin',
  'darwin-arm64': 'aarch64-apple-darwin',
};

const target = TARGETS[`${process.platform}-${process.arch}`];
const exe = target && path.join(__dirname, target, process.platform === 'win32' ? 'agentmesh.exe' : 'agentmesh');
if (!exe || !fs.existsSync(exe)) {
  console.error(`agentmesh: no prebuilt binary for ${process.platform}-${process.arch}.
Build it from source: https://github.com/KamalAraf/AgentMesh#installation`);
  process.exit(1);
}
if (process.platform !== 'win32') {
  try {
    fs.accessSync(exe, fs.constants.X_OK);
  } catch {
    fs.chmodSync(exe, 0o755); // some package managers drop the executable bit
  }
}

const r = spawnSync(exe, process.argv.slice(2), { stdio: 'inherit' });
if (r.error) {
  console.error(`agentmesh: ${r.error.message}`);
  process.exit(1);
}
process.exit(r.status ?? 1);
