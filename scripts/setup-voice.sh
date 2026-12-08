#!/usr/bin/env bash
set -euo pipefail

project=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)
runtime="$project/voice/.runtime"
app="$project/voice/ten"
python=${JARVIS_VOICE_PYTHON:-python3}
mkdir -p -- "$runtime/lib"
temporary=$(mktemp -d)
trap 'rm -rf -- "$temporary"' EXIT

curl -fsSL --max-time 180 -o "$temporary/ten.zip" \
    https://github.com/TEN-framework/ten-framework/releases/download/0.11.63/ten_packages-linux-gcc-release-x64.zip
printf '%s  %s\n' c86f168eb20076146ab286d08c6a275888c56f0ab5e6ffcb85717bf7ab955fca "$temporary/ten.zip" |
    sha256sum -c -
curl -fsSL --max-time 45 -o "$temporary/libten_vad.so" \
    https://raw.githubusercontent.com/TEN-framework/ten-vad/v1.0/lib/Linux/x64/libten_vad.so
printf '%s  %s\n' 5abfe6bf6e9a4fcea6b440240f0a9a0f431ab5006e48a4e16465ebe681ffd90f "$temporary/libten_vad.so" |
    sha256sum -c -

unzip -oq "$temporary/ten.zip" 'ten_packages/system/ten_runtime/*' \
    'ten_packages/system/ten_runtime_python/*' 'ten_packages/addon_loader/python_addon_loader/*' -d "$app"
install -m 0644 "$temporary/libten_vad.so" "$runtime/lib/libten_vad.so"
uv pip install --upgrade --target "$runtime/site" --python "$python" \
    sherpa-onnx==2.0.3 piper-tts==1.9.0
if [[ ! -f "$project/voice/models/kokoro-multi-lang-v1_0/model.onnx" ]]; then
    curl -fsSL --max-time 300 -o "$temporary/kokoro.tar.bz2" \
        https://github.com/k2-fsa/sherpa-onnx/releases/download/tts-models/kokoro-multi-lang-v1_0.tar.bz2
    printf '%s  %s\n' 60703707bc05ccd48d60e1eb723f38b07d6e474795a0b6a588d7220400e0f7a4 "$temporary/kokoro.tar.bz2" |
        sha256sum -c -
    tar -xjf "$temporary/kokoro.tar.bz2" -C "$temporary" --no-same-owner --no-same-permissions
    mkdir -p -- "$project/voice/models"
    mv -T -- "$temporary/kokoro-multi-lang-v1_0" "$project/voice/models/kokoro-multi-lang-v1_0"
fi
printf 'Local voice runtime installed. Enable the microphone in JARVIS to use it.\n'
