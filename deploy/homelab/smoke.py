"""Run in the worker pod via kubectl exec -i. Only synthetic pixels enter the test."""
import http.client
import io
import ssl
from PIL import Image, ImageDraw, ImageFont

ctx = ssl.create_default_context(cafile="/tls/tls.crt")


def request(body, expected, kind="image/webp"):
    conn = http.client.HTTPSConnection("127.0.0.1", 8765, timeout=45, context=ctx)
    conn.request("POST", "/v1/ocr", body=body, headers={"Content-Type": kind})
    response = conn.getresponse()
    assert response.status == expected, (response.status, expected)
    assert response.getheader("Cache-Control") == "no-store"
    import json
    return json.loads(response.read())


def encoded(frame):
    data = io.BytesIO()
    frame.save(data, "WEBP", quality=75)
    return data.getvalue()


frame = Image.new("RGB", (1440, 900), "white")
font = ImageFont.load_default(size=52)
ImageDraw.Draw(frame).text((120, 320), "Home Lab 12345", fill="black", font=font)
result = request(encoded(frame), 200)
assert (result["width"], result["height"]) == frame.size
assert any("12345" in b["text"] for b in result["blocks"])
for block in result["blocks"]:
    assert 0 <= block["x"] < block["x"] + block["width"] <= frame.width
    assert 0 <= block["y"] < block["y"] + block["height"] <= frame.height
    assert 0 <= block["confidence"] <= 1
assert request(encoded(Image.new("RGB", (160, 100), "white")), 200)["blocks"] == []
assert request(b"invalid", 422) == {}
assert request(b"invalid", 415, "image/png") == {}
assert request(encoded(Image.new("RGB", (4001, 4000), "white")), 413) == {}
print("TLS, synthetic OCR, bounds, blank, invalid, wrong type and oversize checks passed")
