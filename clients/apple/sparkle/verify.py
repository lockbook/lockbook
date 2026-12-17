"""Validate the signed app before export and again after Developer ID re-signing."""
from pathlib import Path
import plistlib
import subprocess
import sys

GROUP = "group.app.lockbook"
GROUPS = "com.apple.security.application-groups"
PCC = "com.apple.developer.private-cloud-compute"


def check_entitlements(bundle, *, sandboxed, pcc=False):
    entitlements = plistlib.loads(subprocess.check_output(
        ["codesign", "-d", "--entitlements", "-", "--xml", bundle]))
    if entitlements.get("com.apple.security.app-sandbox", False) != sandboxed:
        raise ValueError(f"Unexpected App Sandbox entitlement for {bundle}")
    if GROUP not in entitlements.get(GROUPS, []):
        raise ValueError(f"Missing {GROUP} entitlement for {bundle}")
    if pcc and entitlements.get(PCC) is not True:
        raise ValueError(f"Missing Private Cloud Compute entitlement for {bundle}")
    if not pcc and PCC in entitlements:
        raise ValueError(f"Unexpected Private Cloud Compute entitlement for {bundle}")


def check_app(app, distribution):
    if distribution not in ("Store", "CI", "Direct"):
        raise ValueError(f"Unknown distribution {distribution}")
    store = distribution == "Store"
    sparkle = distribution == "Direct"
    contents = app / "Contents"
    info = plistlib.loads((contents / "Info.plist").read_bytes())
    if app.name != "Lockbook.app" or info["CFBundleIdentifier"] != "app.lockbook":
        raise ValueError(f"Unexpected app identity for {app}")
    check_entitlements(app, sandboxed=store, pcc=store)

    linked = subprocess.check_output(["otool", "-L", contents / "MacOS/Lockbook"])
    if (("SUFeedURL" in info) != sparkle
            or (contents / "Frameworks/Sparkle.framework").exists() != sparkle
            or (b"Sparkle.framework" in linked) != sparkle):
        raise ValueError(f"Unexpected Sparkle configuration for {distribution} in {app}")

    extension = contents / "PlugIns/FileProvider.appex"
    check_entitlements(extension, sandboxed=True)
    provider = plistlib.loads((extension / "Contents/Info.plist").read_bytes())
    if (provider["CFBundleIdentifier"] != "app.lockbook.FileProvider"
            or provider["NSExtension"]["NSExtensionFileProviderDocumentGroup"] != GROUP):
        raise ValueError(f"Unexpected File Provider identity or group in {extension}")


if __name__ == "__main__":
    check_app(Path(sys.argv[2]), sys.argv[1])
