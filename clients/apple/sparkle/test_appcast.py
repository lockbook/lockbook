"""Run after prepare.py --tools-only. Uses throwaway keys, ad hoc app bundles, and no network."""
import hashlib
import os
from pathlib import Path
import plistlib
import shutil
import subprocess
import tempfile
import unittest
from unittest.mock import patch

import appcast
from appcast import ARCHIVE, SPARKLE, generate
from prepare import FEED, SDK, UPDATE_SETTINGS


class TestAppcast(unittest.TestCase):
    def setUp(self):
        clean = patch.dict(os.environ)
        clean.start()
        self.addCleanup(clean.stop)
        os.environ.pop("SPARKLE_PRIVATE_KEY", None)
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        self.feed = self.root / "appcast.xml"
        self.digest = self.root / "previous.sha256"
        self.archive = self.root / ARCHIVE
        self.previous = self.root / "previous-20261201.121212.zip"
        self.notes = "Checks < and > & text including ]]>"
        (self.root / "notes.txt").write_text(self.notes)
        private, self.public = subprocess.check_output(["swift", "-e", """
            import CryptoKit
            let key = Curve25519.Signing.PrivateKey()
            print(key.rawRepresentation.base64EncodedString())
            print(key.publicKey.rawRepresentation.base64EncodedString())
        """], text=True).splitlines()
        self.key = {"SPARKLE_PRIVATE_KEY": private}

    def fixture(self, day, tag=None, **overrides):
        with tempfile.TemporaryDirectory(dir=self.root) as tmp:
            contents = Path(tmp) / "Lockbook.app/Contents"
            (contents / "MacOS").mkdir(parents=True)
            shutil.copy("/usr/bin/true", contents / "MacOS/Lockbook")
            shutil.copytree(SDK / "Sparkle.framework", contents / "Frameworks/Sparkle.framework",
                            symlinks=True)
            info = UPDATE_SETTINGS.copy()
            info.update(CFBundleIdentifier="app.lockbook", CFBundleExecutable="Lockbook",
                        CFBundleVersion=f"202612{day:02}.121212", CFBundlePackageType="APPL",
                        CFBundleShortVersionString=tag or f"26.12.{day}", SUPublicEDKey=self.public,
                        LSMinimumSystemVersion="26.0", **overrides)
            (contents / "Info.plist").write_bytes(plistlib.dumps(info))
            subprocess.run(["codesign", "-fs", "-", contents.parent], check=True)
            subprocess.run(["ditto", "-ck", "--keepParent", contents.parent, self.archive], check=True)

    def test_release(self):
        self.fixture(1)
        with patch.dict(os.environ, self.key):
            generate(self.root, "26.12.1", bootstrap=True)
            self.assertEqual(self.digest.read_text().strip(), "0")
            with self.assertRaisesRegex(ValueError, "increase"):
                generate(self.root, "26.12.1", local=True)
        self.archive.rename(self.previous)
        self.fixture(2)
        first = self.feed.read_bytes()
        with patch.dict(os.environ, self.key):
            self.feed.write_bytes(first.replace(b"26.12.1", b"26.12.0"))
            with self.assertRaises(subprocess.CalledProcessError):
                generate(self.root, "26.12.2", local=True)
            self.feed.write_bytes(first)
            prior = self.previous.read_bytes()
            self.previous.write_bytes(prior[:-1] + bytes([prior[-1] ^ 1]))
            with self.assertRaises(subprocess.CalledProcessError):
                generate(self.root, "26.12.2", local=True)
            self.assertEqual(self.feed.read_bytes(), first)
            self.previous.write_bytes(prior)

            old_url = appcast.release_url("26.12.1") + ARCHIVE

            def download(url, dest):
                shutil.copy({FEED: self.feed, old_url: self.previous}[url], dest)

            with patch.object(appcast, "download", side_effect=download):
                generate(self.root, "26.12.2")
            self.assertEqual(self.digest.read_text().strip(), hashlib.sha256(first).hexdigest())
            latest, old = appcast.read_feed(self.feed)
            self.assertEqual(latest.findtext("description"), self.notes)
            self.assertEqual(old.find("enclosure").get("url"), old_url)
            prefix = appcast.release_url("26.12.2")
            self.assertEqual(latest.find("enclosure").get("url"), prefix + ARCHIVE)
            delta = latest.find(SPARKLE + "deltas/enclosure")
            self.assertEqual(delta.get(SPARKLE + "deltaFrom"), "20261201.121212")
            patch_file, = self.root.glob("*.delta")
            self.assertEqual(delta.get("url"), prefix + patch_file.name)
            appcast.verify_archive(patch_file, delta)
            original = patch_file.read_bytes()
            patch_file.write_bytes(original[:-1] + bytes([original[-1] ^ 1]))
            with self.assertRaises(subprocess.CalledProcessError):
                appcast.verify_archive(patch_file, delta)
            patch_file.write_bytes(original)

        before, after = self.root / "before", self.root / "after"
        applied = self.root / "applied.app"
        subprocess.run(["ditto", "-xk", self.previous, before], check=True)
        subprocess.run(["ditto", "-xk", self.archive, after], check=True)
        subprocess.run([SDK / "bin/BinaryDelta", "apply", before / "Lockbook.app",
                        applied, patch_file], check=True)
        subprocess.run(["codesign", "--verify", "--deep", "--strict", applied], check=True)
        subprocess.run(["git", "diff", "--no-index", "--quiet", applied,
                        after / "Lockbook.app"], check=True)

    def test_feed_tracks_latest_but_downloads_are_pinned(self):
        self.assertEqual(UPDATE_SETTINGS["SUFeedURL"],
                         "https://github.com/lockbook/lockbook/releases/latest/download/appcast.xml")
        self.assertEqual(appcast.release_url("26.12.1") + ARCHIVE,
                         "https://github.com/lockbook/lockbook/releases/download/26.12.1/lockbook-macos.app.zip")

    def test_disabled_automatic_updates(self):
        self.assertIs(UPDATE_SETTINGS.get("SUEnableAutomaticChecks"), True)
        self.assertIs(UPDATE_SETTINGS.get("SUAutomaticallyUpdate"), True)
        self.fixture(1, SUAllowsAutomaticUpdates=False)
        with self.assertRaisesRegex(ValueError, "automatic signed updates"):
            generate(self.root, "26.12.1", bootstrap=True)

    def test_older_release_with_new_build_number(self):
        self.fixture(1)
        with patch.dict(os.environ, self.key):
            generate(self.root, "26.12.1", bootstrap=True)
        self.archive.rename(self.previous)
        self.fixture(2, "26.11.30")
        with patch.dict(os.environ, self.key):
            with self.assertRaisesRegex(ValueError, "tag must increase"):
                generate(self.root, "26.11.30", local=True)

    def test_wrong_key_or_tag(self):
        self.fixture(1)
        with self.assertRaisesRegex(ValueError, "release tag"):
            generate(self.root, "26.12.2", bootstrap=True)
        with patch.dict(os.environ, {"SPARKLE_PRIVATE_KEY": "A" * 43 + "="}):
            with self.assertRaisesRegex(ValueError, "Missing signature"):
                generate(self.root, "26.12.1", bootstrap=True)
        self.assertFalse(self.feed.exists())


if __name__ == "__main__":
    unittest.main()
