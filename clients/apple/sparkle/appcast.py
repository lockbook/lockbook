"""Sign a direct Mac release and generate its Sparkle feed and delta."""
import argparse
from collections import Counter
import hashlib
import os
from pathlib import Path
import plistlib
import re
import subprocess
import tempfile
from xml.etree import ElementTree as ET
import zipfile

from prepare import FEED, SDK, UPDATE_SETTINGS

ARCHIVE = "lockbook-macos.app.zip"
RELEASES = "https://github.com/lockbook/lockbook/releases/download"
SPARKLE = "{http://www.andymatuschak.org/xml-namespaces/sparkle}"
ET.register_namespace("sparkle", SPARKLE[1:-1])


def sparkle(tool, *args):
    env = os.environ.copy()
    key = env.pop("SPARKLE_PRIVATE_KEY", "").strip()
    if not key:
        raise ValueError("SPARKLE_PRIVATE_KEY is required")
    subprocess.run([SDK / "bin" / tool, "--ed-key-file", "-", *args],
                   check=True, env=env, input=key.encode())


def download(url, dest):
    subprocess.run(["/usr/bin/curl", "-q", "-fsSL", "--proto", "=https", "--retry", "3",
                    "-o", dest, url], env={}, check=True)


def verify_archive(path, enclosure):
    # generate_appcast may exit successfully with no signature if the keys differ.
    signature = enclosure.get(SPARKLE + "edSignature")
    if not signature or enclosure.get("length") != str(path.stat().st_size):
        raise ValueError(f"Missing signature or incorrect size for {path.name}")
    sparkle("sign_update", "--verify", path, signature)


def release_url(tag):
    if not re.fullmatch(r"[0-9]+\.[0-9]+\.[0-9]+", tag):
        raise ValueError(f"Invalid release tag {tag!r}")
    return f"{RELEASES}/{tag}/"


def build(version):
    if not re.fullmatch(r"[0-9]+\.[0-9]+", version):
        raise ValueError(f"Invalid Lockbook build number {version!r}")
    return tuple(map(int, version.split(".")))


def read_feed(path):
    sparkle("sign_update", "--verify", path)
    channel = ET.parse(path).find("channel")
    items = channel.findall("item")
    if channel.findtext(SPARKLE + "bundleIdentifier") != "app.lockbook" or not items:
        raise ValueError("Expected a signed Lockbook appcast with at least one release")
    return sorted(items, key=lambda i: build(i.findtext(SPARKLE + "version")), reverse=True)


def previous_release(directory, stage, current, tag, local):
    # Reusing appcast.xml in generate_appcast would rewrite older URLs to
    # point at this tag and our temporary previous-*.zip filenames.
    feed = directory / "appcast.xml" if local else stage / "previous.xml"
    if not local:
        download(FEED, feed)
    items = read_feed(feed)
    latest = items[0]
    prior = latest.findtext(SPARKLE + "version")
    if current <= build(prior):
        raise ValueError("Build number must increase")

    enclosure = latest.find("enclosure")
    prior_tag = latest.findtext(SPARKLE + "shortVersionString")
    url = release_url(prior_tag) + ARCHIVE
    if tuple(map(int, tag.split("."))) <= tuple(map(int, prior_tag.split("."))):
        raise ValueError("Release tag must increase")
    if enclosure.get("url") != url:
        raise ValueError("Unexpected prior release URL")
    archive = stage / f"previous-{prior}.zip"
    if local:
        os.link(directory / archive.name, archive)
    else:
        download(url, archive)
    verify_archive(archive, enclosure)
    return items, hashlib.sha256(feed.read_bytes()).hexdigest()


def generate(directory, tag, bootstrap=False, local=False):
    prefix = release_url(tag)
    with zipfile.ZipFile(directory / ARCHIVE) as archive:
        info = plistlib.loads(archive.read("Lockbook.app/Contents/Info.plist"))
    if info["CFBundleIdentifier"] != "app.lockbook" or info["CFBundleShortVersionString"] != tag:
        raise ValueError("Archive does not match the Lockbook release tag")
    if (not info.get("SUPublicEDKey") or not info.get("SUAllowsAutomaticUpdates", True)
            or any(info.get(k) != v for k, v in UPDATE_SETTINGS.items())):
        raise ValueError("Expected a direct Lockbook build with automatic signed updates enabled")

    version = info["CFBundleVersion"]
    current = build(version)
    feed = directory / "appcast.xml"
    if bootstrap and feed.exists():
        raise ValueError("Cannot bootstrap over an existing appcast")
    with tempfile.TemporaryDirectory(dir=directory) as tmp:
        stage = Path(tmp)
        previous, digest = [], "0"
        if not bootstrap:
            previous, digest = previous_release(directory, stage, current, tag, local)
        os.link(directory / ARCHIVE, stage / ARCHIVE)
        sparkle("generate_appcast", "--versions", version, "--download-url-prefix", prefix, stage)
        output = stage / feed.name
        tree = ET.parse(output)
        channel = tree.find("channel")
        item, = channel.findall("item")
        if (item.findtext(SPARKLE + "version") != version
                or item.findtext(SPARKLE + "shortVersionString") != tag
                or item.find("enclosure").get("url") != prefix + ARCHIVE):
            raise ValueError("Generated feed does not match this release")
        verify_archive(stage / ARCHIVE, item.find("enclosure"))
        deltas = []
        for enclosure in item.findall(SPARKLE + "deltas/enclosure"):
            filename = Path(enclosure.get("url")).name
            if not filename.endswith(".delta") or enclosure.get("url") != prefix + filename:
                raise ValueError("Unexpected delta URL")
            if not previous or enclosure.get(SPARKLE + "deltaFrom") != previous[0].findtext(SPARKLE + "version"):
                raise ValueError("Unexpected delta source")
            verify_archive(stage / filename, enclosure)
            deltas.append(stage / filename)

        notes = ET.SubElement(item, "description", {SPARKLE + "format": "plain-text"})
        notes.text = (directory / "notes.txt").read_text(encoding="utf-8")
        # Match Sparkle's default of three releases per platform requirement.
        counts = Counter()
        for entry in [item, *previous]:
            group = (entry.findtext(SPARKLE + "minimumSystemVersion"),
                     entry.findtext(SPARKLE + "hardwareRequirements"))
            counts[group] += 1
            if entry is not item and counts[group] <= 3:
                channel.append(entry)

        ET.indent(tree)
        tree.write(output, encoding="utf-8", xml_declaration=True)
        sparkle("sign_update", output)
        read_feed(output)
        for delta in deltas:
            delta.replace(directory / delta.name)
        (directory / "previous.sha256").write_text(digest + "\n", encoding="ascii")
        output.replace(feed)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("directory", type=Path)
    parser.add_argument("tag")
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--bootstrap", action="store_true", help="First release only, no previous feed")
    mode.add_argument("--local", action="store_true", help="Read appcast.xml and previous-<build>.zip locally")
    generate(**vars(parser.parse_args()))
