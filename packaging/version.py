"""Prepare the release version in a clean checkout and print its tag."""
import argparse
import json
from pathlib import Path
import re
import tomllib

parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument("bump", choices=["check", "initial", "patch", "minor", "major"])
bump = parser.parse_args().bump

manifest = Path("Cargo.toml")
lock = Path("Cargo.lock")
tauri = Path("tauri.conf.json")
package = tomllib.loads(manifest.read_text())["package"]
old = package["version"]
if not re.fullmatch(r"[0-9]+\.[0-9]+\.[0-9]+", old):
    raise SystemExit(f"Expected a stable version, found {old}")

major, minor, patch = map(int, old.split("."))
new = {
    "major": f"{major + 1}.0.0",
    "minor": f"{major}.{minor + 1}.0",
    "patch": f"{major}.{minor}.{patch + 1}",
}.get(bump, old)

edits = {}
for path, prefix in [
    (manifest, f'[package]\nname = "{package["name"]}"\nversion = '),
    (lock, f'[[package]]\nname = "{package["name"]}"\nversion = '),
    (tauri, '  "version": '),
]:
    text = path.read_text()
    target = f'{prefix}"{old}"'
    if text.count(target) != 1:
        raise SystemExit(f"Expected exactly one package version {old} in {path}")
    edits[path] = text.replace(target, f'{prefix}"{new}"')

if json.loads(edits[tauri])["version"] != new:
    raise SystemExit("Unexpected Tauri version")
if new != old:
    for path, text in edits.items():
        path.write_text(text)
print(f"v{new}")
