"""Only generated text. Run inside the test pod, never on a capture client."""
import io
import statistics
import time
from pathlib import Path
import numpy as np
from PIL import Image, ImageDraw, ImageFont
from gpu import Engine

start = time.monotonic()
engine = Engine(Path("/work/py/rapidocr_onnxruntime/models"))
print("GPU", engine.device, "init_s", round(time.monotonic() - start, 3), flush=True)
for stage in (engine.detect, engine.recognize):
    print(stage.input(0).shape, stage.get_property("EXECUTION_DEVICES"), flush=True)
for n in [1, 12, 45]:
    im = Image.new("RGB", (1440, 900), "white")
    draw = ImageDraw.Draw(im)
    font = ImageFont.load_default(size=42 if n == 1 else 22)
    for i in range(n):
        draw.text((40 + (i // 15) * 450, 80 + (i % 15) * 51),
                  "Home Lab 12345" if i == 0 else f"Signal report {i:03d}", font=font, fill="black")
    mem = io.BytesIO()
    im.save(mem, format="WEBP", quality=75)
    times = []
    for _ in range(5):
        t = time.monotonic()
        frame = np.asarray(Image.open(io.BytesIO(mem.getvalue())).convert("RGB"))[:,:,::-1]
        blocks = engine.read(frame)
        times.append(round((time.monotonic() - t) * 1000))
    print("lines", n, "read", len(blocks), "times_ms", times, "warm_median_ms",
          statistics.median(times[1:]), "example", [b["text"] for b in blocks[:3]], flush=True)
    assert any("12345" in b["text"] for b in blocks)
print("PASS", flush=True)
