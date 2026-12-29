"""Prints the licenses of all libraries inside the programs, which has to come with every copy."""

import json
import pathlib
import subprocess

packages = {}
for target in ("x86_64-unknown-linux-gnu", "x86_64-pc-windows-gnu"):
    command = ["cargo", "metadata", "--locked", "--format-version=1", "--filter-platform", target]
    for package in json.loads(subprocess.check_output(command))["packages"]:
        if package["source"]:
            packages[package["name"], package["version"]] = package

texts = {}
print("# Libraries\n")
for (name, version), package in sorted(packages.items()):
    print(f"{name} {version}: {package['license'] or 'see below'} ({package['repository'] or 'crates.io'})")
    # Subfolders too, because C libraries come inside their crates.
    for file in sorted(pathlib.Path(package["manifest_path"]).parent.rglob("*")):
        if file.is_file() and file.name.upper().startswith(("LICENSE", "LICENCE", "COPYING", "NOTICE", "COPYRIGHT")):
            text = file.read_text(errors="replace").strip()
            texts.setdefault(" ".join(text.split()), (text, []))[1].append(f"{name} {version}")

for text, users in texts.values():
    print(f"\n{'=' * 80}\n{', '.join(dict.fromkeys(users))}\n{'-' * 80}\n{text}")
