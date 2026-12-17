"""Prepare the pinned framework, signing tools, and direct-download app metadata."""
import argparse
import base64
import hashlib
import os
from pathlib import Path
import plistlib
import subprocess

APPLE = Path(__file__).resolve().parents[1]
SDK = APPLE / "build/Sparkle"
VERSION = "2.11.0"
SHA256 = "34940e60a4f8a0b1c3bcbb8a6ecc15a0708b55d0b667e9a3bfc732df354bb89e"
RELEASES = "https://github.com/lockbook/lockbook/releases"
FEED = f"{RELEASES}/latest/download/appcast.xml"
UPDATE_SETTINGS = dict(
    SUFeedURL=FEED,
    SUEnableAutomaticChecks=True,
    SUAutomaticallyUpdate=True,
    SUVerifyUpdateBeforeExtraction=True,
    SURequireSignedFeed=True,
    SURequireFeedBundleIdentifier=True,
    SUSignedFeedFailureExpirationInterval=0,
    SUAllowsKeyRotationBeforeExtraction=False,
    SUAllowsPackageUpdates=False,
)


def prepare(tools_only=False):
    key = os.environ.get("SPARKLE_PUBLIC_KEY", "").strip()
    if not tools_only and len(base64.b64decode(key, validate=True)) != 32:
        raise SystemExit("Set SPARKLE_PUBLIC_KEY to the public key from Sparkle's generate_keys")

    SDK.mkdir(parents=True, exist_ok=True)
    archive = SDK / f"Sparkle-{VERSION}.tar.xz"
    url = f"https://github.com/sparkle-project/Sparkle/releases/download/{VERSION}/{archive.name}"
    if not archive.exists() or hashlib.sha256(archive.read_bytes()).hexdigest() != SHA256:
        subprocess.run(["/usr/bin/curl", "-q", "-fLsS", "--proto", "=https", "--retry", "3",
                        "-o", archive, url], check=True)
        if hashlib.sha256(archive.read_bytes()).hexdigest() != SHA256:
            raise SystemExit("Sparkle checksum mismatch")
    # Keep framework helpers executable by every user on a shared Mac.
    subprocess.run(["/usr/bin/tar", "-xf", archive, "-C", SDK,
                    "Sparkle.framework", "bin", "LICENSE"], check=True, umask=0o022)
    (SDK / "LICENSE").replace(SDK / "Sparkle-LICENSE.txt")

    if tools_only:
        return

    info = plistlib.loads((APPLE / "Info.plist").read_bytes())
    info.update(UPDATE_SETTINGS, SUPublicEDKey=key)
    (SDK / "Info.plist").write_bytes(plistlib.dumps(info))


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--tools-only", action="store_true", help="Fetch tools for initial key setup")
    prepare(**vars(parser.parse_args()))
