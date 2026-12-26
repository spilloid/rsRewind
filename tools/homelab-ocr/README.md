# Mac OCR offload (alpha)

This optional companion runs alongside the signed Mac app (schema 2, versions 0.2.3 and 0.2.4). The recorder keeps capturing changed frames and enforcing exclusions. tuldMi handles audio separately. The bridge sends one WebP at a time over a certificate-pinned, loopback-only Kubernetes tunnel. It stores recognized lines, pixel boxes and search entries in the Mac's existing SQLite database. The normal UI and MCP see the results through the existing index. MCP permissions are independent of offload.

## Deployment

Use Python 3.11 or newer to install, Apple's signed Command Line Tools Python to run the agent, and kubectl. The signed host needs SQLite with FTS5 secure-delete support (SQLite 3.42 or later). The tested host ships with 3.43.2. macOS attributes Local Network access separately to different Python installations. The approved signed Python host opens the connection to the cluster and relays the Kubernetes TLS stream on loopback. kubectl still verifies the original server address and CA. It forwards only to the OCR pod, which presents a second pinned TLS certificate. Install the signed app in the user's Applications directory. Check [the private transport setup](../../deploy/homelab/README.md) and [Intel GPU runtime](../../deploy/intel-ocr/README.md) and run its synthetic test first. Use a dedicated namespace and a distinct client name per Mac. Supply the intended context and HTTPS API address including the port. Replace the example values below.

From the rsRewind checkout, run these commands only after authorizing transfer of all pending and future stored screen images to the lab.

```sh
python3 -B tools/homelab-ocr/provision.py --context my-cluster --api-server https://api.example.invalid:6443 --client laptop
python3 -B tools/homelab-ocr/install.py --offload-pending-and-future
```

Provisioning uses the operator's current lab credentials once to create a dedicated service account token Secret and store a restricted kubeconfig with the public worker certificate. The identity can discover the worker and port-forward within its dedicated namespace. The token is long-lived. Keep the entire private directory outside source control. To revoke, stop the helper, delete the client token Secret named `rsrewind-bridge-<client>` in rsrewind-ocr and restart the worker to drop active connections.

The installer preserves the original TOML, disables native OCR and restarts capture, which leaves a short capture gap. A user LaunchAgent starts the bridge at login. Grant Local Network access to Python if macOS asks. The app's OCR toggle only controls native processing. The bridge adopts newly skipped frames after enrollment and processes all pending frames, including any backlog. Keep the bridge enabled while native OCR is off. On network errors it backs off to 60 seconds, leaving work pending. Retention and manual deletion still apply to queued data.

Inspect status without reading private content.

```sh
cat "$HOME/Library/Application Support/rsRewind-Offload/state.json"
launchctl print "gui/$(id -u)/us.spillerstech.rsrewind-ocr"
sqlite3 -readonly "$HOME/Library/Application Support/rsRewind/recall.db" \
 'select ocr_engine,ocr_status,count(*),round(avg(ocr_ms)) from visual_states group by 1,2'
```

The state file shows the last transition, not a live heartbeat. Results commit only when the row still points at the same image. Invalid images are marked failed. Expired permissions and transport failures leave frames queued. The helper refuses unknown schema versions. Upgrade the bridge with the app if the storage format changes.

## Rollback

Run `python3 -B tools/homelab-ocr/install.py --restore-local`. This removes the login agent, restores native OCR and restarts the recorder. Existing indexed history stays local. Native OCR will pick up pending rows. Credentials remain in the private app directory for separate revocation. The original configuration is saved as `config-before-offload.toml` in that directory.

## Verification

On a worker, run `python3 -B tools/homelab-ocr/test_bridge.py -v` from the repository root. Tests use an in-memory SQLite store and a stub remote service. No real capture is required.
