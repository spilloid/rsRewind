"""One-shot, in-memory OCR of rsRewind WebP frames over a private TLS tunnel."""

import http.client
import io
import json
import math
import ssl
import subprocess
import sys
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

from PIL import Image

HOST, PORT = "127.0.0.1", 8765
CERT = "/tls/tls.crt"
MAX_BYTES = 8 * 1024 * 1024
MAX_PIXELS = 16_000_000
WORKER = threading.BoundedSemaphore(1)


def lines(tsv, width, height):
    """Group word boxes into lines using the same confidence floor as the Linux client."""
    groups = {}
    for row in tsv.splitlines()[1:]:
        fields = row.split("\t", 11)
        if len(fields) != 12 or fields[0] != "5":
            continue
        text = fields[11].strip()
        confidence = float(fields[10])
        if not text or not math.isfinite(confidence) or not 30 <= confidence <= 100:
            continue
        x, y, w, h = map(int, fields[6:10])
        if not (0 <= x < x + w <= width and 0 <= y < y + h <= height):
            continue
        groups.setdefault(tuple(fields[1:5]), []).append((x, y, x+w, y+h, text, confidence))
    blocks = []
    for words in groups.values():
        x = min(word[0] for word in words)
        y = min(word[1] for word in words)
        blocks.append({
            "text": " ".join(word[4] for word in words),
            "x": x, "y": y,
            "width": max(word[2] for word in words) - x,
            "height": max(word[3] for word in words) - y,
            "confidence": sum(word[5] for word in words) / (100 * len(words)),
        })
    return blocks


def recognize(body):
    try:
        with Image.open(io.BytesIO(body), formats=["WEBP"]) as frame:
            w, h = frame.size
            if w * h > MAX_PIXELS:
                return 413, {}
            if frame.n_frames != 1:
                return 422, {}
            # Feed only decoded pixels. Tesseract never sees file metadata or a path.
            image = io.BytesIO()
            frame.convert("RGB").save(image, format="PPM")
    except Image.DecompressionBombError:
        return 413, {}
    except (OSError, ValueError, SyntaxError):
        return 422, {}
    result = subprocess.run(
        ["tesseract", "stdin", "stdout", "-l", "eng", "--psm", "11", "tsv"],
        input=image.getvalue(), stdout=subprocess.PIPE, stderr=subprocess.DEVNULL,
        timeout=35, check=True,
    )
    blocks = lines(result.stdout.decode("utf-8"), w, h)
    return 200, {"width": w, "height": h, "blocks": blocks}


class Handler(BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass  # No access or error logs containing request data.

    def reply(self, status, payload):
        data = json.dumps(payload, ensure_ascii=False, allow_nan=False).encode()
        self.send_response(status)
        self.send_header("Content-Type", "application/json")
        self.send_header("Cache-Control", "no-store")
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    def do_GET(self):
        self.reply(200 if self.path == "/healthz" else 404, {})

    def do_POST(self):
        if self.path != "/v1/ocr":
            return self.reply(404, {})
        if self.headers.get_content_type() != "image/webp":
            return self.reply(415, {})
        lengths = self.headers.get_all("Content-Length", [])
        if self.headers.get("Transfer-Encoding") or len(lengths) != 1 or not lengths[0].isdigit():
            return self.reply(400, {})
        if len(lengths[0]) > 8 or int(lengths[0]) > MAX_BYTES:
            return self.reply(413, {})
        if not WORKER.acquire(blocking=False):
            return self.reply(503, {})
        try:
            body = self.rfile.read(int(lengths[0]))
            if len(body) != int(lengths[0]):
                return self.reply(400, {})
            self.reply(*recognize(body))
        except (subprocess.SubprocessError, ValueError, OSError):
            self.reply(503, {})
        finally:
            WORKER.release()


class Server(ThreadingHTTPServer):
    def get_request(self):
        # Bound the handshake. The worker accepts connections only inside the pod.
        stream, addr = super().get_request()
        stream.settimeout(10)
        return self.tls.wrap_socket(stream, server_side=True), addr

    def handle_error(self, request, client_address):
        # Do not include tracebacks, image bytes, paths, or OCR text.
        print("OCR request failed", file=sys.stderr)


def main():
    if sys.argv[1:] == ["--check"]:
        ctx = ssl.create_default_context(cafile=CERT)
        conn = http.client.HTTPSConnection(HOST, PORT, timeout=5, context=ctx)
        conn.request("GET", "/healthz")
        return 0 if conn.getresponse().status == 200 else 1
    langs = subprocess.check_output(["tesseract", "--list-langs"], timeout=10)
    if b"eng" not in langs.splitlines():
        raise RuntimeError("Tesseract English data unavailable")
    tls = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    tls.minimum_version = ssl.TLSVersion.TLSv1_2
    tls.load_cert_chain(CERT, "/tls/tls.key")
    with Server((HOST, PORT), Handler) as server:
        server.tls = tls
        server.serve_forever()


if __name__ == "__main__":
    sys.exit(main())
