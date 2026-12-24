"""Drive real process binaries with synthetic beta.24 host replies, competing sessions, and disposable profiles."""
import argparse
import csv
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import platform
from queue import Empty
import subprocess
import sys
from tempfile import TemporaryDirectory
import time
from uuid import uuid4

ROOT = Path(__file__).resolve().parents[1]
REPO = ROOT.parents[1]
HARNESS = REPO / "rust-ports-wave4/search-reference/tests/test_protocol.py"


def load_wire(bins):
    spec = importlib.util.spec_from_file_location("wire", HARNESS)
    wire = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(wire)
    wire.ROOT = ROOT
    wire.BINS = bins
    return wire


def verify_pins(bins):
    pins = json.loads((ROOT / "source-pins.json").read_text(encoding="utf-8"))
    with (REPO / "rust-ports-wave1/queue.csv").open(encoding="utf-8", newline="") as f:
        queue_rows = {row["storeId"]: row for row in csv.DictReader(f)}
    pq_entries = {
        e["storeId"]: e
        for e in json.loads(
            (REPO / "docs/rust-ports-store/PORTING-QUEUE.json").read_text(encoding="utf-8")
        )["entries"]
    }
    suffix = ".exe" if os.name == "nt" else ""
    for slug, pin in pins["sources"].items():
        manifest = json.loads((ROOT / slug / "extension.json").read_text(encoding="utf-8"))
        upstream_bytes = (ROOT / "upstream" / slug / "package.json").read_bytes()
        upstream = json.loads(upstream_bytes)
        assert hashlib.sha256(upstream_bytes).hexdigest() == pin["sourceManifestSha256"], slug
        assert manifest["schemaVersion"] == 3 and manifest["protocolVersion"] == 1
        assert manifest["runtime"] == "rust" and manifest["execution"] == "process"
        assert manifest["id"] == pin["nativeId"] == f"com.tezbar.native.{slug}"
        assert manifest["slug"] == slug
        assert pin["storeId"] in manifest["replaces"]
        assert (ROOT / slug / manifest["icon"]).is_file()
        assert [(c["name"], c["mode"]) for c in manifest["commands"]] == [
            (c["name"], c["mode"]) for c in upstream["commands"]
        ], slug
        assert [p["name"] for p in manifest.get("preferences", [])] == [
            p["name"] for p in upstream.get("preferences", [])
        ], slug
        assert all(
            c["runtime"] == "rust"
            and c["launcher"]["id"] == f"extcmd:raycast.{slug}:{c['name']}"
            for c in manifest["commands"]
        )
        pq = pq_entries[pin["storeId"]]
        assert pq["storeUrl"] == pin["storeUrl"]
        assert pq["sourceCommit"] == pin["sourceCommit"]
        assert pq["sourcePath"] == pin["sourcePath"]
        qr = queue_rows[pin["storeId"]]
        assert int(qr["position"]) == pin["queuePosition"], slug
        assert qr["storeUrl"] == pin["storeUrl"]
        assert qr["sourceCommit"] == pin["sourceCommit"]
        for rel, expected_sha in pin["inspectedFiles"].items():
            assert hashlib.sha256((ROOT / "upstream" / slug / rel).read_bytes()).hexdigest() == expected_sha

        exe = bins / f"{slug}{suffix}"
        assert exe.is_file(), f"Missing binary {exe}"
        info = json.loads(subprocess.check_output([str(exe), "--protocol-info"], text=True, timeout=15))
        assert info["id"] == manifest["id"]
        assert info["version"] == manifest["version"]
        assert info["protocol"] == 1
        assert set(info["commands"]) == set(pin["commands"].keys())
        self_test = subprocess.run([str(exe), "--self-test"], capture_output=True, text=True, timeout=15)
        assert self_test.returncode == 0, self_test.stderr
    return sorted(pins["sources"])


def check_one_thing(wire, temp):
    data = temp / "ot-data"
    effects = {
        "host.tray.set": lambda _: True,
        "host.tray.remove": lambda _: True,
        "host.background.retain": lambda params: {"retained": True, "key": params["key"]},
        "host.background.release": lambda params: {"retained": False, "key": params["key"]},
        "host.window.visibility": lambda _: True,
        "host.navigation.popToRoot": lambda _: {"status": "accepted"},
    }
    if platform.system() != "Darwin":
        with wire.Process("one-thing", data, "", effects=effects) as proc:
            proc.open("ot-win", "set-one-thing", arguments={"oneThing": "Test"}, error="requires macOS")
        return "honest macOS-only runtime refusal on Windows"

    # 1. Argument set, competing form sessions, single-task replacement, empty validation
    with wire.Process("one-thing", data, "", effects=effects) as proc:
        res = proc.open("set1", "set-one-thing", arguments={"oneThing": "Ship wave 8"})
        assert res["mode"] == "no-view" and "Ship wave 8" in res["message"]
        tray = next(p for m, p in reversed(proc.calls) if m == "host.tray.set")
        assert tray["resourceId"] == "one-thing"
        assert tray["title"] == "Ship wave 8"
        assert tray["items"][0]["commandName"] == "set-one-thing"
        assert tray["items"][1]["id"] == "remove"
        retain = next(p for m, p in reversed(proc.calls) if m == "host.background.retain")
        assert retain == {"key": "one-thing", "durable": True, "data": {}}

        # Two competing sessions open set-one-thing form concurrently
        form_a = proc.open("setA", "set-one-thing")
        form_b = proc.open("setB", "set-one-thing")
        assert wire.fields(form_a)["text"]["defaultValue"] == "Ship wave 8"
        assert wire.fields(form_b)["text"]["defaultValue"] == "Ship wave 8"

        proc.act("setA", wire.action(form_a, "Set the Thing"), text="   ", error="Enter your One Thing")
        res_a = proc.act("setA", wire.action(form_a, "Set the Thing"), text="Single Task A")
        assert res_a["mode"] == "no-view" and "Single Task A" in res_a["message"]

        # Competing session B submits and replaces the single task cleanly
        res_b = proc.act("setB", wire.action(form_b, "Set the Thing"), text="Single Task B")
        assert res_b["mode"] == "no-view" and "Single Task B" in res_b["message"]
        tray_b = next(p for m, p in reversed(proc.calls) if m == "host.tray.set")
        assert tray_b["title"] == "Single Task B"

        proc.open("show1", "show-one-thing")
        tray_show = next(p for m, p in reversed(proc.calls) if m == "host.tray.set")
        assert tray_show["title"] == "Single Task B"

    # 2. Restart process -> durable background.activate restores configured menu
    with wire.Process("one-thing", data, "", effects=effects) as proc2:
        act_res = proc2.request("background.activate", key="one-thing", data={})
        assert act_res is True
        tray_restored = next(p for m, p in reversed(proc2.calls) if m == "host.tray.set")
        assert tray_restored["title"] == "Single Task B"
        retain2 = next(p for m, p in reversed(proc2.calls) if m == "host.background.retain")
        assert retain2 == {"key": "one-thing", "durable": True, "data": {}}

        # Tray background remove clears store, removes tray, and releases durable lease
        proc2.request("background.event", resourceId="one-thing", actionId="remove")
        assert [m for m, _ in proc2.calls[-2:]] == ["host.tray.remove", "host.background.release"]

    # 3. Restart after removal -> background.activate does NOT restore tray
    with wire.Process("one-thing", data, "", effects=effects) as proc3:
        proc3.request("background.activate", key="one-thing", data={})
        assert not any(m == "host.tray.set" for m, _ in proc3.calls)
        assert ("host.tray.remove", {"resourceId": "one-thing"}) in proc3.calls
        assert ("host.background.release", {"key": "one-thing"}) in proc3.calls

        form_empty = proc3.open("set3", "set-one-thing")
        assert wire.fields(form_empty)["text"]["defaultValue"] == ""
        proc3.act("set3", wire.action(form_empty, "Set the Thing"), text="Temporary")
        calls_before_rem = len(proc3.calls)
        rem_res = proc3.open("rem", "remove-one-thing")
        assert rem_res["mode"] == "no-view" and "Removed One Thing" in rem_res["message"]
        rem_calls = proc3.calls[calls_before_rem:]
        assert ("host.tray.remove", {"resourceId": "one-thing"}) in rem_calls
        assert ("host.background.release", {"key": "one-thing"}) in rem_calls

    # Delay a tray write while another session removes the same resource.
    with wire.Process("one-thing", data, "", effects=effects) as proc4:
        set_id = f"h:{uuid4()}"
        remove_id = f"h:{uuid4()}"
        proc4.send({"type": "request", "id": set_id, "method": "session.open", "params": {
            "sessionId": "delayed-set", "commandName": "set-one-thing",
            "argumentValues": {"oneThing": "Delayed work"}, "preferences": {}, "launchContext": {},
        }})
        tray_set = proc4.frame()
        assert tray_set["method"] == "host.tray.set"
        proc4.send({"type": "request", "id": remove_id, "method": "session.open", "params": {
            "sessionId": "competing-remove", "commandName": "remove-one-thing",
            "argumentValues": {}, "preferences": {}, "launchContext": {},
        }})
        try:
            premature = proc4.frames.get(timeout=0.25)
        except Empty:
            pass
        else:
            raise AssertionError(f"Removal overtook the pending tray update: {premature}")
        proc4.send({"type": "response", "id": tray_set["id"], "result": True})
        pending = {set_id, remove_id}
        tray_and_lease = [tray_set["method"]]
        while pending:
            frame = proc4.frame()
            if frame["type"] == "request":
                method = frame["method"]
                if method.startswith(("host.tray.", "host.background.")):
                    tray_and_lease.append(method)
                reply = effects[method](frame["params"])
                proc4.send({"type": "response", "id": frame["id"], "result": reply})
            elif frame["type"] == "response":
                assert frame["id"] in pending and "error" not in frame, frame
                pending.remove(frame["id"])
        assert tray_and_lease == ["host.tray.set", "host.background.retain",
                                  "host.tray.remove", "host.background.release"]
        form = proc4.open("after-concurrent-remove", "set-one-thing")
        assert wire.fields(form)["text"]["defaultValue"] == ""

    return "argument & form set, competing sessions, serialized tray updates, durable restore, show/remove, clean restart"


def backdate_running_timer(data_dir: Path, delta_ms: int):
    store_path = data_dir / "time-tracking" / "storage.json"
    store = json.loads(store_path.read_text(encoding="utf-8"))
    running_id = store["runningTimer"]
    assert running_id and running_id in store["timers"], store
    store["timers"][running_id]["start"] -= delta_ms
    store_path.write_text(json.dumps(store), encoding="utf-8")
    return running_id


def check_time_tracking(wire, temp):
    data = temp / "tt-data"
    csv_dir = temp / "tt-csv"
    csv_dir.mkdir()
    effects = {
        "host.clipboard.write": lambda _: True,
        "host.dialog.confirm": lambda _: {"response": 1},
        "host.window.visibility": lambda _: True,
        "host.shell.open": lambda _: True,
        "host.shell.reveal": lambda _: True,
        "host.navigation.popToRoot": lambda _: {"status": "accepted"},
    }
    prefs = {"exportDirectory": str(csv_dir), "commaReplacement": "+"}

    with wire.Process("time-tracking", data, "", effects=effects) as proc:
        # 1. Start and stop timer (verifies stopped E0382 fix and post-atomic-write message)
        res = proc.open("s1", "start-timer", preferences=prefs, arguments={"name": "Client, Work", "tag": "billable"})
        assert res["mode"] == "no-view" and "Started Client, Work" in res["message"]
        assert ("host.window.visibility", {"visible": False}) in proc.calls
        stop_res = proc.open("stop1", "stop-timer", preferences=prefs)
        assert stop_res["mode"] == "no-view" and "Stopped Client, Work:" in stop_res["message"]
        stop_empty = proc.open("stop2", "stop-timer", preferences=prefs)
        assert stop_empty["message"] == "No timer running"

        # 2. View project timers, export CSV, edit validation, edit submit
        view = proc.open("vpt", "view-project-timers", preferences=prefs)
        assert wire.titles(view) == ["Client, Work"]
        view = proc.act("vpt", wire.action(view, "Export Timers as CSV", "Client, Work"))
        exported = list(csv_dir.glob("projecttimer*.csv"))
        assert len(exported) == 1
        assert "Client+ Work,billable" in exported[0].read_text(encoding="utf-8")

        edit_form = proc.act("vpt", wire.action(view, "Edit Timer", "Client, Work"))
        proc.act(
            "vpt",
            wire.action(edit_form, "Submit"),
            name="Client Renamed",
            startText="2026-12-05 10:00",
            endText="2026-12-05 09:00",
            tag="dev",
            error="End must be after start",
        )
        view = proc.act(
            "vpt",
            wire.action(edit_form, "Submit"),
            name="Client Renamed",
            startText="2026-12-05 09:00",
            endText="2026-12-05 11:30",
            tag="dev",
        )
        assert wire.titles(view) == ["Client Renamed"]

        # 3. Synthetic CSV import (valid + invalid timestamp bounds + oversized checks)
        imp_csv = csv_dir / "projecttimer.runningTimer-9000000000001.csv"
        imp_csv.write_text(
            "id,name,tag,start,end,duration,formatted\n"
            "imp01,Legacy+ Project,ops,1700000000000,1700003600000,3600000,01:00:00\n"
            "imp02,New+ Task,qa,1700010000000,1700011800000,1800000,00:30:00\n"
            "bad_neg,BadNeg,,-100,2000,0,0\n"
            "bad_far,BadFar,,9999999999999999,99999999999999999,0,0\n"
            "bad_rev,BadRev,,5000,4000,0,0\n",
            encoding="utf-8",
        )
        imp_res = proc.open("imp", "import-timers", preferences=prefs)
        assert "Imported 2 timers" in imp_res["message"]
        assert "3 invalid row(s) skipped" in imp_res["message"]

        # Oversized CSV rows rejected cleanly
        too_many_csv = csv_dir / "projecttimer.runningTimer-9000000000002.csv"
        too_many_csv.write_text(
            "id,name,tag,start,end,duration,formatted\n"
            + "".join(f"row{i},N,,1000,2000,1000,00:00:01\n" for i in range(10001)),
            encoding="utf-8",
        )
        proc.open("imp-rows", "import-timers", preferences=prefs, error="maximum of 10000 data rows")
        too_many_csv.unlink()

        # Oversized CSV bytes (> 4 MiB) rejected cleanly
        huge_csv = csv_dir / "projecttimer.runningTimer-9000000000003.csv"
        huge_csv.write_bytes(b"id,name,tag,start,end,duration,formatted\n" + b"a" * (4 * 1024 * 1024 + 10))
        proc.open("imp-bytes", "import-timers", preferences=prefs, error="exceeds maximum size")
        huge_csv.unlink()

        # 4. Summary & custom date range + search filter
        sum_view = proc.open("sum", "summary", preferences=prefs)
        sum_view = proc.act("sum", wire.dropdown(sum_view), value="30days")
        custom_form = proc.act("sum", wire.action(sum_view, "Pick Custom Range", "Custom Date Range..."))
        sum_view = proc.act("sum", wire.action(custom_form, "Apply"), start="2023-11-14", end="2023-11-15")
        assert "Legacy, Project" in wire.titles(sum_view)
        filtered_sum = proc.search("sum", "New, Task")
        assert "New, Task" in wire.titles(filtered_sum) and "Legacy, Project" not in wire.titles(filtered_sum)
        sum_view = proc.search("sum", "")
        proc.act("sum", wire.action(sum_view, "Copy Duration", "Legacy, Project"))
        assert proc.calls[-1] == ("host.clipboard.write", {"text": "01:00:00"})

        # 5. Competing view-project-timers sessions: stale stop cannot stop newer timer
        vpt_a = proc.open("vptA", "view-project-timers", preferences=prefs)
        vpt_a = proc.act("vptA", wire.action(vpt_a, "Start Again", "Client Renamed"))
        vpt_b = proc.open("vptB", "view-project-timers", preferences=prefs)
        # vptA stops Client Renamed and starts New, Task
        vpt_a = proc.act("vptA", wire.action(vpt_a, "Stop Timer", "Client Renamed"))
        vpt_a = proc.act("vptA", wire.action(vpt_a, "Start Again", "New, Task"))
        # Stale vptB tries to stop old Client Renamed -> must fail without stopping New, Task
        proc.act("vptB", wire.action(vpt_b, "Stop Timer", "Client Renamed"), error="no longer running")
        vpt_a = proc.act("vptA", wire.action(vpt_a, "Stop Timer", "New, Task"))

        # Delete synthetic imported timers
        vpt_a = proc.act("vptA", wire.action(vpt_a, "Delete Timer", "Legacy, Project"))
        assert "Legacy, Project" not in wire.titles(vpt_a)

        # Start Deep Work for long-session competing tests
        proc.open("ls_seed", "start-timer", preferences=prefs, arguments={"name": "Deep Work"})

    # 6. Competing long-session actions (long-keep vs stale long-cancel, then long-submit-edit vs stale long-keep/open-edit)
    long_id_1 = backdate_running_timer(data, 7_200_000)
    ls_prefs = dict(prefs, longSessionCheck=True, longSessionThreshold="3600000")
    with wire.Process("time-tracking", data, "", effects=effects) as proc_ls:
        prompt_a = proc_ls.open("lsA", "start-timer", preferences=ls_prefs, arguments={"name": "Winner A"})
        prompt_b = proc_ls.open("lsB", "start-timer", preferences=ls_prefs, arguments={"name": "Stale B"})
        assert "Keep Full Duration" in wire.titles(prompt_a)
        assert "Keep Full Duration" in wire.titles(prompt_b)

        done_a = proc_ls.act("lsA", wire.action(prompt_a, "Keep Time", "Keep Full Duration"))
        assert done_a["mode"] == "no-view" and 'Kept "Deep Work"' in done_a["message"]

        # Stale lsB long-cancel MUST fail and MUST NOT delete Deep Work or stop Winner A
        proc_ls.act("lsB", wire.action(prompt_b, "Cancel Timer", "Cancel Previous Timer"), error="no longer running")

    store_after_keep = json.loads((data / "time-tracking" / "storage.json").read_text(encoding="utf-8"))
    assert long_id_1 in store_after_keep["timers"]
    assert store_after_keep["timers"][long_id_1]["end"] is not None
    winner_a_id = store_after_keep["runningTimer"]
    assert winner_a_id and store_after_keep["timers"][winner_a_id]["name"] == "Winner A"

    # Backdate Winner A and test competing long-submit-edit vs stale long-keep & long-open-edit
    backdate_running_timer(data, 7_200_000)
    with wire.Process("time-tracking", data, "", effects=effects) as proc_ls2:
        prompt_c = proc_ls2.open("lsC", "start-timer", preferences=ls_prefs, arguments={"name": "Winner C"})
        prompt_d = proc_ls2.open("lsD", "start-timer", preferences=ls_prefs, arguments={"name": "Stale D"})
        edit_c = proc_ls2.act("lsC", wire.action(prompt_c, "Update End Time", "Update End Time"))
        end_override = time.strftime("%Y-%m-%d %H:%M", time.localtime(time.time() - 60))
        done_c = proc_ls2.act("lsC", wire.action(edit_c, "Update End Time"), endTimeOverride=end_override)
        assert done_c["mode"] == "no-view" and 'Updated "Winner A" end time. Started Winner C' in done_c["message"]

        proc_ls2.act("lsD", wire.action(prompt_d, "Keep Time", "Keep Full Duration"), error="no longer running")
        proc_ls2.act("lsD", wire.action(prompt_d, "Update End Time", "Update End Time"), error="no longer running")

    # Persistence across restart
    with wire.Process("time-tracking", data, "", effects=effects) as proc_final:
        final_view = proc_final.open("vpt3", "view-project-timers", preferences=prefs)
        titles = wire.titles(final_view)
        assert "Client Renamed" in titles
        assert "Deep Work" in titles
        assert "Winner A" in titles
        assert "Winner C" in titles
        assert "Stale B" not in titles
        assert "Stale D" not in titles
        stop_c = proc_final.open("stopC", "stop-timer", preferences=prefs)
        assert "Stopped Winner C:" in stop_c["message"]

    return (
        "start/stop post-write results, competing view/long-session stale-action rejection, "
        "long-keep/long-submit-edit, day-grouped view, edit validation, delete, CSV export & "
        "bounded synthetic CSV import, summary + search + custom range, restart persistence"
    )


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("bins", type=Path)
    parser.add_argument("--report", type=Path)
    args = parser.parse_args()

    bins = args.bins.resolve(strict=True)
    wire = load_wire(bins)
    verified_pins = verify_pins(bins)

    tmp_kwargs = {"ignore_cleanup_errors": True} if sys.version_info >= (3, 10) else {}
    with TemporaryDirectory(prefix="tray-and-time-jsonl-", **tmp_kwargs) as tmp:
        temp = Path(tmp).resolve()
        results = {
            "pinnedSources": verified_pins,
            "platform": platform.system(),
            "one-thing": check_one_thing(wire, temp),
            "time-tracking": check_time_tracking(wire, temp),
        }
    output = json.dumps(results, indent=2)
    if args.report:
        args.report.write_text(output + "\n", encoding="utf-8")
    print(output)


if __name__ == "__main__":
    main()
