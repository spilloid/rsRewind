#!/bin/sh
set -eu
cd /work
test -f py/rapidocr_onnxruntime/models/ch_PP-OCRv4_rec_infer.onnx
mkdir -p tls
openssl req -x509 -newkey rsa:2048 -keyout tls/tls.key -out tls/tls.crt -days 1 \
    -nodes -subj /CN=trial -addext subjectAltName=IP:127.0.0.1 2>/dev/null
sed -i 's|/tls/|/work/tls/|g;s|"/gpu", "/worker"|"/work"|' server.py worker.py smoke.py
sed -i '/^assert (result\[/i assert result["engine"] == "homelab-ppocrv4-intel-gpu-v1"' smoke.py
touch READY
python -I -B server.py &
pid=$!
trap 'kill "$pid" 2>/dev/null || true' EXIT
for i in $(seq 1 100); do
  kill -0 "$pid"
  if python -I -B server.py --check 2>/dev/null; then
    PYTHONPATH=/work/py python -B smoke.py
    exit 0
  fi
  sleep 2
done
exit 1
