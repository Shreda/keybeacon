# keybeacon

Turns a [Keychron Q0 Mini 8K action key](https://www.keychron.com/products/keychron-q0-mini-8k-action-key)
into a status light for Claude Code. The key is solid green while Claude is working and
flashes red when Claude is waiting for you. When no session is active it goes back to
your own lighting.

Runs on macOS, Windows and Linux. Several Claude sessions can share one key: if any
session is waiting, the key flashes red.

```mermaid
flowchart LR
    subgraph claude["Claude Code sessions"]
        S1["session A + keybeacon plugin"]
        S2["session B + keybeacon plugin"]
    end
    D["keybeacon daemon<br/>127.0.0.1:17811"]
    K[("Q0 Mini 8K")]
    S1 -- "hook events" --> D
    S2 -- "hook events" --> D
    D -- "USB (VIA protocol)" --> K
```

```mermaid
stateDiagram-v2
    direction LR
    [*] --> Idle: session starts
    Idle --> Working: you send a prompt
    Working --> Waiting: Claude finishes, asks permission or is interrupted
    Waiting --> Working: you answer
    Working --> Idle: no events for 15 min
    Waiting --> Idle: 8 h with no answer
    note right of Working: solid green
    note right of Waiting: flashing red
    note left of Idle: your lighting
```

The plugin's hooks send each Claude Code event to the daemon, and the daemon sets the
key's colour. Colour changes are never saved to the key, so unplugging it restores your
lighting. No firmware changes are needed.

## Install on macOS

```sh
gh release download --repo Shreda/keybeacon --pattern '*aarch64-apple*'   # Intel Macs: '*x86_64-apple*'
tar -xzf keybeacon-aarch64-apple-darwin.tar.gz
mkdir -p ~/.local/bin && mv keybeacon ~/.local/bin/
export PATH="$HOME/.local/bin:$PATH"   # add this line to ~/.zshrc too

keybeacon devices           # should list 3434:040b ... <-- VIA raw HID
keybeacon test              # green for 3 s, red flash for 4 s, then your lighting
keybeacon install-startup   # starts the daemon now and at every login
```

Close Keychron Launcher before running `test`. If macOS refuses to open the binary
because it's unsigned, run `xattr -d com.apple.quarantine ~/.local/bin/keybeacon`.

Then in Claude Code:

```
/plugin marketplace add Shreda/keybeacon
/plugin install keybeacon@keybeacon
```

Restart Claude Code to load the hooks.

## Install on Windows and Linux

Download the matching archive from [Releases](https://github.com/Shreda/keybeacon/releases)
and follow the macOS steps. Put the binary somewhere permanent before running
`install-startup`, because the login item records its path.

On Windows, `install-startup` adds a hidden launcher to your Startup folder. Run the
`wscript` command it prints to start the daemon without logging out.

On Linux, first let your user open the key, then enable the systemd user service that
`install-startup` writes:

```sh
sudo cp contrib/99-keybeacon.rules /etc/udev/rules.d/
sudo udevadm control --reload && sudo udevadm trigger
keybeacon install-startup
systemctl --user daemon-reload && systemctl --user enable --now keybeacon
```

### WSL2

Run the Windows binary, since the key is attached to Windows, and install the plugin in
Claude Code inside WSL. Put `keybeacon.exe` in a folder on your Windows PATH. WSL can
see that PATH, so the hooks find and run the Windows binary, and it reaches the daemon
on Windows without any network setup. Each hook takes about 150 ms this way.

To make hooks faster, also install the Linux binary in WSL (`~/.local/bin/keybeacon`).
The hooks prefer it, but it only reaches the Windows daemon when WSL uses mirrored
networking (`networkingMode=mirrored` in `.wslconfig`).

## Install without the marketplace

Build from source:

```sh
git clone https://github.com/Shreda/keybeacon.git
cd keybeacon
cargo build --release
install -m 755 target/release/keybeacon ~/.local/bin/
```

Then load the hooks in one of these ways:

```sh
# Add your clone as a local marketplace (in Claude Code)
/plugin marketplace add /path/to/keybeacon
/plugin install keybeacon@keybeacon

# Try it for one session
claude --plugin-dir /path/to/keybeacon/plugins/keybeacon

# Or copy the hooks into ~/.claude/settings.json, keeping your existing hooks (needs jq)
cp ~/.claude/settings.json ~/.claude/settings.json.bak
jq --slurpfile kb plugins/keybeacon/hooks/hooks.json '
  ($kb[0].hooks | map_values(map(.hooks |= map(.command = "keybeacon hook")))) as $new
  | .hooks = reduce ($new | to_entries[]) as $e
      (.hooks // {}; .[$e.key] = ((.[$e.key] // []) + $e.value))
' ~/.claude/settings.json.bak > ~/.claude/settings.json
```

To remove copied hooks later, restore the backup. Copied hooks run `keybeacon hook`, so
the binary must be on the PATH Claude Code starts with.

The plugin's hooks run `keybeacon hook`, which forwards each event to the daemon and
never fails. They look for the binary in `$KEYBEACON_BIN`, then on PATH, then in
`~/.local/bin`, then for `keybeacon.exe`. If none is found the hooks do nothing.

## Usage

```
keybeacon status              show the current state and each session
keybeacon reset               forget all sessions
keybeacon set waiting         set a state by hand (working, waiting, idle, clear)
keybeacon daemon --fake       run without the key and log each colour change
keybeacon uninstall-startup   stop the daemon starting at login
```

Daemon options go after `install-startup` or `daemon`, for example
`keybeacon install-startup --waiting-style breathe`:

| Option | Default | |
| --- | --- | --- |
| `--waiting-style` | `blink` | `breathe` uses the key's own slow pulse |
| `--blink-ms` | `500` | on and off time when blinking |
| `--brightness` | `255` | 0 to 255 |
| `--working-hue`, `--waiting-hue` | `85`, `0` | 0 red, 43 yellow, 85 green, 128 cyan, 170 blue, 213 magenta |
| `--idle` | `restore` | `off` turns the LEDs off when idle |
| `--working-timeout-min` | `15` | |
| `--waiting-timeout-min` | `480` | |
| `--listen` | `127.0.0.1:17811` | |

`keybeacon --help` lists everything.

## Troubleshooting

If `keybeacon status` says connection refused, the daemon isn't running or (on WSL)
can't be reached.

If status shows `"connected": false`, read `device_error`. Usually the key is unplugged,
Keychron Launcher has it open, or on Linux the udev rule is missing.

Turning the key red when you press Esc to interrupt Claude needs Claude Code 2.1.335 or
later. On older versions the key stays green until your next prompt or the 15-minute
timeout. If you close a terminal without exiting
Claude, that session stays red until the 8-hour timeout; `keybeacon reset` clears it.

The key stays green while Claude's background agents (subagents, workflows, teammates)
are still running after its turn ends, and turns red when they finish. Background shell
commands such as a dev server don't keep it green.

If idle lighting comes back wrong after you change it in Keychron Launcher, restart the
daemon with `--resnapshot`.

Logs are in `~/Library/Application Support/keybeacon/daemon.log` (macOS),
`%LOCALAPPDATA%\keybeacon\daemon.log` (Windows) or `journalctl --user -u keybeacon`
(Linux). Add `RUST_LOG=debug` to see every hook event.

## Verifying downloads

Releases are built by GitHub Actions and signed with build provenance. With `gh` 2.49 or later:

```sh
gh attestation verify keybeacon-aarch64-apple-darwin.tar.gz --repo Shreda/keybeacon
```

See [SECURITY.md](SECURITY.md) for checksums and how to report a vulnerability.
