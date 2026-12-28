import base64
import copy
import importlib.util
from pathlib import Path
import subprocess
import tempfile
import unittest

spec = importlib.util.spec_from_file_location("desktop_feed", Path(__file__).with_name("desktop-feed.py"))
feed = importlib.util.module_from_spec(spec)
spec.loader.exec_module(feed)


class DesktopFeedTests(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        self.private = self.root / "private.pem"
        self.public = self.root / "public.pem"
        subprocess.run(["openssl", "genpkey", "-algorithm", "ED25519", "-out", self.private],
                       check=True, capture_output=True)
        subprocess.run(["openssl", "pkey", "-in", self.private, "-pubout", "-out", self.public],
                       check=True, capture_output=True)
        self.asset = "rsrewind-v0.2.4-macos-arm64.dmg"
        (self.root / self.asset).write_bytes(b"synthetic package")
        size = (self.root / self.asset).stat().st_size
        self.release = {
            "tag_name": "v0.2.4", "draft": False, "prerelease": False, "immutable": True,
            "published_at": "2026-12-27T00:00:00Z",
            "html_url": "https://github.com/spilloid/rsRewind/releases/tag/v0.2.4",
            "assets": [{
                "name": self.asset, "size": size, "state": "uploaded",
                "digest": "sha256:" + feed.file_digest(self.root / self.asset, size),
                "browser_download_url": feed.asset_url("rsrewind", "0.2.4", self.asset),
            }],
        }

    def make(self):
        return feed.release_manifest("rsrewind", self.release, self.root, 100, 200)

    def envelope(self, manifest):
        proof = feed.openssl("sign", self.private, feed.canonical(manifest))
        return {"manifest": manifest, "signature": base64.b64encode(proof).decode("ascii")}

    def verify(self, envelope, **overrides):
        values = dict(product="rsrewind", now=110, minimum="0.2.3", target="macos-arm64-dmg")
        values.update(overrides)
        return feed.verify(envelope, self.public, **values)

    def test_valid_target_and_lifetime(self):
        self.assertEqual(self.verify(self.envelope(self.make()))["version"], "0.2.4")

    def test_wrong_product_target_clock_version_and_tampering(self):
        signed = self.envelope(self.make())
        for overrides in (dict(product="tuldmi"), dict(target="macos-x86_64-dmg"),
                          dict(now=200), dict(now=99), dict(minimum="0.2.5")):
            with self.subTest(overrides=overrides), self.assertRaises(ValueError):
                self.verify(signed, **overrides)
        signed["manifest"]["notes"] = "new instructions"
        with self.assertRaisesRegex(ValueError, "verify failed"):
            self.verify(signed)

    def test_release_and_download_must_match(self):
        for key, value in (("draft", True), ("prerelease", True), ("immutable", False),
                           ("tag_name", "phone-link-0.2.4")):
            initial = self.release
            self.release = dict(initial, **{key: value})
            with self.subTest(key=key), self.assertRaises(ValueError):
                self.make()
            self.release = initial
        (self.root / self.asset).write_bytes(b"synthetiC package")
        with self.assertRaisesRegex(ValueError, "release digest"):
            self.make()

    def test_tuldmi_arm64_dmg_keeps_its_own_target(self):
        product = "tuldmi"
        target = "macos-arm64-dmg"
        name = "tuldMi_0.8.0_aarch64.dmg"
        (self.root / name).write_bytes(b"arm64")
        url = feed.asset_url(product, "0.8.0", name)
        release = dict(self.release, tag_name="v0.8.0",
                       html_url="https://github.com/Spillers-Technology/tuldMi/releases/tag/v0.8.0",
                       assets=[{"name": name, "browser_download_url": url, "state": "uploaded",
                                "size": 5, "digest": "sha256:" + feed.file_digest(self.root / name, 5)}])
        manifest = feed.release_manifest(product, release, self.root, 100, 200)
        signed = self.envelope(manifest)
        self.assertEqual(self.verify(signed, product=product, target=target)["artifacts"][target]["url"], url)
        with self.assertRaisesRegex(ValueError, "no artifact for target"):
            self.verify(signed, product=product, target="macos-universal-zip")

    def policy(self):
        return feed.UpdatePolicy("rsrewind", "macos-arm64-dmg", "0.2.3")

    def test_manual_default_consent_jitter_cache_skip_later_and_offline_backoff(self):
        policy = self.policy()
        signed = self.envelope(self.make())
        self.assertFalse(policy.due(110))
        self.assertIsNone(policy.checked(signed, self.public, 110, manual=False))
        self.assertEqual(policy.checked(signed, self.public, 110, manual=True, jitter=12), "0.2.4")
        policy.set_notify(True, 110)
        self.assertFalse(policy.due(86521))
        self.assertTrue(policy.due(86522))
        policy.later(112, delay=2)
        self.assertIsNone(policy.offer(113))
        self.assertEqual(policy.offer(114), "0.2.4")
        policy.skip(114)
        self.assertIsNone(policy.offer(115))
        policy.failed(120, jitter=40)
        self.assertEqual(policy.next_check, 86560)
        policy.failed(86560)
        self.assertEqual(policy.next_check, 259360)
        self.assertEqual(policy.last_success, 110)
        policy.set_notify(False, 120)
        self.assertFalse(policy.due(500000))
        policy.skipped = None
        self.assertIsNone(policy.offer(200))

    def test_tamper_interruption_recovery_and_consent_withdrawal(self):
        policy = self.policy()
        signed = self.envelope(self.make())
        policy.set_notify(True, 100)
        policy.checked(signed, self.public, 110, manual=True)
        package = self.root / self.asset
        stage = lambda now: policy.stage(package, now, user_approved=True, publisher_verified=True)
        self.assertFalse(policy.stage(package, 111, user_approved=True, publisher_verified=False))
        self.assertTrue(stage(111))
        policy.set_notify(False, 112)
        self.assertEqual(policy.simulate_quit(113, user_initiated=True, active_work=False), "nothing-staged")
        self.assertTrue(stage(114))
        self.assertEqual(policy.simulate_quit(115, user_initiated=True, active_work=True), "deferred")
        self.assertEqual(policy.simulate_quit(116, user_initiated=False, active_work=False), "deferred")
        package.write_bytes(b"partial download")
        self.assertEqual(policy.simulate_quit(117, user_initiated=True, active_work=False), "staged-package-damaged")
        self.assertEqual(policy.installed, "0.2.3")
        package.write_bytes(b"synthetic package")
        self.assertTrue(stage(118))
        self.assertEqual(policy.simulate_quit(119, user_initiated=True, active_work=False), "trial")
        self.assertEqual(policy.finish_trial(launch_ok=False, previous_can_read_library=False),
                         "manual-recovery-required")
        self.assertEqual(policy.installed, "0.2.4")
        self.assertEqual(policy.finish_trial(launch_ok=False, previous_can_read_library=True),
                         "restored-previous")
        self.assertEqual(policy.installed, "0.2.3")
        self.assertEqual(policy.highest_seen, "0.2.4")
        self.assertTrue(stage(120))
        self.assertEqual(policy.simulate_quit(200, user_initiated=True, active_work=False), "expired-or-superseded")

    def test_trial_success_keeps_upgrade_and_rejects_wrong_variant(self):
        signed = self.envelope(self.make())
        wrong_variant = feed.UpdatePolicy("rsrewind", "macos-x86_64-dmg", "0.2.3")
        with self.assertRaisesRegex(ValueError, "no artifact for target"):
            wrong_variant.checked(signed, self.public, 110, manual=True)
        self.assertIsNone(wrong_variant.cached)

        policy = self.policy()
        self.assertEqual(policy.checked(signed, self.public, 110, manual=True), "0.2.4")
        signed["manifest"]["artifacts"].clear()
        package = self.root / self.asset
        self.assertTrue(policy.stage(package, 111, user_approved=True, publisher_verified=True))
        self.assertEqual(policy.simulate_quit(112, user_initiated=True, active_work=False), "trial")
        self.assertEqual(policy.finish_trial(launch_ok=True, previous_can_read_library=True), "accepted")
        self.assertEqual(policy.installed, "0.2.4")
        self.assertIsNone(policy.offer(113))

    def test_failed_generation_preserves_last_feed(self):
        output = self.root / "stable.json"
        release_path = self.root / "release.json"
        command = ["python3", str(Path(feed.__file__)), "generate", "--product", "rsrewind",
                   "--feed", str(output), "--minimum", "0.2.3", "--public-key", str(self.public),
                   "--private-key", str(self.private), "--release", str(release_path),
                   "--assets", str(self.root)]
        release_path.write_bytes(feed.canonical(self.release))
        subprocess.run(command, check=True, capture_output=True)
        trusted = output.read_bytes()
        changed = copy.deepcopy(self.release)
        changed["immutable"] = False
        release_path.write_bytes(feed.canonical(changed))
        self.assertNotEqual(subprocess.run(command, check=False, capture_output=True).returncode, 0)
        self.assertEqual(output.read_bytes(), trusted)


if __name__ == "__main__":
    unittest.main()
