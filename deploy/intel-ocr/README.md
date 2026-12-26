# Intel GPU worker for rsRewind (alpha)

This is an operator-managed Kustomize overlay for an x86-64 Linux cluster. Use the synthetic trial before enabling real traffic. The worker sees full screenshot pixels, so the cluster and its administrators must be trusted with this content.

The overlay extends [the private OCR deployment](../homelab/README.md). It retains the loopback TLS endpoint and the existing bridge role. The pod requests one i915 share on an Intel GPU node, two CPU cores at most and a 2 GiB memory limit. Its OpenVINO detector and recognizer both require GPU execution. CPU-side decoding, resizing, box extraction and character decoding still run on the worker node.

The response includes `engine = homelab-ppocrv4-intel-gpu-v1`. English and Chinese PP-OCRv4 weights are taken from RapidOCR's ONNX package. Results can differ from Tesseract and Apple Vision. The horizontal text detector fits the image within 1280 × 800 and maps boxes back to original coordinates. Crops fit within 320 × 48. The decoder suppresses low-confidence detections. Very small, rotated or unusually long text can be missed.

The 4 GiB runtime volume contains only the Python environment, Intel libraries, model files and a checksum manifest. It is mounted read-only in the serving pod. Temporary space is memory-backed, no clickstream or screenshot data is written to the volume, and no HTTP access logs are produced. The pod has no API token and retains the namespace-wide deny-all policy. Only the existing bridge's Kubernetes port forward exposes the TLS socket.

## Configure a private copy

- Select an Intel GPU node with an available `gpu.intel.com/i915` allocation. Check the label with `kubectl get nodes -L kubernetes.io/hostname`. Replace `ocr-gpu.example.invalid` in `gpu-deployment.yaml`, `trial.yaml`, `loader.yaml` and `transfer.yaml` with that label. The placeholders intentionally leave the pods unscheduled.
- Replace the example render GID `109` in `trial.yaml` and `gpu-deployment.yaml` with the group that owns the node’s render device. Use `stat -Lc %g /dev/dri/renderD128` on that node, adapting the device path as necessary.
- The runtime claim uses the cluster default StorageClass. If needed, set `spec.storageClassName` in `runtime.yaml` to an operator-managed class supporting a 4 GiB ReadWriteOnce claim on the selected node.
- Prepare the [base namespace, deny-all policy and TLS Secret](../homelab/README.md). Keep a configured CPU worker available for rollback. First-time deployments must complete the [bootstrap](#bootstrap-a-new-runtime) below before applying this overlay. Review temporary permissions in `transfer.yaml` before use.

## Deploy a prepared runtime

From this directory, confirm the Kubernetes context, node, GPU allocation and namespace. This overlay requires the existing `rsrewind-ocr-tls` Secret, including a certificate for 127.0.0.1. It also needs the prepared `rsrewind-intel-runtime-v1` claim described below. Do not recursively apply the individual files in this directory. The test and transfer manifests are excluded from Kustomize deliberately.

```sh
kubectl apply --dry-run=server -k .
kubectl apply -k .
kubectl -n rsrewind-ocr rollout status deploy/rsrewind-ocr --timeout=6m
kubectl -n rsrewind-ocr logs deploy/rsrewind-ocr --tail=3
```

The startup line identifies the GPU and reports the execution devices for detection and recognition. The first compile takes tens of seconds. The Mac can queue work during this interval. To return to the CPU worker, roll back the GitOps source to the base and apply `kubectl apply -k ../homelab`. Retain the prepared PVC if another rollout is planned.

## Bootstrap a new runtime

Use a fresh claim name for a future runtime. Keep the previous volume until a replacement is healthy. Confirm an available GPU share and a matching render group. The staging pod needs outbound access for signed Debian packages and pinned PyPI packages. The loader pod in the production namespace gets no network access, credentials, devices or user media. All large transfers, package staging and tests run in Kubernetes.

1. Create the disposable namespace and test pod. These manifests assume the namespace is unused.
2. Send only the small scripts to the pod and verify both stages run on the GPU using synthetic images.
3. Confirm the SHA-256 hashes for the two ONNX weights before staging. Check that results include `GPU.0` for both stages and the synthetic phrase `Home Lab 12345`.

```sh
kubectl create -f trial.yaml
kubectl -n rsrewind-intel-test wait --for=condition=Ready pod/trial --timeout=120s
tar -cf - packages.sh stage.sh requirements.txt gpu.py benchmark.py | \
  kubectl -n rsrewind-intel-test exec -i trial -- sh -ec 'tar -xf -; sh stage.sh; PYTHONPATH=/work/py python benchmark.py'
tar -cf - gpu.py server.py test-endpoint.sh -C ../homelab worker.py smoke.py | \
  kubectl -n rsrewind-intel-test exec -i trial -- sh -ec 'tar -xf -; sh test-endpoint.sh'
kubectl -n rsrewind-intel-test exec trial -- sh -ec 'sha256sum py/rapidocr_onnxruntime/models/ch_PP-OCRv4_*_infer.onnx'
```

| Weight | SHA-256 |
|---|---|
| Detection | `d2a7720d45a54257208b1e13e36a8479894cb74155a5efe29462512d42f49da9` |
| Recognition | `48fc40f24f6d2a207a2b1091d3437eb3cc3eb6b676dc3ef9c37384005483683b` |

4. Create a new empty claim and loader. The transfer pod has temporary permissions to run commands only on the two named staging pods. Its short-lived projected credential does not grant exec access to the production worker. The copy script checks each regular file against the source manifest and emits only the model hashes. Compare them to the table.
5. Revoke the transfer identity, delete the loader and release the trial GPU before deploying. Clean up these temporary resources on failure too. Delete the disposable namespace only if it still contains solely this trial.

```sh
kubectl create -f runtime.yaml -f loader.yaml
kubectl -n rsrewind-ocr wait --for=condition=Ready pod/rsrewind-intel-load --timeout=180s
kubectl create -f transfer.yaml
kubectl -n rsrewind-intel-test wait --for=condition=Ready pod/runtime-transfer --timeout=90s
kubectl -n rsrewind-intel-test exec -i runtime-transfer -- sh -c 'cat >/tmp/copy.sh && bash /tmp/copy.sh' < copy-runtime.sh
kubectl -n rsrewind-ocr exec rsrewind-intel-load -- test -f READY
kubectl delete -f transfer.yaml -f loader.yaml
kubectl delete -f trial.yaml
```

The scripts use a pinned Python image and application package versions. Debian dependencies and transitive Python dependencies can change over time. Verify a new result on the test pod before deployment.
