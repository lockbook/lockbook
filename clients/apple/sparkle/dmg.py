"""Package the stapled Developer ID export for drag-to-Applications installation."""
from pathlib import Path
import plistlib
import re
import subprocess
import tempfile

from prepare import APPLE

GROUP = "group.app.lockbook"
GROUPS = "com.apple.security.application-groups"


def check_entitlements(bundle, sandboxed):
    entitlements = plistlib.loads(subprocess.check_output(
        ["codesign", "-d", "--entitlements", "-", "--xml", bundle]))
    if entitlements.get("com.apple.security.app-sandbox", False) != sandboxed:
        raise ValueError(f"Unexpected App Sandbox entitlement for {bundle}")
    if GROUP not in entitlements.get(GROUPS, []):
        raise ValueError(f"Missing {GROUP} entitlement for {bundle}")


def signing_identity(bundle, identifier, sandboxed):
    details = subprocess.check_output(["codesign", "-dvv", bundle], stderr=subprocess.STDOUT, text=True)
    identity = re.search(r"^Authority=(Developer ID Application: .+ \(39ZS78S25U\))$", details, re.M)
    if not identity or "Runtime Version=" not in details or f"Identifier={identifier}\n" not in details:
        raise ValueError(f"Unexpected signing identity, identifier or runtime for {bundle}")

    check_entitlements(bundle, sandboxed)
    # A group.* identifier must also be authorized in the Developer ID profile.
    profile = plistlib.loads(subprocess.check_output(
        ["security", "cms", "-D", "-i", bundle / "Contents/embedded.provisionprofile"]))
    if GROUP not in profile["Entitlements"].get(GROUPS, []):
        raise ValueError(f"Missing {GROUP} authorization for {bundle}")
    return identity[1]


def create_image(app, dmg):
    with tempfile.TemporaryDirectory() as tmp:
        stage = Path(tmp)
        subprocess.run(["ditto", app, stage / app.name], check=True)
        (stage / "Applications").symlink_to("/Applications")
        subprocess.run(["hdiutil", "create", "-volname", "Lockbook", "-fs", "APFS",
                        "-format", "ULFO", "-srcfolder", stage, dmg], check=True)


if __name__ == "__main__":
    app = APPLE / "build/Lockbook.app"
    dmg = APPLE / "build/lockbook-macos.dmg"
    subprocess.run(["codesign", "--verify", "--deep", "--strict", app], check=True)
    identity = signing_identity(app, "app.lockbook", False)
    signing_identity(app / "Contents/PlugIns/FileProvider.appex", "app.lockbook.FileProvider", True)
    create_image(app, dmg)
    subprocess.run(["codesign", "--sign", identity, "--timestamp", dmg], check=True)
    subprocess.run(["codesign", "--verify", "--strict", dmg], check=True)
