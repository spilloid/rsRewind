#!/usr/bin/env python3
"""Exercise both built stdio servers in disposable synthetic libraries on a Linux build worker."""
import base64
from datetime import datetime, timezone
import json
from pathlib import Path
import subprocess
import sys
from tempfile import TemporaryDirectory
from time import perf_counter

ROOT = Path(__file__).resolve().parents[1]
SPEECH = ROOT.parent / "tuldMi"
RECT = {"x": 555, "y": 635, "width": 890, "height": 270}


class Client:
    def __init__(self, command):
        self.process = subprocess.Popen(command, stdin=subprocess.PIPE, stdout=subprocess.PIPE)
        self.metrics = []
        self.send("initialize", {
            "protocolVersion": "2025-11-25", "capabilities": {},
            "clientInfo": {"name": "synthetic-replay", "version": "1"},
        }, 0)
        self.send("notifications/initialized", {}, None)

    def send(self, method, params, request_id):
        request = {"jsonrpc": "2.0", "method": method, "params": params}
        if request_id is not None:
            request["id"] = request_id
        wire = (json.dumps(request, separators=(",", ":")) + "\n").encode()
        start = perf_counter()
        self.process.stdin.write(wire)
        self.process.stdin.flush()
        if request_id is None:
            return None
        response = self.process.stdout.readline(4 * 1024 * 1024)
        elapsed = (perf_counter() - start) * 1000
        reply = json.loads(response)
        assert reply["id"] == request_id and "result" in reply
        if method == "tools/call":
            self.metrics.append([params["name"], len(wire), len(response), round(elapsed, 2)])
        return reply["result"]

    def call(self, name, **args):
        return self.send("tools/call", {"name": name, "arguments": args}, 1 + len(self.metrics))

    def close(self):
        self.process.stdin.close()
        assert self.process.wait(timeout=10) == 0


def image_access(data, enabled):
    # Only ever called on a fresh, generated store inside TemporaryDirectory.
    assert (data / ".synthetic-demo").is_file()
    (data / "config.toml").write_text(
        '[mcp]\nenabled = true\nmax_age_days = 0\nsources = ["this"]\n'
        f'allow_screenshots = {str(enabled).lower()}\n'
    )


def prove(data, out):
    import os
    import signal
    signal.alarm(120)
    subprocess.run([ROOT / "target/debug/examples/synth_history", "--replay", data], check=True)
    image_access(data, True)
    clients = []
    try:
        for remote in ("on", "off"):
            library = data.parent / remote
            subprocess.run([
                "cargo", "test", "--locked", "-p", "tuldmi", "--no-default-features",
                "--test", "mcp_protocol", "make_support_replay_fixture", "--", "--ignored", "--exact",
            ], cwd=SPEECH, env=dict(os.environ, TULDMI_REPLAY_FIXTURE_DIR=str(library),
                                    TULDMI_REPLAY_REMOTE=remote), check=True)
            clients.append(Client([SPEECH / "target/debug/tuldmi", "mcp", "--data-dir", library]))
        clients.append(Client([ROOT / "target/debug/rsrewind", "--data-dir", data, "mcp"]))
        speech, restricted, screens = clients
        instant = "2026-12-01T12:00:10.125Z"
        conversation = speech.call("conversation_at", time=instant)["structuredContent"]["conversation"]
        events = [e["id"] for e in conversation["events"]]
        assert len(events) == 3
        segments = [speech.call("get_event", id=i)["structuredContent"]["event"]["segments"][0]
                    for i in events]
        times = [datetime.fromtimestamp(s["at_ms"] / 1000, timezone.utc).isoformat(timespec="milliseconds")
                 for s in segments]
        rows = screens.call("moments_at_times", times=times, include_excerpt=True)["structuredContent"]["results"]
        assert [r["time_ms"] for r in rows] == [s["at_ms"] for s in segments]
        assert [len(r["displays"]) for r in rows] == [3, 0, 3]
        assert rows[1]["status"] == "no_evidence" and not any(r["truncated"] for r in rows)
        ids = []
        for index, filename in [(0, "error.webp"), (2, "retest.webp")]:
            hit, = [d for d in rows[index]["displays"] if d["monitor"] == "BB-right-full-device-id"]
            assert hit["from_ms"] <= rows[index]["time_ms"] <= hit["until_ms"]
            ids.append(hit["moment"])
            image = screens.call("get_screenshot", moment=hit["moment"], crop=RECT)
            assert not image["isError"] and "(890x270)" in image["content"][1]["text"]
            assert image["content"][0]["mimeType"] == "image/webp"
            (out / filename).write_bytes(base64.b64decode(image["content"][0]["data"], validate=True))
        assert ids == ["this:3", "this:13"], ids  # visual states, excluding pause/resume markers
        metrics = speech.metrics + screens.metrics
        assert len(metrics) == 7
        image_access(data, False)
        denial = screens.call("get_screenshot", moment=ids[0], crop=RECT)
        assert denial["isError"] and not any(block["type"] == "image" for block in denial["content"])
        assert screens.call("moments_at_times", times=times)["structuredContent"]["results"][1]["status"] == "no_evidence"
        assert restricted.call("conversation_at", time=instant)["structuredContent"]["conversation"] is None
        report = {"events": events, "times": times, "moments": ids,
                  "coverage": [len(r["displays"]) for r in rows], "crop": RECT,
                  "metrics": metrics, "fields": ["tool", "request_bytes", "response_bytes", "milliseconds"],
                  "denied_image": True, "remote_disabled_no_conversation": True}
        (out / "protocol.json").write_text(json.dumps(report, indent=2) + "\n")
    finally:
        for client in clients:
            client.close()


if __name__ == "__main__":
    if sys.platform != "linux" or len(sys.argv) != 2:
        sys.exit("Run on a disposable Linux worker with the new evidence directory as the only argument.")
    output = Path(sys.argv[1]).resolve()
    output.mkdir(mode=0o700)
    with TemporaryDirectory() as scratch:
        prove(Path(scratch) / "screens", output)
