"""A stateless Needle tool-selection worker. Rust owns validation and execution."""
import json
import os
import sys
from contextlib import redirect_stdout

os.environ["CACTUS_TELEMETRY"] = "0"
with redirect_stdout(sys.stderr):
    import cactus

    def tool(name, description, properties):
        return {"name": name, "description": description, "parameters": {
            "type": "object", "properties": properties, "required": list(properties),
            "additionalProperties": False,
        }}

    def text(description, maximum):
        return {"type": "string", "description": description, "maxLength": maximum}

    inspect = tool("inspect_local", "Read local device usage or list a requested local directory.", {
        "operation": {"type": "string", "enum": ["list", "space", "working_directory", "graphics", "memory", "cpu", "processes", "uptime"]},
        "path": text("Literal directory path from the request", 160),
        "hidden": {"type": "boolean"},
    })
    inspect["parameters"]["required"] = ["operation"]
    route = cactus.Cactus(
        tools=[
            inspect,
            tool("search_memory", "Recall explicitly requested past conversations, preferences or decisions.",
                 {"query": text("Relevant words copied from the request", 140)}),
            tool("search_web", "Look up explicitly requested current or external public information.",
                 {"query": text("Focused public search terms from the request", 140)}),
        ],
        weights=os.environ.get("JARVIS_NEEDLE_WEIGHTS"),
        auto_date=False,
        stateless=True,
    )
    extract = cactus.Cactus(
        tools=[
            tool("save_memory", "Save a durable fact explicitly stated by the user, never a question or a guess.", {
                "category": {"type": "string", "enum": ["preference", "project", "configuration", "decision", "fact"]},
                "subject": text("Stable subject copied from the user's statement", 60),
            }),
        ],
        weights=os.environ.get("JARVIS_NEEDLE_WEIGHTS"),
        auto_date=False,
        stateless=True,
    )
print('{"ready":true}', flush=True)
for line in sys.stdin:
    try:
        job = json.loads(line)
        agent = route if job["operation"] == "route" else extract
        with redirect_stdout(sys.stderr):
            reply = agent.complete(job["text"], max_new_tokens=100)
        calls = reply.get("function_calls", []) if reply.get("success") else []
        if reply.get("validation", {}).get("ungrounded"):
            calls = []
        print(json.dumps(calls[:2], ensure_ascii=True), flush=True)
    except Exception:
        print("[]", flush=True)
