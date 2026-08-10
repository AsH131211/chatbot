#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
VENV="$SCRIPT_DIR/.venv"
PYTHON="$VENV/bin/python"
PIP="$VENV/bin/pip"

_ensure_venv() {
    if [[ ! -d "$VENV" ]]; then
        echo "  [~] Creating virtual environment..."
        python3 -m venv "$VENV"
    fi

    if [[ ! -f "$VENV/.deps_installed" ]] || \
       [[ "$SCRIPT_DIR/requirements.txt" -nt "$VENV/.deps_installed" ]]; then
        echo "  [~] Installing dependencies..."
        "$PIP" install -q --upgrade pip
        "$PIP" install -q -r "$SCRIPT_DIR/requirements.txt"
        touch "$VENV/.deps_installed"
    fi
}

_ensure_venv
cd "$SCRIPT_DIR"
exec "$PYTHON" UI/tui.py
