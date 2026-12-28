#!/usr/bin/env python3
"""Build and verify signed desktop metadata offline. Requires OpenSSL 3."""

import argparse
from dataclasses import dataclass
import base64
import hashlib
import json
import os
from pathlib import Path
import re
import subprocess
import tempfile
import time

MAX_JSON = 512 * 1024
MAX_AGE = 14 * 86400
MAX_ASSET = 4 * 1024**3
VERSION = re.compile(r"(0|[1-9][0-9]{0,8})\.(0|[1-9][0-9]{0,8})\.(0|[1-9][0-9]{0,8})")
REPOS = {"rsrewind": "spilloid/rsRewind", "tuldmi": "Spillers-Technology/tuldMi"}


def version(value):
    match = VERSION.fullmatch(value)
    if not match:
        raise ValueError("expected a stable desktop version")
    return tuple(map(int, match.groups()))


def targets(product, v):
    if product == "rsrewind":
        prefix = f"rsrewind-v{v}"
        return {
            "macos-arm64-dmg": f"{prefix}-macos-arm64.dmg",
            "macos-x86_64-dmg": f"{prefix}-macos-x86_64.dmg",
            "windows-x64-msi": f"{prefix}-x64.msi",
            "windows-x64-zip": f"{prefix}-windows-amd64.zip",
            "linux-x86_64-appimage": f"{prefix}-linux-x86_64.AppImage",
            "linux-x86_64-tar": f"{prefix}-linux-x86_64.tar.gz",
        }
    return {
        "windows-x64-cpu-nsis": f"tuldMi_{v}_x64-cpu-setup.exe",
        "windows-x64-vulkan-nsis": f"tuldMi_{v}_x64-vulkan-setup.exe",
        "macos-arm64-dmg": f"tuldMi_{v}_aarch64.dmg",
        "macos-universal-zip": f"tuldMi-macos-{v}-universal.zip",
    }


def canonical(value):
    return json.dumps(value, ensure_ascii=True, sort_keys=True, separators=(",", ":")).encode()


def bounded_json(path):
    with path.open("rb") as handle:
        raw = handle.read(MAX_JSON + 1)
    if len(raw) > MAX_JSON:
        raise ValueError("oversized metadata")
    return json.loads(raw)


def asset_url(product, v, name):
    return f"https://github.com/{REPOS[product]}/releases/download/v{v}/{name}"


def file_digest(path, expected_size):
    if type(expected_size) is not int or not 0 < expected_size <= MAX_ASSET:
        raise ValueError("invalid asset length")
    if not path.is_file() or path.is_symlink() or path.stat().st_size != expected_size:
        raise ValueError("asset file missing or wrong length")
    with path.open("rb") as handle:
        return hashlib.file_digest(handle, "sha256").hexdigest()


def release_manifest(product, release, published, issued, expires):
    tag = release["tag_name"]
    if not tag.startswith("v"):
        raise ValueError("only stable v-prefixed desktop tags are accepted")
    v = tag[1:]
    version(v)
    if (release.get("draft") is not False or release.get("prerelease") is not False
            or release.get("immutable") is not True or not release.get("published_at")
            or release.get("html_url") != f"https://github.com/{REPOS[product]}/releases/tag/{tag}"):
        raise ValueError("expected an immutable, published stable release for this product")
    by_name = {}
    for asset in release["assets"]:
        name = asset["name"]
        if name in by_name:
            raise ValueError("duplicate release asset")
        by_name[name] = asset
    artifacts = {}
    for target, name in targets(product, v).items():
        item = by_name.get(name)
        if item is None:
            continue
        url = asset_url(product, v, name)
        if item.get("browser_download_url") != url or item.get("state") != "uploaded":
            raise ValueError("unexpected asset origin or state")
        digest = file_digest(published / name, item["size"])
        if item.get("digest") != f"sha256:{digest}":
            raise ValueError("downloaded asset does not match immutable release digest")
        artifacts[target] = {"url": url, "size": item["size"], "sha256": digest}
    if not artifacts:
        raise ValueError("release has no supported desktop package")
    return {"schema": 1, "product": product, "version": v, "issued": issued, "expires": expires,
            "notes": (release.get("body") or "")[:12000], "artifacts": artifacts}


def openssl(operation, key, payload, signature=None):
    with tempfile.TemporaryDirectory() as directory:
        message = Path(directory) / "manifest"
        proof = Path(directory) / "signature"
        message.write_bytes(payload)
        command = ["openssl", "pkeyutl", f"-{operation}", "-rawin", "-inkey", str(key),
                   "-in", str(message)]
        if operation == "verify":
            proof.write_bytes(signature)
            command += ["-pubin", "-sigfile", str(proof)]
        else:
            command += ["-out", str(proof)]
        completed = subprocess.run(command, capture_output=True, timeout=10, check=False)
        if completed.returncode:
            raise ValueError(f"OpenSSL {operation} failed")
        if operation == "sign":
            result = proof.read_bytes()
            if len(result) != 64:
                raise ValueError("expected Ed25519 signature")
            return result
        return None


def verify(envelope, key, product, now, minimum, target=None):
    manifest = envelope["manifest"]
    signature = base64.b64decode(envelope["signature"], validate=True)
    if len(signature) != 64:
        raise ValueError("invalid Ed25519 signature length")
    openssl("verify", key, canonical(manifest), signature)
    if manifest.get("schema") != 1 or manifest.get("product") != product:
        raise ValueError("wrong schema or product")
    v = manifest["version"]
    if version(v) < version(minimum):
        raise ValueError("downgraded release")
    issued = manifest["issued"]
    expires = manifest["expires"]
    if type(issued) is not int or type(expires) is not int or not issued <= now < expires <= issued + MAX_AGE:
        raise ValueError("expired or invalid release lifetime")
    expected = targets(product, v)
    artifacts = manifest["artifacts"]
    if not artifacts or (target is not None and target not in artifacts):
        raise ValueError("no artifact for target")
    if not isinstance(manifest["notes"], str) or len(manifest["notes"]) > 12000:
        raise ValueError("invalid release notes")
    for name, artifact in artifacts.items():
        if (name not in expected or artifact["url"] != asset_url(product, v, expected[name])
                or type(artifact["size"]) is not int or not 0 < artifact["size"] <= MAX_ASSET
                or not re.fullmatch(r"[a-f0-9]{64}", artifact["sha256"])):
            raise ValueError("invalid target or artifact")
    return manifest


@dataclass
class UpdatePolicy:
    """Offline consent and upgrade state machine. It never performs an installation."""

    product: str
    target: str
    installed: str
    notify: bool = False
    next_check: int = 0
    last_success: int | None = None
    failures: int = 0
    skipped: str | None = None
    later_until: int = 0
    cached: dict | None = None
    highest_seen: str | None = None
    staged: tuple[str, int, Path, int, str] | None = None
    previous: str | None = None

    def set_notify(self, enabled, now):
        self.notify = enabled
        if not enabled:
            self.staged = None
        elif not self.next_check:
            self.next_check = now + 86400

    def due(self, now):
        return self.notify and now >= self.next_check

    def checked(self, envelope, key, now, *, manual, jitter=0):
        """Accept metadata from an explicit check or an eligible notification check."""
        if not manual and not self.due(now):
            return None
        if not 0 <= jitter <= 3600:
            raise ValueError("jitter outside allowed range")
        floor = max(filter(None, (self.installed, self.highest_seen)), key=version)
        try:
            manifest = json.loads(canonical(verify(envelope, key, self.product, now, floor, self.target)))
            if self.cached and manifest["issued"] < self.cached["issued"]:
                raise ValueError("release metadata predates the latest accepted feed")
            if (self.cached and manifest["version"] == self.cached["version"]
                    and manifest["artifacts"] != self.cached["artifacts"]):
                raise ValueError("release artifacts changed for an accepted version")
        except (ValueError, OSError, KeyError, TypeError, subprocess.TimeoutExpired):
            self.failed(now, jitter)
            raise
        self.failures = 0
        self.next_check = now + 86400 + jitter
        self.last_success = now
        self.cached = manifest
        self.highest_seen = manifest["version"]
        return self.offer(now)

    def failed(self, now, jitter=0):
        self.failures += 1
        self.next_check = now + (86400 << min(self.failures - 1, 3)) + jitter

    def offer(self, now):
        item = self.cached
        if (item is None or now >= item["expires"] or now < self.later_until
                or item["version"] == self.skipped or version(item["version"]) <= version(self.installed)):
            return None
        return item["version"]

    def skip(self, now):
        if offered := self.offer(now):
            self.skipped = offered
            self.staged = None

    def later(self, now, delay=86400):
        self.later_until = now + max(0, delay)
        self.staged = None

    def stage(self, path, now, *, user_approved, publisher_verified):
        """Bind the staged bytes to the accepted target after an independent platform check."""
        offered = self.offer(now)
        if not offered or not user_approved or not publisher_verified:
            return False
        artifact = self.cached["artifacts"][self.target]
        self.staged = None
        if file_digest(path, artifact["size"]) != artifact["sha256"]:
            raise ValueError("staged package failed digest verification")
        self.staged = (offered, self.cached["expires"], path,
                       artifact["size"], artifact["sha256"])
        return True

    def simulate_quit(self, now, *, user_initiated, active_work):
        if not self.staged:
            return "nothing-staged"
        offered, expires, path, size, digest = self.staged
        if now >= expires or self.offer(now) != offered:
            self.staged = None
            return "expired-or-superseded"
        if not user_initiated or active_work:
            return "deferred"
        if self.previous is not None:
            return "trial-already-pending"
        try:
            still_verified = file_digest(path, size) == digest
        except (OSError, ValueError):
            still_verified = False
        if not still_verified:
            self.staged = None
            return "staged-package-damaged"
        self.previous, self.installed = self.installed, offered
        self.staged = None
        return "trial"

    def finish_trial(self, *, launch_ok, previous_can_read_library):
        if self.previous is None:
            return "nothing-to-recover"
        if launch_ok:
            self.previous = None
            return "accepted"
        if not previous_can_read_library:
            return "manual-recovery-required"
        self.installed, self.previous = self.previous, None
        return "restored-previous"


def atomic_write(path, payload):
    with tempfile.NamedTemporaryFile(dir=path.parent, delete=False) as handle:
        staging = Path(handle.name)
        try:
            handle.write(payload)
            handle.flush()
            os.fsync(handle.fileno())
            handle.close()
            os.replace(staging, path)
        finally:
            staging.unlink(missing_ok=True)


def main():
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("operation", choices=("generate", "verify"))
    cli.add_argument("--product", choices=REPOS, required=True)
    cli.add_argument("--feed", type=Path, required=True)
    cli.add_argument("--public-key", type=Path, required=True)
    cli.add_argument("--minimum", required=True, help="already trusted version floor")
    cli.add_argument("--target")
    cli.add_argument("--release", type=Path)
    cli.add_argument("--assets", type=Path)
    cli.add_argument("--private-key", type=Path)
    args = cli.parse_args()
    now = int(time.time())
    try:
        if args.operation == "verify":
            print(json.dumps(verify(bounded_json(args.feed), args.public_key, args.product, now,
                                    args.minimum, args.target), indent=2))
            return
        if args.release is None or args.assets is None or args.private_key is None:
            raise ValueError("generate requires --release, --assets and --private-key")
        manifest = release_manifest(args.product, bounded_json(args.release), args.assets,
                                    now, now + MAX_AGE)
        if args.feed.exists():
            previous = bounded_json(args.feed)
            prior = verify(previous, args.public_key, args.product, previous["manifest"]["issued"], args.minimum)
            if version(manifest["version"]) < version(prior["version"]):
                raise ValueError("refusing to replace the last valid feed with an older version")
            if manifest["version"] == prior["version"] and manifest["artifacts"] != prior["artifacts"]:
                raise ValueError("release assets changed for an already published version")
        signature = openssl("sign", args.private_key, canonical(manifest))
        envelope = {"manifest": manifest, "signature": base64.b64encode(signature).decode("ascii")}
        verify(envelope, args.public_key, args.product, now, args.minimum, args.target)
        atomic_write(args.feed, canonical(envelope) + b"\n")
    except (OSError, ValueError, KeyError, TypeError, subprocess.TimeoutExpired) as error:
        cli.exit(1, f"desktop-feed: {error}\n")


if __name__ == "__main__":
    main()
