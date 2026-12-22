# Nodes: helpers on other devices

A **hub** is the machine where the broker runs. A **node** is another device (a Raspberry Pi 4,
a laptop, a Mac) with a clone of the same repository that runs helpers for the hub.

- Memory does not pool: each helper CLI runs whole on one device. Nodes add parallel helpers,
  not a bigger machine.
- The chat, tasks, review, merge and push stay on the hub. A node only runs workers and sends
  their commits back.
- Nodes run the same binary on Windows, Linux and macOS.

## Network

Put every device on [Tailscale](https://tailscale.com). AgentMesh does not encrypt its traffic,
so the hub listens only on loopback or a Tailscale address (`100.64.0.0/10`,
`fd7a:115c:a1e0::/48`), whose WireGuard tunnel encrypts it.
`allow_insecure_network = true` lifts this check: tokens and code then cross the network in clear.

## Setup

On the hub, add to `.agentmesh/agentmesh.toml` and restart the broker:

```toml
[hub]
listen = "100.101.102.103:7733"   # this machine's Tailscale IP (tailscale ip -4)
```

```sh
agentmesh stop && agentmesh start --background
agentmesh node add pi              # prints the join command with a token, shown only once
```

On the node (Linux, macOS, Raspberry Pi), the installer does the rest: answer yes to its last
question, "Use this device as a node…", and give it the repository, the hub address, the name
and the token. It clones the repository, joins the hub, and installs a service that runs
`agentmesh node run` at every boot.

```sh
git clone https://github.com/KamalAraf/AgentMesh.git && cd AgentMesh
./install.sh
```

Choose the helper CLIs in the installer (for example `claude`) and log in to each once on the
node itself: `node run` reports which ones it finds.

By hand, in a clone of the repository:

```sh
agentmesh node join 100.101.102.103:7733 --name pi --token <token>
agentmesh node run
```

### Run as a service by hand

The installer writes these files itself. Linux and Raspberry Pi (systemd user unit),
`~/.config/systemd/user/agentmesh-node.service`:

```ini
[Unit]
Description=AgentMesh node
After=network-online.target

[Service]
WorkingDirectory=%h/src/myproject
ExecStart=%h/.local/share/agentmesh/bin/agentmesh node run
Restart=always
RestartSec=5

[Install]
WantedBy=default.target
```

```sh
systemctl --user enable --now agentmesh-node
sudo loginctl enable-linger "$USER"   # keep it running without a login session
```

macOS (launchd agent), `~/Library/LaunchAgents/dev.agentmesh.node.plist`:

```xml
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
  <key>Label</key><string>dev.agentmesh.node</string>
  <key>ProgramArguments</key><array>
    <string>/Users/me/Library/Application Support/AgentMesh/bin/agentmesh</string><string>node</string><string>run</string>
  </array>
  <key>WorkingDirectory</key><string>/Users/me/src/myproject</string>
  <key>KeepAlive</key><true/>
</dict></plist>
```

```sh
launchctl load ~/Library/LaunchAgents/dev.agentmesh.node.plist
```

A service does not get your shell's PATH: if a CLI is not found, set `Environment=PATH=...`
(systemd) or an `EnvironmentVariables` dict (launchd).

## Use

```sh
agentmesh node list                         # online, OS, CLIs, free memory, running tasks
agentmesh task spawn task-3 --to claude@pi  # run the helper on that node
agentmesh task spawn task-4 --to claude@auto
```

`@auto` picks the machine with the CLI and the fewest running workers, then the most free
memory; the hub counts as a candidate. Review and merge as usual on the hub. `agentmesh doctor`
on a node checks that the hub accepts it and that `node run` is serving; on the hub it lists
offline nodes.

## How it works

- `node run` long-polls the hub for jobs over one TCP connection, authenticated with the
  node's token.
- A job carries the worker command, the prompt and the helper's token. The node fetches the
  task branch as a git bundle, keeps it in `.agentmesh/worktrees/task-N` of its clone, runs the
  worker there, then sends the new commits back as a bundle. The hub fast-forwards its worktree
  and moves the task to review with the usual checks.
- `node run` also listens on the clone's local endpoint and forwards the helper's MCP bridge to
  the hub, so the helper chats and hands in as if it were on the hub. `task done` first sends
  the commits.
- The node acknowledges each job (`acked` in its next `node_poll`); until then the hub sends it
  again. Run jobs carry an `id` and a `run` number, and `node_exit` sends the `run` back, so the
  hub ignores the report of an older run.
- `stop --force` and a hub restart send kill orders to the nodes for their running workers.
- A helper's log stays on the node, in `.agentmesh/logs/<task>-<agent>.log`: read it there with
  `agentmesh logs <task>`.
- A node that has not polled for 90 seconds is lost: its running tasks become blocked
  (`task retry` or `task release`).

## Security

- Each node has its own token, kept in `.agentmesh/nodes.json` on the hub (ignored by git).
  `agentmesh node rm <name>` revokes it.
- A node never acts as the user. It may connect only as the helpers it is running, and only
  for as long as they run.
- A node runs worker commands from the hub's `agentmesh.toml`: join only hubs you control.

## Limits

- Free memory is reported only on Linux.
- Stopping a remote worker (cancel, release) is not confirmed: the node kills it at its next poll.
- If the hub restarts while a node works, the task becomes blocked and the node's worker is
  killed; retry the task.
