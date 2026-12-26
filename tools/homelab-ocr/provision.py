"""Install a revocable, namespace-scoped tunnel identity for this Mac. No admin credentials copied."""
import argparse
import base64
import re
from urllib.parse import urlsplit
import json
import os
from pathlib import Path
import subprocess
import time

ROOT = Path.home() / "Library/Application Support/rsRewind-Offload"
K = ["kubectl"]
NS = "rsrewind-ocr"



def get(*args):
    return subprocess.check_output([*K, *args], text=True).strip()


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--context", required=True)
    parser.add_argument("--api-server", required=True)
    parser.add_argument("--client", required=True, help="A distinct lowercase label for this machine")
    args = parser.parse_args()
    if not re.fullmatch("[a-z0-9][a-z0-9-]{0,38}[a-z0-9]", args.client):
        parser.error("Use 2 to 40 lowercase letters, digits or interior hyphens for the client")
    secret = "rsrewind-bridge-" + args.client
    K.extend(["--context", args.context])
    os.umask(0o077)
    ROOT.mkdir(mode=0o700, exist_ok=True)
    server = get("config", "view", "--minify", "-o", "jsonpath={.clusters[0].cluster.server}")
    url = urlsplit(server)
    if (server != args.api_server or url.scheme != "https" or not url.hostname or not url.port
            or url.username or url.password or url.query or url.fragment or url.path not in ("", "/")):
        raise SystemExit("Unexpected Kubernetes destination")
    ca = get("config", "view", "--minify", "--raw", "--flatten", "-o",
             "jsonpath={.clusters[0].cluster.certificate-authority-data}")
    if not ca:
        raise SystemExit("Missing cluster CA")
    crt = get("-n", NS, "get", "secret", "rsrewind-ocr-tls", "-o", r"jsonpath={.data.tls\.crt}")
    pem = base64.b64decode(crt, validate=True)
    pin = ROOT / "worker.pem"
    if pin.exists() and pin.read_bytes() != pem:
        raise SystemExit("Worker certificate changed. Verify before rotating the pin.")
    pin.write_bytes(pem)
    if not get("-n", NS, "get", "secret", secret, "--ignore-not-found", "-o", "name"):
        manifest = {
            "apiVersion": "v1", "kind": "Secret", "type": "kubernetes.io/service-account-token",
            "metadata": {"name": secret, "namespace": NS,
                         "annotations": {"kubernetes.io/service-account.name": "rsrewind-bridge"}}}
        subprocess.run([*K, "create", "-f", "-"], input=json.dumps(manifest), text=True, check=True)
    for _ in range(10):
        data = json.loads(get("-n", NS, "get", "secret", secret, "-o", "json"))
        if data["metadata"]["annotations"].get("kubernetes.io/service-account.name") != "rsrewind-bridge":
            raise SystemExit("Unexpected identity")
        if data.get("data", {}).get("token"):
            break
        time.sleep(1)
    token = base64.b64decode(data["data"]["token"], validate=True).decode()
    config = {
        "apiVersion": "v1", "kind": "Config",
        "clusters": [{"name": "lab", "cluster": {"server": server, "certificate-authority-data": ca}}],
        "users": [{"name": "bridge", "user": {"token": token}}],
        "contexts": [{"name": "ocr", "context": {"cluster": "lab", "user": "bridge", "namespace": NS}}],
        "current-context": "ocr"}
    tmp = ROOT / "new.kubeconfig"
    tmp.write_text(json.dumps(config))
    tmp.replace(ROOT / "bridge.kubeconfig")


if __name__ == "__main__":
    main()
