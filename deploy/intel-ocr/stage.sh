#!/bin/sh
set -eu
cd /work
sh packages.sh > /work/apt.log 2>&1 & driver=$!
python -m pip install --no-cache-dir --disable-pip-version-check -q --target=/work/py -r requirements.txt
python -m pip install --disable-pip-version-check -q --no-cache-dir --target=/work/py --no-deps rapidocr-onnxruntime==1.4.4
wait $driver
tail -5 apt.log
PYTHONPATH=/work/py python -c 'import openvino as ov; c=ov.Core(); print(c.available_devices); print(c.get_property("GPU","FULL_DEVICE_NAME"))'
