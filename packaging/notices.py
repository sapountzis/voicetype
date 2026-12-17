"""Collect upstream notices for the native release dependency tree."""
import json
from pathlib import Path
import platform
import subprocess


def cargo(*args):
    return subprocess.check_output(["./cargo.sh", *args, "--locked", "--offline"], text=True)


target = f"{platform.machine()}-unknown-linux-gnu"
metadata = json.loads(cargo("metadata", "--format-version", "1", "--filter-platform", target))
tree = cargo("tree", "--edges", "normal", "--prefix", "none", "--format", "{p}")
dependencies = {tuple(line.split()[:2]) for line in tree.splitlines()}
crates = {
    (p["name"], p["version"]): (Path(p["manifest_path"]).parent, p["license"])
    for p in metadata["packages"]
    if p["source"] and (p["name"], "v" + p["version"]) in dependencies
}

# Some crates only ship their license at the workspace root.
shared = {
    "tonic-prost": "tonic",  # Same MIT-licensed grpc-rust workspace.
    "alloc-stdlib": "alloc-no-stdlib",
    "libappindicator-sys": "libappindicator",
    "dasp_sample": "anyhow",  # Use the standard Apache 2.0 text.
    "selectors": "cssparser",  # Standard MPL 2.0 text.
}
directories = {name: path for (name, _), (path, _) in crates.items()}
print("Rust dependencies\n\nThe following crates are available in source form at the URLs below.")
print("Each retains its upstream license. Voice Type's Commons Clause does not apply to them.")
for (name, version), (path, license_id) in sorted(crates.items()):
    print(f"\n--- {name} {version} ({license_id}) ---")
    print(f"https://crates.io/api/v1/crates/{name}/{version}/download")
    if name in shared:
        path = directories[shared[name]]
    files = sorted(f for f in path.iterdir() if f.name.upper().startswith(
        ("LICENSE", "LICENCE", "COPYING", "COPYRIGHT", "NOTICE", "UNLICENSE")
    ))
    if name == "dasp_sample":
        files = [path / "LICENSE-APACHE"]
    if name in ("dlopen2", "dlopen2_derive"):
        files = [Path("target/packaging/dlopen2-LICENSE")]
    if not files or not license_id:
        raise SystemExit(f"Missing license for {name} {version}")
    for file in files:
        print(file.read_text().strip())
