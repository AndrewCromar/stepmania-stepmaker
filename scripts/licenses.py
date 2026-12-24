"""Print the licenses of every library built into the programs."""
import json
import subprocess
import sys
from pathlib import Path


def cargo(*args):
    return subprocess.run(["cargo", *args], check=True, capture_output=True, encoding="utf-8").stdout


sys.stdout.reconfigure(encoding="utf-8")
used = {
    tuple(line.split()[:2])
    for line in cargo("tree", "--workspace", "--locked", "-e", "normal", "--prefix", "none").splitlines()
    if line.strip()
}
for package in json.loads(cargo("metadata", "--locked", "--format-version", "1"))["packages"]:
    if package["source"] is None or (package["name"], "v" + package["version"]) not in used:
        continue
    print("=" * 78)
    print(f"{package['name']} {package['version']} ({package['license'] or 'see below'})")
    print(package["repository"] or "")
    folder = Path(package["manifest_path"]).parent
    files = {f for word in ("LICEN[SC]E*", "COPYING*", "NOTICE*", "OFL*", "UFL*") for f in folder.rglob(word)}
    for file in sorted(f for f in files if f.is_file() and f.suffix != ".rs"):
        print(f"\n--- {file.relative_to(folder).as_posix()}\n")
        print(file.read_text(encoding="utf-8", errors="replace").strip())
    print()
