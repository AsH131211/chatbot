#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
VENV="$SCRIPT_DIR/.venv"
PYTHON="$VENV/bin/python"
PIP="$VENV/bin/pip"

_ensure_venv() {
    if [[ -d "$VENV" ]]; then
        if ! grep -q "include-system-site-packages = true" "$VENV/pyvenv.cfg" 2>/dev/null; then
            echo "  [~] Rebuilding venv with --system-site-packages for GTK support..."
            rm -rf "$VENV"
        fi
    fi

    if [[ ! -d "$VENV" ]]; then
        echo "  [~] Creating virtual environment..."
        python3 -m venv --system-site-packages "$VENV"
        rm -f "$VENV/.deps_installed"
    fi

    if [[ ! -f "$VENV/.deps_installed" ]] || \
       [[ "$SCRIPT_DIR/requirements.txt" -nt "$VENV/.deps_installed" ]]; then
        echo "  [~] Installing dependencies..."
        "$PIP" install -q --upgrade pip
        "$PIP" install -q -r "$SCRIPT_DIR/requirements.txt"
        touch "$VENV/.deps_installed"
    fi
}

_ensure_searxng() {
    local searx_port="8888"
    if ! curl -s "http://127.0.0.1:${searx_port}/search" >/dev/null 2>&1; then
        echo "  [~] Starting SearXNG search engine service on port ${searx_port}..."
        systemctl --user start searxng 2>/dev/null || true
        
        # If systemctl start didn't bring it up, launch directly in background
        if ! curl -s "http://127.0.0.1:${searx_port}/search" >/dev/null 2>&1; then
            if [[ -d "$HOME/.local/share/searxng" ]]; then
                SEARXNG_SETTINGS_PATH="$HOME/.local/share/searxng/settings.yml" \
                "$HOME/.local/share/searxng/venv/bin/python" -m searx.webapp >/dev/null 2>&1 &
                disown
            fi
        fi

        # Wait briefly for SearXNG to become responsive
        for _ in {1..10}; do
            if curl -s "http://127.0.0.1:${searx_port}/search" >/dev/null 2>&1; then
                break
            fi
            sleep 0.5
        done
    fi
}

_ensure_venv
_ensure_searxng
cd "$SCRIPT_DIR"

if [[ -f "$SCRIPT_DIR/.env" ]]; then
    set -a
    # shellcheck disable=SC1091
    source "$SCRIPT_DIR/.env"
    set +a
fi

exec "$PYTHON" UI/tui.py

