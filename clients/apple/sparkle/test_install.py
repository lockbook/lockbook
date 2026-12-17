"""Mount the DMG and simulate replacing a Store installation in a temporary directory."""
from pathlib import Path
import subprocess
import sys
import tempfile

from dmg import create_image
from verify import check_app


def test_install(store, direct, dmg=None):
    check_app(store, "Store")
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
        check_app(installed, "Direct")
        subprocess.run(["codesign", "--verify", "--deep", "--strict", installed], check=True)
        subprocess.run(["git", "diff", "--no-index", "--quiet", direct, installed], check=True)


if __name__ == "__main__":
    test_install(*map(Path, sys.argv[1:]))
