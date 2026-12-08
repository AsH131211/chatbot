#!/usr/bin/env bash
set -euo pipefail

project=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
binary=${JARVIS_BIN:-"$project/target/release/jarvis"}
mode=${1:-gui}
export JARVIS_VOICE_HOME=${JARVIS_VOICE_HOME:-"$project/voice"}
export JARVIS_WORKSPACE_ROOT=${JARVIS_WORKSPACE_ROOT:-"$project"}

if [[ "$mode" == "--help" || "$mode" == "-h" ]]; then
    cat <<'HELP'
Usage: ./jarvis.sh [both|gui|capsule|cli|settings|ask TEXT|agent TASK|web QUERY|terminal COMMAND|tool JSON|confirm ID|status|mcp]

With no arguments, open the browser UI. Use ./jarvis.sh cli for a terminal
prompt, or ./jarvis.sh both to open both interfaces.
HELP
    exit 0
fi

if [[ ! -x "$binary" ]]; then
    printf 'JARVIS binary missing. Run cargo build --release --locked in %s.\n' "$project" >&2
    exit 1
fi

if [[ "$mode" == "mcp" ]]; then
    exec "$binary" mcp
fi

case "$mode" in
    both|gui|capsule|cli|settings|ask|agent|web|terminal|tool|confirm|status|interrupt|cancel|forget|reload) ;;
    *) printf 'Unknown launcher mode: %s. See ./jarvis.sh --help.\n' "$mode" >&2; exit 2 ;;
esac

if [[ -z "${XDG_RUNTIME_DIR:-}" ]]; then
    printf 'XDG_RUNTIME_DIR is required. Run JARVIS from your login session.\n' >&2
    exit 1
fi

if ! "$binary" status >/dev/null 2>&1; then
    umask 077
    log_dir=${XDG_STATE_HOME:-"$HOME/.local/state"}/jarvis
    mkdir -p -- "$log_dir"
    nohup "$binary" serve </dev/null >>"$log_dir/daemon.log" 2>&1 &
    ready=false
    for ((attempt = 0; attempt < 60; attempt++)); do
        if "$binary" status >/dev/null 2>&1; then
            ready=true
            break
        fi
        sleep .05
    done
    if [[ "$ready" == false ]]; then
        printf 'JARVIS daemon did not start. See %s/daemon.log.\n' "$log_dir" >&2
        exit 1
    fi
fi

case "$mode" in
    both)
        if [[ ! -t 0 ]]; then
            exec "$binary" ui
        fi
        state_dir=${XDG_STATE_HOME:-"$HOME/.local/state"}/jarvis
        umask 077
        mkdir -p -- "$state_dir"
        nohup "$binary" ui </dev/null >>"$state_dir/ui.log" 2>&1 &
        ;;
    gui) if (( $# )); then shift; fi; exec "$binary" ui "$@" ;;
    cli) ;;
    *) exec "$binary" "$@" ;;
esac

"$binary" session &
session_pid=$!
trap 'kill "$session_pid" 2>/dev/null || true; wait "$session_pid" 2>/dev/null || true' EXIT
trap 'exit 130' INT
trap 'exit 143' TERM HUP

printf 'JARVIS CLI. Ctrl+D exits. Use /confirm ID or /cancel for a pending action.\n'
while IFS= read -r -p 'JARVIS > ' line; do
    if [[ -n "$line" ]]; then
        "$binary" ask "$line" || true
    fi
done
