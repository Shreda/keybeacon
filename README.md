# keybeacon

A physical status light for Claude Code, built on the
[Keychron Q0 Mini 8K action key](https://www.keychron.com/products/keychron-q0-mini-8k-action-key).

| Claude is...                            | Key shows                          |
| --------------------------------------- | ---------------------------------- |
| working (thinking, running tools)       | **solid green**                    |
| waiting for you (prompt done, permission, question) | **flashing red**       |
| idle / no sessions                      | your normal lighting               |

Works on Windows, macOS and Linux, including Claude Code inside WSL2 with the key
plugged into Windows.

## How it works

```mermaid
flowchart LR
    subgraph claude["Claude Code (any number of sessions)"]
        S1["session A<br/>keybeacon plugin"]
        S2["session B<br/>keybeacon plugin"]
    end
    subgraph host["machine the key is plugged into"]
        D["keybeacon daemon<br/>per-session state · blink timer<br/>127.0.0.1:17811"]
    end
    K[("Keychron Q0 Mini 8K<br/>stock firmware")]

    S1 -- "hook JSON<br/>curl POST /hook" --> D
    S2 -- "hook JSON<br/>curl POST /hook" --> D
    D -- "VIA raw HID<br/>colour / effect / brightness<br/>(RAM only, never EEPROM)" --> K
```

Per session, hook events move a small state machine; the key shows the most
urgent state across all sessions (waiting › working › idle):

```mermaid
stateDiagram-v2
    direction LR
    [*] --> Idle: SessionStart
    Idle --> Working: UserPromptSubmit
    Working --> Waiting: Stop / PermissionRequest / Notification
    Waiting --> Working: prompt answered (UserPromptSubmit / PostToolUse)
    Working --> Idle: 15 min silent (Esc interrupt)
    Waiting --> Idle: 8 h timeout (session killed)
    Idle --> [*]: SessionEnd
    Working --> [*]: SessionEnd
    Waiting --> [*]: SessionEnd

    note right of Working: solid green
    note right of Waiting: flashing red
    note left of Idle: your own lighting
```

* **Plugin** – Claude Code hooks pipe each lifecycle event's JSON to the daemon
  with `curl`. Nothing to install on the Claude side besides the plugin.
* **Daemon** – owns the key, keeps state *per session*, and combines them:
  any session waiting → red, else any working → green, else idle. So any number
  of Claude sessions share one key, and the key always tells you if *something*
  needs you. `keybeacon status` shows which session it is.
* **Key** – stock Keychron firmware. The daemon speaks the VIA protocol over the
  raw HID interface (usage page `0xFF60`), the same one Keychron Launcher / VIA
  use. Changes are never saved to EEPROM, so unplugging the key, or the daemon
  exiting, restores your own lighting.

### Event mapping

| Hook event                                                                    | State   |
| ----------------------------------------------------------------------------- | ------- |
| `UserPromptSubmit`, `PreToolUse`, `PostToolUse[Failure]`, `PostToolBatch`, `PreCompact`, `PostCompact`, `PermissionDenied`, `ElicitationResult` | working |
| `Stop`, `StopFailure`, `PermissionRequest`, `Elicitation`, `Notification` (`permission_prompt`, `idle_prompt`, `elicitation_*`, `agent_needs_input`) | waiting |
| `SessionStart`                                                                | idle    |
| `SessionEnd`                                                                  | forgotten |

Subagent events can only raise attention (a subagent's permission prompt turns
the key red) and never turn it green, so a background subagent can't hide a
pending prompt.

Hooks run synchronously on purpose: async hooks can arrive out of order (e.g.
`Stop` before the last `PostToolUse`), which would leave the key green. Each
call is a ~ms localhost POST, capped at 1s, and never fails the hook.

**Known gap:** pressing Esc to interrupt Claude fires no hook. The key stays
green until the next event, or until `--working-timeout-min` (15 min) elapses.

## Quick start: macOS

```sh
# 1. Binary (Apple Silicon; use *x86_64-apple* on Intel)
gh release download --repo Shreda/keybeacon --pattern '*aarch64-apple*'
gh attestation verify keybeacon-aarch64-apple-darwin.tar.gz --repo Shreda/keybeacon   # proves CI built it from this repo
tar -xzf keybeacon-aarch64-apple-darwin.tar.gz
mkdir -p ~/.local/bin && mv keybeacon ~/.local/bin/
xattr -d com.apple.quarantine ~/.local/bin/keybeacon 2>/dev/null || true   # only needed if Gatekeeper blocks it

# 2. Hardware check (key plugged in, Keychron Launcher closed): green 3s, red flash 4s, restore
~/.local/bin/keybeacon devices    # expect: 3434:040b ... <-- VIA raw HID
~/.local/bin/keybeacon test

# 3. Run at login (also starts it now)
~/.local/bin/keybeacon install-startup
~/.local/bin/keybeacon status
```

```
# 4. In Claude Code
/plugin marketplace add Shreda/keybeacon
/plugin install keybeacon@keybeacon
```

Restart Claude Code. Done. Details and other platforms below.

## Install

### 1. Daemon (on the machine the key is plugged into)

Download a binary from Releases, or build it:

```sh
cargo build --release            # native
cargo build --release --target x86_64-pc-windows-gnu   # Windows .exe from Linux/WSL (needs mingw-w64)
```

Check it sees the key, then run the hardware self-test (green 3s, red flash 4s, restore):

```sh
keybeacon devices    # should show 3434:040b ... <-- VIA raw HID
keybeacon test
```

Start at login:

```sh
keybeacon install-startup            # extra daemon flags may follow, e.g. --waiting-style breathe
```

* **Windows** – adds a hidden-window script to the Startup folder; logs to
  `%LOCALAPPDATA%\keybeacon\daemon.log`. Run the printed `wscript ...` command to start it now.
* **macOS** – adds a LaunchAgent (`~/Library/LaunchAgents/com.github.keybeacon.plist`) and starts it
  with `launchctl bootstrap`; logs to `~/Library/Application Support/keybeacon/daemon.log`.
  `uninstall-startup` stops and removes it.
* **Linux** – adds a systemd user unit. Install the udev rule first so your user can open the key:
  `sudo cp contrib/99-keybeacon.rules /etc/udev/rules.d/ && sudo udevadm control --reload && sudo udevadm trigger`

### 2. Plugin (in Claude Code)

```
/plugin marketplace add Shreda/keybeacon
/plugin install keybeacon@keybeacon
```

Restart Claude Code (hooks load at session start).

### Manual install (no marketplace)

**Daemon binary** – either grab a release archive (Windows 10+ ships `tar`):

```sh
gh release download --repo Shreda/keybeacon --pattern '*windows*'   # or *linux*, *aarch64-apple*, *x86_64-apple*
tar -xzf keybeacon-*.tar.gz
```

or build from source:

```sh
git clone git@github.com:Shreda/keybeacon.git
cd keybeacon
cargo build --release
# Linux/macOS
install -m 755 target/release/keybeacon ~/.local/bin/
# Windows (PowerShell)
#   mkdir $env:LOCALAPPDATA\keybeacon -Force; copy target\release\keybeacon.exe $env:LOCALAPPDATA\keybeacon\
```

Put the binary somewhere permanent *before* `keybeacon install-startup`: the login
item records the binary's current path.

**Hooks** – pick one:

1. *Local marketplace from the clone* (gets updates via `git pull` + `/plugin marketplace update`):
   ```
   /plugin marketplace add /path/to/keybeacon
   /plugin install keybeacon@keybeacon
   ```

2. *One-off session, no install* (good for a first test):
   ```sh
   claude --plugin-dir /path/to/keybeacon/plugins/keybeacon
   ```

3. *Copy the hooks into your settings* (no plugin at all). Merges
   `plugins/keybeacon/hooks/hooks.json` into `~/.claude/settings.json`, keeping
   any hooks you already have (backs up the original first; needs `jq`):
   ```sh
   cp ~/.claude/settings.json ~/.claude/settings.json.bak
   jq --slurpfile kb plugins/keybeacon/hooks/hooks.json '
     .hooks = reduce ($kb[0].hooks | to_entries[]) as $e
       (.hooks // {}; .[$e.key] = ((.[$e.key] // []) + $e.value))
   ' ~/.claude/settings.json.bak > ~/.claude/settings.json
   ```
   For one project only, target `<project>/.claude/settings.json` instead.
   To remove later, restore the backup or delete the entries whose command contains `X-Keybeacon`.

The hooks only need `curl` on the Claude Code machine (present on macOS, most
Linux distros, WSL, and Windows 10+/Git Bash). If you'd rather not depend on
curl, replace each hook command with `keybeacon hook` (binary must be on PATH).

Check it end to end without hardware:

```sh
keybeacon daemon --fake        # terminal 1: logs every colour change
claude                          # terminal 2: send a prompt, watch terminal 1
keybeacon status                # terminal 3: sessions + combined state
```

### WSL2

Run the **Windows** daemon (`keybeacon.exe`) – the key stays attached to Windows.
Claude Code in WSL reaches it at `127.0.0.1` when WSL uses mirrored networking
(`networkingMode=mirrored` in `%USERPROFILE%\.wslconfig`).

Without mirrored networking, run the daemon with `--listen 0.0.0.0:17811`,
allow the port in Windows Firewall, and point the hooks at the Windows host:

```sh
export KEYBEACON_URL="http://$(ip route show default | awk '{print $3}'):17811"
```

(set it in your shell profile or in Claude Code's `settings.json` `env` block).

The default port 17811 is deliberately below 32768: with mirrored networking,
Windows reserves WSL's ephemeral port range (32768–60999) and binding there fails
with `os error 10048`.

## Commands

```
keybeacon daemon [--fake] [--waiting-style blink|breathe] [--blink-ms 500]
                 [--brightness 255] [--working-hue 85] [--waiting-hue 0]
                 [--idle restore|off] [--working-timeout-min 15]
                 [--waiting-timeout-min 480] [--listen 127.0.0.1:17811]
                 [--log-file PATH] [--resnapshot] [--vid 3434 --pid 040b]
keybeacon status                 # combined state + every session
keybeacon set working|waiting|idle|clear [--session NAME]
keybeacon reset                  # forget all sessions
keybeacon hook                   # alternative to curl: forward hook JSON on stdin
keybeacon devices [--all]
keybeacon test
keybeacon install-startup / uninstall-startup
```

Hues use QMK's 0–255 wheel: 0 red, 21 orange, 43 yellow, 85 green, 128 cyan, 170 blue, 213 magenta.

`--fake` simulates the key and logs every lighting change: useful for trying the
hooks without hardware.

## Troubleshooting

* **`keybeacon status` → connection refused** – daemon not running, or (WSL) not reachable; see WSL2 above.
* **`connected: false`** – check `device_error`. The key isn't plugged in, or
  something else holds it (close Keychron Launcher / VIA tabs), or on Linux the udev rule is missing.
  On macOS, if `keybeacon devices` lists the key but opening it fails, allow the binary under
  System Settings › Privacy & Security › Input Monitoring (normally not needed: the daemon only
  opens the vendor-defined raw HID interface, not the keyboard itself).
* **macOS: "cannot be opened because the developer cannot be verified"** – the release binary is
  unsigned. `xattr -d com.apple.quarantine ~/.local/bin/keybeacon`, or build from source with `cargo build --release`.
* **Idle lighting is wrong** – the daemon remembers your lighting in
  `idle-lighting.json` (in `%LOCALAPPDATA%\keybeacon`, `~/Library/Application Support/keybeacon`
  or `~/.local/state/keybeacon`). If you changed it in Keychron Launcher, restart the daemon,
  or pass `--resnapshot`.
* **Key stuck red after closing a terminal** – sessions killed without `SessionEnd`
  stay waiting until `--waiting-timeout-min`. `keybeacon reset` clears them.
* **Debug hooks** – `KEYBEACON_DEBUG=1 keybeacon hook < event.json`, or `RUST_LOG=debug keybeacon daemon`.

## Hardware notes

From Keychron's [Q0 Mini 8K VIA definition](https://www.keychron.com/blogs/news/firmware-and-json-files-of-the-keychron-q0-mini-8k-action-key):
VID `0x3434`, PID `0x040B`, RGB Matrix on VIA channel 3 (brightness=1, effect=2,
speed=3, color=4), effects 0 None, 1 Solid, 2 Breathing, 3 Cycle All, 4 Reactive, 5 Splash.
If a firmware update changes the PID, pass `--pid`.

## Security

See [SECURITY.md](SECURITY.md) for verifying releases (build provenance, checksums)
and the threat model.
