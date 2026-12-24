#!/usr/bin/python3
"""Local BetterDisplay-compatible executable. Reads and writes only its fixture directory."""
import json
from pathlib import Path
import sys

base = Path(__file__).resolve().parents[3]
data = base / "fixture-state.json"
content = json.loads(data.read_text())
verb, *args = sys.argv[1:]
options = dict(arg[1:].split("=", 1) if "=" in arg else (arg[1:], "") for arg in args)
if verb == "get" and "identifiers" in options:
    if "displayWithMainStatus" in options:
        print(json.dumps(content["devices"][0]))
    else:
        print(",\n".join(json.dumps(device) for device in content["devices"]))
    sys.exit(0)
tag = options.get("tagID")
if tag is None:
    tag = next(str(item["tagID"]) for item in content["devices"] if item["UUID"].lower() == options["UUID"])
device = content["values"][tag]
feature = options.get("feature", options.get("vcp"))
if verb == "get":
    if feature not in device:
        sys.exit(1)
    print(device[feature])
elif verb == "set":
    with (base / "mutations.jsonl").open("a") as stream:
        stream.write(json.dumps(sys.argv[1:]) + "\n")
    device[feature] = options["value"]
    data.write_text(json.dumps(content))
    print("OK")
else:
    sys.exit(1)
