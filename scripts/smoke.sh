#!/usr/bin/env bash
set -euo pipefail

if [[ $# -lt 2 ]]; then
  printf 'Usage: %s PATH_TO_JARVIS MAIN_GGUF [COMMAND_GGUF]\n' "$0" >&2
  exit 2
fi

jarvis=$(realpath "$1")
model=$(realpath "$2")
router=${3:+$(realpath "$3")}
run_dir=$(mktemp -d)
export XDG_RUNTIME_DIR=$run_dir
export JARVIS_CONFIG="$run_dir/config.json"
jq -n --arg model "$model" --arg router "$router" --arg workspace "$run_dir" '{
  main_model: $model,
  workspace_root: $workspace,
  command_model: (if $router == "" then null else $router end)
}' > "$JARVIS_CONFIG"
"$jarvis" serve > "$run_dir/daemon.log" 2>&1 &
daemon=$!

cleanup() {
  kill "$daemon" 2>/dev/null || true
  wait "$daemon" 2>/dev/null || true
  printf 'Daemon logs and fixtures: %s\n' "$run_dir"
}
trap cleanup EXIT
for ((attempt = 0; attempt < 50; attempt++)); do
  [[ -S "$run_dir/jarvis/assistant.sock" ]] && break
  sleep .1
done

"$jarvis" tool '{"action":"system"}' | rg 'GiB available'
printf 'The original text.\n' > "$run_dir/document.txt"
payload=$(jq -cn --arg path "$run_dir/document.txt" '{action:"edit", path:$path, old:"original", new:"updated"}')
proposal=$("$jarvis" tool "$payload")
approval=$(sed -n 's/^Confirm with: jarvis confirm //p' <<< "$proposal")
[[ "$approval" =~ ^[0-9]+$ ]]
rg 'original' "$run_dir/document.txt"
"$jarvis" confirm "$approval"
rg 'updated' "$run_dir/document.txt"
if "$jarvis" confirm "$approval"; then
  printf 'An approval could be reused\n' >&2
  exit 1
fi

if [[ -n "$router" ]]; then
  time "$jarvis" ask 'Show system resource usage.' | rg 'GiB available'
  time "$jarvis" ask 'Set the volume to 37 percent.' | rg 'Confirm with: jarvis confirm'
  "$jarvis" cancel
fi

time "$jarvis" ask 'In one sentence, what is 7 times 8?'
time "$jarvis" ask 'What number did you just tell me? Answer in five words.'
