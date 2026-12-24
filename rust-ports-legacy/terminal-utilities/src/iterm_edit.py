import json
import os
from pathlib import Path
import shlex
import sys

request = Path.cwd()
files = json.loads((request / "files.json").read_bytes())
os.chdir(Path.home())
(request / "files.json").unlink()
(request / "edit.py").unlink()
request.rmdir()
editor = shlex.split(os.environ.get("EDITOR") or os.environ.get("VISUAL") or "vi")
try:
    os.execvp(editor[0], editor + files)
except (IndexError, OSError) as error:
    sys.exit(f"Cannot start the configured editor: {error}")

