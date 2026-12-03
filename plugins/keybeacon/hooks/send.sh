#!/bin/sh
# Forward the Claude Code hook event on stdin to the keybeacon daemon.
# Hooks run with Claude's PATH, which may not include ~/.local/bin when Claude
# is started from an app, so check the usual install spots. Never fails.
for bin in "$KEYBEACON_BIN" keybeacon "$HOME/.local/bin/keybeacon" keybeacon.exe; do
  if [ -n "$bin" ] && command -v "$bin" >/dev/null 2>&1; then
    exec "$bin" hook
  fi
done
exit 0
