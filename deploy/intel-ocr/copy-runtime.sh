#!/bin/bash
# Runs entirely in the disposable runtime-transfer pod. No media or TLS keys mounted.
set -euo pipefail
test "${HOSTNAME}" = runtime-transfer
python - <<'PY'
import hashlib
import os
import shutil
import urllib.request
base = "https://dl.k8s.io/release/v1.36.5/bin/linux/amd64/kubectl"
with urllib.request.urlopen(base + ".sha256", timeout=20) as src:
    checksum = src.read().decode().strip()
with urllib.request.urlopen(base, timeout=90) as src, open("kubectl", "wb") as dest:
    shutil.copyfileobj(src, dest)
with open("kubectl", "rb") as binary:
    if hashlib.file_digest(binary, "sha256").hexdigest() != checksum:
        raise RuntimeError("kubectl checksum mismatch")
os.chmod("kubectl", 0o700)
PY
from=(./kubectl -n rsrewind-intel-test exec trial --)
to=(./kubectl -n rsrewind-ocr exec -i rsrewind-intel-load --)
"${to[@]}" sh -ec 'test ! -e py && test ! -e rootfs && test ! -e READY' < /dev/null
"${from[@]}" sh -ec '
    find rootfs py -type f ! -path "*/__pycache__/*" -print0 | sort -z | xargs -0 sha256sum > files.sha256
    tar --exclude=__pycache__ -czf - rootfs py files.sha256
' | "${to[@]}" sh -ec '
    tar --no-same-owner -xzf -
    sha256sum -c --quiet files.sha256
    sha256sum py/rapidocr_onnxruntime/models/ch_PP-OCRv4_*_infer.onnx
    touch READY
'
