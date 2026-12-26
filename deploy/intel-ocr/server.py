"""Run the shared private TLS transport with GPU-only recognition."""

import io
from pathlib import Path
import ssl
import sys

# Explicit read-only mounts, even under python -I. Never import from the temp directory.
sys.path[:0] = ["/gpu", "/worker", "/work/py"]

from PIL import Image
import worker

ENGINE = "homelab-ppocrv4-intel-gpu-v1"
RUNTIME = Path("/work")


def start():
    if sys.argv[1:] == ["--check"]:
        return worker.main()
    if not (RUNTIME / "READY").is_file():
        raise RuntimeError("Unverified OCR runtime")
    from gpu import Engine
    import numpy as np

    engine = Engine(RUNTIME / "py/rapidocr_onnxruntime/models")

    def recognize(body):
        try:
            with Image.open(io.BytesIO(body), formats=["WEBP"]) as image:
                width, height = image.size
                if width * height > worker.MAX_PIXELS:
                    return 413, {}
                if image.n_frames != 1:
                    return 422, {}
                frame = np.asarray(image.convert("RGB"))[:, :, ::-1]
        except Image.DecompressionBombError:
            return 413, {}
        except (OSError, SyntaxError, ValueError):
            return 422, {}
        try:
            blocks = engine.read(frame)
        except Exception:
            # Let the bridge retry. No native diagnostics, pixels or text in the log.
            return 503, {}
        return 200, {"width": width, "height": height, "blocks": blocks, "engine": ENGINE}

    # The base HTTP handler retains its input bounds, one-job semaphore and privacy rules.
    worker.recognize = recognize
    tls = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    tls.minimum_version = ssl.TLSVersion.TLSv1_2
    tls.load_cert_chain(worker.CERT, "/tls/tls.key")
    with worker.Server((worker.HOST, worker.PORT), worker.Handler) as server:
        server.tls = tls
        print(ENGINE, engine.device,
              "detection", engine.detect.get_property("EXECUTION_DEVICES"),
              "recognition", engine.recognize.get_property("EXECUTION_DEVICES"), flush=True)
        server.serve_forever()


if __name__ == "__main__":
    sys.exit(start())
