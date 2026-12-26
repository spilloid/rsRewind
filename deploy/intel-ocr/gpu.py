"""Static-shape PP-OCRv4 on an Intel GPU. No automatic CPU fallback."""

import math
from pathlib import Path

import cv2
import numpy as np
import openvino as ov


class Engine:
    DW, DH = 1280, 800
    RW, RH = 320, 48
    BATCH = 4

    def __init__(self, models):
        cv2.setNumThreads(1)
        self.core = ov.Core()
        self.device = self.core.get_property("GPU", "FULL_DEVICE_NAME")
        det = self.core.read_model(Path(models) / "ch_PP-OCRv4_det_infer.onnx")
        rec = self.core.read_model(Path(models) / "ch_PP-OCRv4_rec_infer.onnx")
        charset = rec.get_rt_info()["framework"]["character"].value.split("\n")
        self.alphabet = ["", *charset, " "]
        det.reshape([1, 3, self.DH, self.DW])
        rec.reshape([self.BATCH, 3, self.RH, self.RW])
        self.detect = self.compile(det)
        self.recognize = self.compile(rec)
        if self.recognize.output(0).shape[2] != len(self.alphabet):
            raise RuntimeError("Recognition vocabulary mismatch")

    def compile(self, model):
        net = self.core.compile_model(model, "GPU", {"PERFORMANCE_HINT": "LATENCY"})
        devices = net.get_property("EXECUTION_DEVICES")
        if not devices or not all(d.split(".")[0] == "GPU" for d in devices):
            raise RuntimeError("An OCR stage is not on GPU")
        return net

    def regions(self, frame):
        h, w = frame.shape[:2]
        scale = min(self.DW / w, self.DH / h)
        sw, sh = max(1, round(w * scale)), max(1, round(h * scale))
        resized = cv2.resize(frame, (sw, sh)).astype(np.float32)
        pixels = np.zeros((self.DH, self.DW, 3), np.float32)
        pixels[:sh, :sw] = ((resized / 255.0 - np.array([.485, .456, .406], np.float32))
                            / np.array([.229, .224, .225], np.float32))
        scores = self.detect([pixels.transpose(2, 0, 1)[None]])[0][0, 0, :sh, :sw]
        contours, _ = cv2.findContours((scores > 0.30).astype(np.uint8),
                                       cv2.RETR_EXTERNAL, cv2.CHAIN_APPROX_SIMPLE)
        boxes = []
        for contour in contours:
            x, y, bw, bh = cv2.boundingRect(contour)
            if bw < 3 or bh < 3 or scores[y:y+bh, x:x+bw].max() < 0.65:
                continue
            # Expand shrunken DB regions, keeping each crop in display coordinates.
            pad = 0.68 * bw * bh / (bw + bh)
            left = max(0, math.floor((x - pad) / scale))
            top = max(0, math.floor((y - pad) / scale))
            right = min(w, math.ceil((x + bw + pad) / scale))
            bottom = min(h, math.ceil((y + bh + pad) / scale))
            if left < right and top < bottom:
                boxes.append((left, top, right, bottom))
        return sorted(boxes, key=lambda box: (box[1] // 8, box[0]))[:1024]

    def read(self, frame):
        boxes = self.regions(frame)
        blocks = []
        for start in range(0, len(boxes), self.BATCH):
            group = boxes[start:start+self.BATCH]
            crops = np.zeros((self.BATCH, 3, self.RH, self.RW), np.float32)
            for i, (x, y, right, bottom) in enumerate(group):
                width = min(self.RW, math.ceil(self.RH * (right - x) / (bottom - y)))
                pixels = cv2.resize(frame[y:bottom, x:right], (width, self.RH))
                crops[i, :, :, :width] = pixels.transpose(2, 0, 1).astype(np.float32)/127.5 - 1
            scores = self.recognize([crops])[0]
            for (x, y, right, bottom), probs in zip(group, scores):
                ids = probs.argmax(axis=1)
                keep = (ids != 0) & (ids != np.roll(ids, 1))
                keep[0] = ids[0] != 0
                text = "".join(self.alphabet[j] for j in ids[keep]).strip()
                if not text:
                    continue
                conf = float(probs[keep].max(axis=1).mean())
                if 0.5 <= conf <= 1:
                    blocks.append(dict(text=text, x=x, y=y, width=right-x,
                                       height=bottom-y, confidence=conf))
        return blocks
