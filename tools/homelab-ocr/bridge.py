"""Optional Mac companion for the rsRewind schema 2 recorder. Install with Python 3.11+."""
import contextlib
import datetime
import fcntl
import http.client
import json
import errno
import tempfile
import os
from pathlib import Path
from functools import lru_cache
import re
import selectors
import signal
import socket
import socketserver
import threading
from urllib.parse import urlsplit
import sqlite3
import ssl
import stat
import subprocess
import time
try:
    import tomllib
except ImportError:  # Apple's signed command-line tools host uses Python 3.9.
    tomllib = None

SUPPORT = Path.home() / "Library/Application Support"
DATA = SUPPORT / "rsRewind"
APP = SUPPORT / "rsRewind-Offload"
MAX_IMAGE = 8 * 1024 * 1024
MAX_RESPONSE = 2 * 1024 * 1024
ENGINE = "homelab-tesseract-eng-v1"
GPU_ENGINE = "homelab-ppocrv4-intel-gpu-v1"


class InvalidImage(Exception):
    """A permanent input error. Transient errors must leave the row pending."""


def read_image(root, row):
    stamp = datetime.datetime.fromtimestamp(row["captured_at"] // 1000, datetime.timezone.utc)
    expected = (stamp.strftime("media/%Y/%m/%d/%Y%m%dT%H%M%S")
                + f'{row["captured_at"] % 1000:03}Z_m{row["monitor_id"]}.webp')
    if row["media_path"] != expected or not 0 < row["byte_size"] <= MAX_IMAGE:
        raise InvalidImage
    # Walk anchored directory descriptors. Never follow a link, including at a parent.
    with contextlib.ExitStack() as stack:
        fd = os.open(root, os.O_DIRECTORY | os.O_NOFOLLOW)
        stack.callback(os.close, fd)
        parts = expected.split("/")
        for part in parts[:-1]:
            fd = os.open(part, os.O_DIRECTORY | os.O_NOFOLLOW, dir_fd=fd)
            stack.callback(os.close, fd)
        file = os.open(parts[-1], os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK, dir_fd=fd)
        with os.fdopen(file, "rb") as src:
            info = os.fstat(file)
            if not stat.S_ISREG(info.st_mode) or info.st_nlink != 1:
                raise InvalidImage
            body = src.read(MAX_IMAGE + 1)
    if len(body) != row["byte_size"] or body[:4] != b"RIFF" or body[8:12] != b"WEBP":
        raise InvalidImage
    return body


def blocks_for(doc, row):
    if not isinstance(doc, dict) or (doc.get("width"), doc.get("height")) != (row["width"], row["height"]):
        raise ValueError
    blocks = doc.get("blocks")
    if not isinstance(blocks, list) or len(blocks) > 8192:
        raise ValueError
    lines = []
    for i, block in enumerate(blocks):
        x, y, w, h = (block[k] for k in ("x", "y", "width", "height"))
        text, confidence = block["text"], block["confidence"]
        if (not all(type(n) is int for n in (x, y, w, h))
                or min(x, y) < 0 or min(w, h) < 1
                or x + w > row["width"] or y + h > row["height"]
                or type(confidence) not in (float, int) or not 0 <= confidence <= 1
                or not isinstance(text, str) or not text.strip() or "\0" in text or len(text) > 16384):
            raise ValueError
        lines.append((row["id"], i, text, x, y, w, h, confidence))
    return lines


def current(db, row):
    return db.execute(
        """SELECT 1 FROM visual_states WHERE id=? AND media_path=? AND captured_at=?
           AND byte_size=? AND ocr_status='pending'""",
        tuple(row[k] for k in ("id", "media_path", "captured_at", "byte_size"))
    ).fetchone() is not None


def save(db, row, lines, elapsed, engine=ENGINE):
    # Keep the same row identity, pixel boxes, FTS rowid and newline order as Store::save_ocr.
    with db:
        db.execute("BEGIN IMMEDIATE")
        if not current(db, row):
            return False
        key = (row["id"],)
        db.execute("DELETE FROM ocr_blocks WHERE visual_state_id=?", key)
        db.execute("DELETE FROM ocr_fts WHERE rowid=?", key)
        db.executemany("""INSERT INTO ocr_blocks
            (visual_state_id,line_index,text,x,y,width,height,confidence)
            VALUES (?,?,?,?,?,?,?,?)""", lines)
        db.execute("INSERT INTO ocr_fts(rowid,text) VALUES (?,?)",
                   (row["id"], "\n".join(line[2] for line in lines)))
        db.execute("""UPDATE visual_states SET ocr_status='done',ocr_error=NULL,
                      ocr_engine=?,ocr_ms=? WHERE id=?""", (engine, elapsed, row["id"]))
    return True


def next_job(db, start_id):
    # Stock recorder writes 'skipped' while native OCR is off. Adopt only new frames
    # after explicit enrollment. Old skipped, failed and completed rows stay untouched.
    if db.execute("SELECT 1 FROM visual_states WHERE id>? AND ocr_status='skipped' LIMIT 1",
                  (start_id,)).fetchone():
        with db:
            db.execute("""UPDATE visual_states SET ocr_status='pending'
                          WHERE id>? AND ocr_status='skipped'""", (start_id,))
    return db.execute("""SELECT id,monitor_id,captured_at,media_path,byte_size,width,height
                         FROM visual_states WHERE ocr_status='pending'
                         ORDER BY captured_at,id LIMIT 1""").fetchone()


class ClusterLink(socketserver.BaseRequestHandler):
    """The signed app owns LAN access. Relay only the dedicated cluster's TLS stream.

    kubectl verifies the original API address and CA, retains the scoped client
    token and runs the standard port-forward protocol. No TLS termination here.
    """
    def handle(self):
        try:
            with socket.create_connection(self.server.destination, timeout=8) as api:
                self.request.settimeout(20)
                api.settimeout(20)
                with selectors.DefaultSelector() as ready:
                    ready.register(self.request, selectors.EVENT_READ, api)
                    ready.register(api, selectors.EVENT_READ, self.request)
                    while True:
                        events = ready.select(240)
                        if not events:
                            return
                        for key, _ in events:
                            data = key.fileobj.recv(65536)
                            if not data:
                                return
                            key.data.sendall(data)
        except OSError:
            return


class LocalAPI(socketserver.ThreadingTCPServer):
    daemon_threads = True

    def __init__(self, config):
        server = urlsplit(json.loads(config.read_text())["clusters"][0]["cluster"]["server"])
        if server.scheme != "https" or not server.hostname or not server.port:
            raise ValueError("Missing cluster address")
        self.destination = (server.hostname, server.port)
        super().__init__(("127.0.0.1", 0), ClusterLink)
        threading.Thread(target=self.serve_forever, daemon=True).start()

    def close(self):
        self.shutdown()
        self.server_close()


class PortForwardError(ConnectionError):
    pass


class Tunnel:
    def __init__(self, kubectl, directory):
        self.directory = directory
        self.kubectl = kubectl
        self.proc = None
        self.diagnostic = None
        self.api = None
        self.tls = ssl.SSLContext(ssl.PROTOCOL_TLS_CLIENT)
        self.tls.load_verify_locations(cafile=str(directory / "worker.pem"))
        self.tls.minimum_version = ssl.TLSVersion.TLSv1_2

    def close(self):
        if self.proc:
            if self.proc.poll() is None:
                self.proc.terminate()
                try:
                    self.proc.wait(3)
                except subprocess.TimeoutExpired:
                    self.proc.kill()
                    self.proc.wait()
            self.proc.stdout.close()
            self.proc = None

        if self.api:
            self.api.close()
            self.api = None
        if self.diagnostic:
            self.diagnostic.close()
            self.diagnostic = None

    def reason(self):
        if self.diagnostic:
            output = os.pread(self.diagnostic.fileno(), 8192, 0).lower()
            for hint in ("no route to host", "permission denied", "forbidden", "unauthorized",
                         "operation not permitted", "connection refused", "i/o timeout",
                         "no such host", "certificate", "error upgrading connection"):
                if hint.encode() in output:
                    return " " + hint
        return ""

    def connect(self):
        if self.proc and self.proc.poll() is None:
            return
        self.close()
        self.api = LocalAPI(self.directory / "bridge.kubeconfig")
        self.diagnostic = tempfile.TemporaryFile()
        self.proc = subprocess.Popen(
            [self.kubectl, "--kubeconfig", str(self.directory / "bridge.kubeconfig"),
             "--server", f"https://127.0.0.1:{self.api.server_address[1]}",
             "--tls-server-name", self.api.destination[0],
             "-n", "rsrewind-ocr", "port-forward", "deployment/rsrewind-ocr",
             "--address=127.0.0.1", ":8765", "--pod-running-timeout=15s"],
            stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=self.diagnostic,
            bufsize=0)
        with selectors.DefaultSelector() as ready:
            ready.register(self.proc.stdout, selectors.EVENT_READ)
            if not ready.select(25):
                raise TimeoutError
        match = re.fullmatch(rb"Forwarding from 127.0.0.1:(\d+) -> 8765", self.proc.stdout.readline().strip())
        if not match:
            raise PortForwardError
        self.port = int(match[1])
        # kubectl prints a line for each new connection. Drain without a growing log.
        os.set_blocking(self.proc.stdout.fileno(), False)

    def health(self):
        # A busy worker rejects concurrent recognition with 503 but can still
        # answer readiness checks. Never compete with live frames on upgrades.
        self._request("GET", "/healthz", None)

    def recognize(self, body):
        return self._request("POST", "/v1/ocr", body)

    def _request(self, method, path, body):
        self.connect()
        self.proc.stdout.read(4096)
        client = http.client.HTTPSConnection("127.0.0.1", self.port, timeout=120, context=self.tls)
        try:
            client.request(method, path, body, {"Content-Type": "image/webp"} if body else {})
            response = client.getresponse()
            if response.status in (413, 422):
                raise InvalidImage
            if response.status != 200:
                raise ConnectionError
            data = response.read(MAX_RESPONSE + 1)
            if len(data) > MAX_RESPONSE:
                raise ValueError
            return json.loads(data)
        finally:
            client.close()


@lru_cache(maxsize=1)
def disabled(raw, app):
    if tomllib is not None:
        return tomllib.loads(raw).get("ocr", {}).get("enabled") is False
    # The signed 3.9 host has no TOML parser. Use the installer's interpreter only
    # when config bytes change. Pass config via stdin, never via process arguments.
    parser = json.loads((app / "bridge.json").read_text())["toml_python"]
    code = ("import sys,tomllib; cfg=tomllib.load(sys.stdin.buffer); "
            "sys.exit(0 if cfg.get('ocr',{}).get('enabled') is False else 1)")
    return subprocess.run([parser, "-I", "-B", "-c", code], input=raw.encode(),
                          stderr=subprocess.DEVNULL, timeout=15).returncode == 0


def allowed(root, app):
    # A missing consent file, bad config, or a switch back to native OCR halts offload.
    return ((app / "enabled").read_text().strip() == "pending-and-future"
            and disabled((root / "config.toml").read_text(), app))


def process(db, root, app, job, remote):
    try:
        try:
            body = read_image(root, job)
        except OSError as error:
            if error.errno not in (errno.ENOENT, errno.ELOOP, errno.ENOTDIR):
                raise
            raise InvalidImage from error
        if not current(db, job) or not allowed(root, app):
            return
        start = time.monotonic()
        result = remote.recognize(body)
        lines = blocks_for(result, job)
        engine = result.get("engine", ENGINE)
        if engine not in (ENGINE, GPU_ENGINE):
            raise ValueError
        if allowed(root, app):
            save(db, job, lines, round((time.monotonic() - start) * 1000), engine)
    except InvalidImage:
        with db:
            db.execute("""UPDATE visual_states SET ocr_status='failed',ocr_error='invalid OCR input'
                          WHERE id=? AND media_path=? AND ocr_status='pending'""",
                       (job["id"], job["media_path"]))


def report(state):
    temp = APP / "state.tmp"
    temp.write_text(json.dumps({"state": state, "time": int(time.time())}) + "\n")
    temp.replace(APP / "state.json")


def run():
    os.umask(0o077)
    lock = (APP / "bridge.lock").open("a")
    fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
    cfg = json.loads((APP / "bridge.json").read_text())
    db = sqlite3.connect((DATA / "recall.db").as_uri() + "?mode=rw", uri=True, timeout=5)
    db.row_factory = sqlite3.Row
    db.execute("PRAGMA foreign_keys=ON")
    db.execute("PRAGMA secure_delete=ON")
    if sqlite3.sqlite_version_info < (3, 42, 0):
        report("unsupported SQLite")
        return
    if db.execute("SELECT max(version) FROM schema_migrations").fetchone()[0] != 2:
        report("unsupported schema")
        return
    tunnel = Tunnel(cfg["kubectl"], APP)
    def shutdown(*_):
        raise SystemExit
    signal.signal(signal.SIGTERM, shutdown)
    delay = 2
    last = None
    try:
        while True:
            try:
                if not allowed(DATA, APP):
                    report("disabled")
                    break
                job = next_job(db, cfg["after_id"])
                state = "processing" if job else "idle"
                if last != state:
                    report(state)
                    last = state
                if job:
                    process(db, DATA, APP, job, tunnel)
                else:
                    time.sleep(3)
                delay = 2
            except Exception as error:
                # Never log paths, network responses, text, bytes or credentials.
                report("retry " + type(error).__name__ + tunnel.reason() +
                       (" " + errno.errorcode.get(error.errno, "") if type(error) is OSError else ""))
                tunnel.close()
                last = None
                time.sleep(delay)
                delay = min(60, delay * 2)
    finally:
        tunnel.close()
        db.close()
        lock.close()


if __name__ == "__main__":
    run()
