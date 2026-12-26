# rsRewind OCR worker (alpha)

This is an operator-managed Kubernetes example. It does nothing until you deploy a worker and opt into offloading on the capture client. Every submitted image can contain sensitive on-screen material. Only use a cluster whose administrators you trust. Review the capture exclusions and run the synthetic test before connecting real history.

The Mac sends one stored WebP over a TLS connection inside a Kubernetes port forward. The worker returns English OCR lines and pixel coordinates. The Mac owns the queue, images, search index and MCP access. No other namespace, including Paperless, needs to receive traffic or share data with this worker.

The pinned image supplies Python, Pillow and Tesseract. Its normal entrypoint is replaced. The pod has no API token, persistent storage, Service or Ingress. It binds to loopback, runs one recognition at a time, suppresses request logs and uses a memory-backed temporary directory. Keep the namespace dedicated to OCR because the bridge identity can forward to pods in this namespace.

## Deploy from the repository root

In a private copy, replace `ocr-cpu.example.invalid` in `worker.yaml` with the selected node’s `kubernetes.io/hostname` label. The placeholder intentionally leaves the pod unscheduled. Confirm the Kubernetes context and check the node’s capacity with `kubectl get nodes -L kubernetes.io/hostname` and `kubectl describe node NODE`. The worker requests 250 mCPU and 192 MiB and caps usage at two CPUs and 1 GiB.

Use a dedicated namespace on a cluster that enforces NetworkPolicy. Review the [bridge privileges](bridge-rbac.yaml) and configure TLS issuance, rotation and credential revocation before use. The optional [Intel GPU overlay](../intel-ocr/README.md) adds a separate runtime provisioning stage.

1. Apply the namespace and policy with `kubectl -n rsrewind-ocr apply -f deploy/homelab/namespace.yaml`.
2. Provision the `rsrewind-ocr-tls` TLS secret in that namespace. Use a dedicated certificate with IP SAN `127.0.0.1`. The bridge trusts the public certificate from this secret. Keep the private key and bridge credentials out of source control.
3. Apply and verify the worker.

```sh
kubectl apply -k deploy/homelab
kubectl -n rsrewind-ocr rollout status deployment/rsrewind-ocr
kubectl -n rsrewind-ocr exec -i deployment/rsrewind-ocr -- python3 -I -B - < deploy/homelab/smoke.py
```

Run the synthetic check before enabling real traffic. If a bridge is active, it may occupy the worker and return HTTP 503 to the test. The test runs in the pod and needs an operator identity. The bridge role cannot run commands or read Secrets.

## Interface and maintenance

- `GET /healthz` checks loopback TLS and worker availability. Startup verifies the English language pack.
- `POST /v1/ocr` accepts a single `image/webp` body up to 8 MiB and 16 million pixels. Each block contains text, x, y, width, height and confidence from 0 to 1. Coordinates refer to the original frame.
- HTTP 413 and 422 identify unsupported or malformed input. HTTP 503 means the worker is busy or unavailable. Unacknowledged jobs stay on the Mac for retry.
- After a certificate rotation, restart the Deployment to load the new key pair and verify the replacement certificate before updating the Mac's pin. A different certificate interrupts the handoff until the pin is updated.
- To revoke a Mac, stop its bridge, revoke its distinct service-account token Secret and restart the worker to close any remaining port forwards. Scaling the Deployment to zero suspends all offloading.
