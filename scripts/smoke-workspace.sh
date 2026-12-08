#!/usr/bin/env bash
set -euo pipefail
export XDG_RUNTIME_DIR=$(mktemp -d)
export JARVIS_CONFIG="$XDG_RUNTIME_DIR/config.json"
export JARVIS_WORKSPACE_ROOT="$XDG_RUNTIME_DIR/workspace"
mkdir "$JARVIS_WORKSPACE_ROOT"
printf 'WORKSPACE_OK\n' >"$JARVIS_WORKSPACE_ROOT/notes.txt"
printf 'OUTSIDE_SECRET\n' >"$XDG_RUNTIME_DIR/outside.txt"
ln -s "$XDG_RUNTIME_DIR/outside.txt" "$JARVIS_WORKSPACE_ROOT/escape"
ln -s "$XDG_RUNTIME_DIR" "$JARVIS_WORKSPACE_ROOT/outside-directory"
jarvis=${1:-target/release/jarvis}
"$jarvis" serve &
daemon=$!
trap 'kill -TERM "$daemon" 2>/dev/null || true; wait "$daemon" 2>/dev/null || true' EXIT
for i in {1..30}; do
    "$jarvis" status >/dev/null 2>&1 && break
    sleep .05
done
approve() {
    local proposal id
    proposal=$("$jarvis" "$@")
    id=$(sed -n 's/^Confirm with: jarvis confirm //p' <<< "$proposal")
    [[ "$id" =~ ^[0-9]+$ ]] || return 1
    "$jarvis" confirm "$id"
}
approve ask '/read notes.txt' | rg 'WORKSPACE_OK'
for path in '../outside.txt' 'escape' 'outside-directory/outside.txt'; do
    if approve ask "/read $path"; then printf 'Unexpected access: %s\n' "$path"; exit 1; fi
done
approve tool '{"action":"find","directory":".","pattern":"*.txt"}' | rg 'notes.txt'
approve tool '{"action":"edit","path":"notes.txt","old":"WORKSPACE_OK","new":"EDIT_OK"}'
approve terminal 'cat notes.txt' | rg 'EDIT_OK'
approve terminal 'for fd in /proc/$$/fd/*; do case "${fd##*/}" in 0|1|2) ;; *) exit 1 ;; esac; done; printf NO_LEAKED_WORKSPACE_FD' | rg NO_LEAKED_WORKSPACE_FD
approve terminal 'test ! -e /home/ash && test ! -e /etc/passwd && test -z "${JARVIS_CONFIG:-}" && printf SHELTERED' | rg 'SHELTERED'
expect_terminal_denial() {
    local message=$1 command=$2 output
    if output=$(approve terminal "$command" 2>&1); then
        printf 'Unexpected sandbox access\n' >&2
        return 1
    fi
    rg -i -- "$message" <<< "$output"
}
expect_terminal_denial 'read-only file system' 'echo modified > notes.txt'
expect_terminal_denial 'operation not permitted' 'echo x >/dev/tcp/127.0.0.1/8080'
expect_terminal_denial 'operation not permitted' "python -c 'import socket; socket.socket(socket.AF_UNIX)'"
