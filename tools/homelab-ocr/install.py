"""Enroll the current Mac and restart only its recorder. Requires an explicit opt-in."""
import argparse
import json
import os
from pathlib import Path
import plistlib
import re
import shutil
import sqlite3
import subprocess
import sys
import time
import tomllib

from bridge import APP, DATA, Tunnel, InvalidImage

HOST = Path("/Library/Developer/CommandLineTools/Library/Frameworks/Python3.framework/"
            "Versions/Current/Resources/Python.app/Contents/MacOS/Python")
LABEL = "us.spillerstech.rsrewind-ocr"
DOMAIN = f"gui/{os.getuid()}"
PLIST = Path.home() / "Library/LaunchAgents" / (LABEL + ".plist")
BINARY = Path.home() / "Applications/rsRewind.app/Contents/MacOS/rsrewind"
CONFIG = DATA / "config.toml"


def local_ocr(enabled):
    text = CONFIG.read_text()
    if tomllib.loads(text)["ocr"]["enabled"] is enabled:
        return
    edited = re.sub(r"(?ms)(^\[ocr\][^\n]*\n(?:[^\[\n]*\n)*?enabled\s*=\s*)(true|false)\b",
                    lambda m: m[1] + str(enabled).lower(), text, count=1)
    expected = tomllib.loads(text)
    expected["ocr"]["enabled"] = enabled
    if tomllib.loads(edited) != expected:
        raise RuntimeError("Cannot safely update [ocr].enabled")
    tmp = APP / "new-config.toml"
    tmp.write_text(edited)
    if CONFIG.read_text() != text:
        raise RuntimeError("Config changed during installation")
    tmp.replace(CONFIG)


def restart():
    subprocess.run([str(BINARY), "stop"], check=True)
    with sqlite3.connect((DATA / "recall.db").as_uri() + "?mode=ro", uri=True) as db:
        for _ in range(60):
            if not db.execute("SELECT 1 FROM recorder_status WHERE state IN ('recording','paused')").fetchone():
                break
            time.sleep(1)
        else:
            raise RuntimeError("Waiting for existing recorder to finish")
    subprocess.run([str(BINARY), "start"], check=True)


def unload():
    if subprocess.run(["launchctl", "print", DOMAIN + "/" + LABEL],
                      stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL).returncode == 0:
        subprocess.run(["launchctl", "bootout", DOMAIN + "/" + LABEL], check=True)
        for _ in range(40):
            if subprocess.run(["launchctl", "print", DOMAIN + "/" + LABEL],
                              stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL).returncode:
                break
            time.sleep(0.25)
        time.sleep(1)


def main():
    parser = argparse.ArgumentParser()
    command = parser.add_mutually_exclusive_group(required=True)
    command.add_argument("--offload-pending-and-future", action="store_true")
    command.add_argument("--restore-local", action="store_true")
    args = parser.parse_args()
    os.umask(0o077)
    if args.restore_local:
        (APP / "enabled").unlink(missing_ok=True)
        unload()
        PLIST.unlink(missing_ok=True)
        local_ocr(True)
        restart()
        return
    kubectl = shutil.which("kubectl")
    if not kubectl or not BINARY.is_file() or not HOST.is_file():
        raise SystemExit("Missing Apple's command-line Python, kubectl or rsRewind")
    subprocess.run([str(HOST), "-I", "-B", "-c",
                    "import sqlite3,sys; sys.exit(0 if sqlite3.sqlite_version_info >= (3,42) else 1)"],
                   check=True)
    tunnel = Tunnel(kubectl, APP)
    try:
        tunnel.recognize(b"check")
        raise RuntimeError("Unexpected OCR server response")
    except InvalidImage:
        pass
    finally:
        tunnel.close()
    with sqlite3.connect((DATA / "recall.db").as_uri() + "?mode=ro", uri=True) as db:
        if db.execute("SELECT max(version) FROM schema_migrations").fetchone()[0] != 2:
            raise SystemExit("Unexpected database schema")
        after = db.execute("SELECT coalesce(max(id),0) FROM visual_states").fetchone()[0]
    unload()
    if not (APP / "config-before-offload.toml").exists():
        shutil.copyfile(CONFIG, APP / "config-before-offload.toml")
    if (APP / "enabled").exists():
        after = json.loads((APP / "bridge.json").read_text())["after_id"]
    (APP / "bridge.json").write_text(json.dumps({"kubectl": kubectl, "after_id": after, "toml_python": sys.executable}))
    shutil.copyfile(Path(__file__).with_name("bridge.py"), APP / "bridge.py")
    PLIST.write_bytes(plistlib.dumps({
        "Label": LABEL, "ProgramArguments": [str(HOST), "-I", "-B", str(APP / "bridge.py")],
        "RunAtLoad": True, "KeepAlive": {"SuccessfulExit": False},
        "ThrottleInterval": 30, "ProcessType": "Standard", "Nice": 10,
        "LimitLoadToSessionType": "Aqua",
        # Attribute the local network prompt to the Python bundle hosting the helper.
        "AssociatedBundleIdentifiers": ["com.apple.python3"],
    }))
    if tomllib.loads(CONFIG.read_text())["ocr"]["enabled"]:
        local_ocr(False)
        restart()
    (APP / "enabled").write_text("pending-and-future\n")
    subprocess.run(["launchctl", "bootstrap", DOMAIN, str(PLIST)], check=True)


if __name__ == "__main__":
    main()
