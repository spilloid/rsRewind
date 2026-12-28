# Desktop updates

Settings → Updates shows the installed version. **Check now** opens the project's release notes in the system
browser. Choose a package that matches your existing installation and platform. Follow the package manager's
update procedure if it installed rsRewind. GitHub receives ordinary browser connection information. rsRewind
makes no automated update requests, opens no listening port and transfers no recording history or system inventory.

| Installation | Candidate update path | Prerequisite for unattended installation |
|---|---|---|
| macOS Intel and Apple Silicon | Follow the release's manual DMG instructions | Developer ID signing, notarization and verified consent continuity during an upgrade |
| Windows MSI or portable | Use the release's corresponding signed Windows package | Trusted publisher, same package type and a verified N→N+1 upgrade and recovery |
| Linux | Follow the package manager or use the corresponding AppImage or archive | Verified same-variant package and installer ownership of the install path |

## Signed update delivery

Keep the updater outside the network-free Rust workspace. On Mac, Sparkle supports a signed feed,
an embedded archive verification key and platform signing. Require signed feed validation and bundle identity
checks. Validate metadata freshness and bind version, product, OS, minimum OS version, architecture, artifact
type, runtime variant, size and digest. Reject downgraded, replayed, wrong-product and wrong-platform updates
before staging. Verify a Windows package's publisher independently of its signature in the feed.
[Sparkle documentation](https://sparkle-project.org/documentation/)

Use a stable Pages project URL for the product-specific feed. Have a narrowly scoped release job publish the
signed feed only after it verifies the immutable released assets for every advertised platform. Preserve the last
valid feed through ordinary site rebuilds. Give rsRewind a key independent from tuldMi. Keep signing keys off
Pages and out of untrusted build jobs. Finalize rotation, expiry and revocation before enabling a production feed.

A future **Notify me** setting may opt in to periodic checks at most once per day with jitter, caching and offline
backoff. Installation requires a separate consent. Stage and verify the artifact before waiting for an explicit quit
or agreed maintenance window. Closing the window can leave the recorder running. Installation must preserve
the current capture state, OCR configuration, privacy settings and history. Do not stop capture, OCR, exports
or migrations to make an install slot. Revocation cancels automatic work. Recovery must leave history intact,
including when a schema change makes the prior binary incompatible.

Test manual-mode network silence, withdrawal, stale or offline feed, wrong target and publisher, interrupted
download and installation, low disk space, failed launch and recovery with disposable profiles and keys.
Current Mac artifacts are ad-hoc signed. Unattended installation depends on trusted signing, notarization and an
actual upgrade that preserves Screen Recording consent. No feed, release or signing changes ship in this candidate.

## Offline feed tooling

`release-tools/desktop-feed.py` is a release-engineering tool, separate from the installed apps. It
uses OpenSSL 3 Ed25519 and takes the archived GitHub release API response and locally downloaded
artifacts as explicit inputs. The release job must retrieve both from the official repository over
HTTPS, verify platform publishers and supported minimum OS independently, and supply the applicable
product's key. The generator requires a published, immutable stable release and selects exact
versioned desktop filenames. It matches the local files to GitHub's published sizes and SHA-256
digests. The signed envelope binds the product, version, issue and expiry times, plain-text release
notes, package target and asset metadata. A failed run preserves the existing feed file. Keep
generation serialized per product in the release job.

Use a separate signing key and public key per product. The release job must mount the last trusted
feed before generation to preserve the version floor and reject changes to an existing version's
assets. The consumer must retain its installed and last accepted version floor and reject an expired
feed. This tool does not validate a platform publisher, bundle an updater, schedule network
requests, or publish the feed. In the audited release API responses, the current rsRewind and tuldMi
desktop releases were mutable. They are ineligible until an immutable release is published.

Run the offline fixture tests with Python 3.11+ and OpenSSL 3.

```sh
python3 release-tools/test_desktop_feed.py
```

### Executable offline policy proof

The feed tool also implements an in-memory policy simulation. The test starts in Manual, verifies
a feed only on an explicit check or a due notification check, and takes jitter and time from the
caller. A successful check keeps the signed metadata until expiry. Success and offline failures
delay the next background eligibility time by at least 24 hours. Turning notifications off
stops background eligibility and clears staged state. Skip suppresses that version and Later
temporarily hides the offer. New offers retain the product, package target and version floor
even after restoring a previous application version.

Staging requires explicit user approval and an independently supplied platform-publisher verdict.
The test verifies package bytes before staging and again at simulated quit, then exercises
active work, unexpected exit, interruption, expiry and failed launch. Restoration is simulated
only when the caller confirms that the previous application can read the current library.
An incompatible format calls for manual recovery. The caller-supplied verdicts are fixtures,
and the module performs neither publisher validation nor a real install or rollback. The
candidate apps still ship the manual browser UI. Persistent opt-in, scheduling, OS quiescence
checks, trustworthy publisher verification and a real upgrade test remain integration work.

## Publication and recovery gates

The current release workflow runs on version tags and manual dispatch, including dry runs. It has release write access. Pages runs separately on selected main-branch changes or dispatch with read access to source and write access to Pages and OIDC. Neither workflow currently carries a feed forward. Leave both unchanged until the following path is tested.

1. After a genuine non-dry-run release, validate the public desktop tag, immutable assets and independent platform signatures. A protected environment may then authorize the product-specific metadata signer. Never make signing credentials available to pull requests or ordinary site builds.
2. Reserve `https://spilloid.github.io/rsRewind/updates/stable.json`. Store the previously verified signed output as a versioned release artifact. A serialized Pages deployment must restore and verify that exact output on site-only rebuilds. Abort deployment on missing or invalid state once enabled. Check the public URL after deployment. There is no production feed today.
3. Ship the next verification key in a trusted build before retiring its predecessor. Reject expired metadata. If a key is compromised, halt publishing, revoke it and require a separately verified installer with a fresh trust root. Never accept a replacement authorized only by a compromised key.
4. On an unsuccessful first launch, retain the new library and configuration. Restore a verified previous package only when its schema reader supports that library. If compatibility is uncertain, keep capture stopped and offer assisted repair. A package rollback must never restore an older data directory.
