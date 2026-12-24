"""Run the Claude Usage directory-swap regression against a default binary."""

import argparse
from datetime import datetime
import json
from pathlib import Path
from tempfile import TemporaryDirectory
from threading import Thread
from time import sleep

from protocol import Worker, rows


def check(bin_dir, delay):
    with TemporaryDirectory(prefix="tezbar-usage-scope-") as folder:
        work = Path(folder)
        projects = work / "projects"
        project = projects / "z_last"
        project.mkdir(parents=True)
        outside = work / "synthetic-outside"
        outside.mkdir()
        timestamp = datetime.now().astimezone().isoformat()

        def row(message, tokens):
            return (json.dumps({
                "type": "assistant", "timestamp": timestamp, "requestId": message,
                "sessionId": "scope-fixture", "message": {
                    "id": message, "model": "fixture-model", "content": "x" * 600,
                    "usage": {"input_tokens": tokens, "output_tokens": 0},
                },
            }) + "\n").encode()

        filler = row("filler", 10) * 30_000
        for index in range(4):
            (projects / f"a{index}.jsonl").write_bytes(filler)
        (project / "log.jsonl").write_bytes(row("inside", 111))
        (outside / "log.jsonl").write_bytes(row("outside", 999))
        swap_errors = []

        def swap():
            try:
                sleep(delay)
                project.rename(projects / "hold")
                project.symlink_to(outside, target_is_directory=True)
            except OSError as error:
                swap_errors.append(error)

        with Worker(bin_dir, "ccusage", work, "http://127.0.0.1:1") as worker:
            preferences = {"usageLogsDirectory": str(projects)}

            def launch(session):
                view = worker.launch("ccusage", session=session, preferences=preferences)
                return [item.get("subtitle", "") for item in rows(view)]

            baseline = launch("baseline")
            assert any("121 tokens" in label for label in baseline), baseline
            racer = Thread(target=swap)
            racer.start()
            try:
                concurrent = launch("concurrent")
            finally:
                racer.join()
            if swap_errors:
                raise swap_errors[0]
            stable_link = launch("stable-link")
            assert any("121 tokens" in label for label in stable_link), stable_link
            assert all("1009 tokens" not in label and "1120 tokens" not in label for label in concurrent), concurrent
            print("Claude Usage kept the scan inside its configured directory after a directory swap")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("bins", type=Path)
    parser.add_argument("--delay", type=float, default=0.13)
    args = parser.parse_args()
    check(args.bins.resolve(strict=True), args.delay)
