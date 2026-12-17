"""Mount the DMG and simulate replacing a Store installation in a temporary directory."""
from pathlib import Path
import plistlib
import subprocess
import sys
import tempfile

from dmg import check_entitlements, create_image


def check_app(app, direct):
    contents = app / "Contents"
    info = plistlib.loads((contents / "Info.plist").read_bytes())
    assert app.name == "Lockbook.app" and info["CFBundleIdentifier"] == "app.lockbook"
    assert ("SUFeedURL" in info) == direct
    assert (contents / "Frameworks/Sparkle.framework").exists() == direct
    linked = subprocess.check_output(["otool", "-L", contents / "MacOS/Lockbook"])
    assert (b"Sparkle.framework" in linked) == direct
    extension = contents / "PlugIns/FileProvider.appex"
    check_entitlements(app, sandboxed=not direct)
    check_entitlements(extension, sandboxed=True)
    provider = plistlib.loads((extension / "Contents/Info.plist").read_bytes())
    assert provider["CFBundleIdentifier"] == "app.lockbook.FileProvider"
    assert provider["NSExtension"]["NSExtensionFileProviderDocumentGroup"] == "group.app.lockbook"


def test_install(store, direct, dmg=None):
    check_app(store, False)
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp)
        installed = root / "Applications/Lockbook.app"
        subprocess.run(["ditto", store, installed], check=True)
        if dmg is None:
            dmg = root / "lockbook-macos.dmg"
            create_image(direct, dmg)
        mount = root / "volume"
        subprocess.run(["hdiutil", "attach", "-readonly", "-nobrowse", "-mountpoint", mount, dmg], check=True)
        try:
            assert (mount / "Applications").readlink() == Path("/Applications")
            installed.rename(root / "old.app")
            subprocess.run(["ditto", mount / "Lockbook.app", installed], check=True)
        finally:
            subprocess.run(["hdiutil", "detach", mount], check=True)
        check_app(installed, True)
        subprocess.run(["codesign", "--verify", "--deep", "--strict", installed], check=True)
        subprocess.run(["git", "diff", "--no-index", "--quiet", direct, installed], check=True)


if __name__ == "__main__":
    test_install(*map(Path, sys.argv[1:]))
