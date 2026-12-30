#!/usr/bin/env python3
"""Prints the licence texts of everything that is linked into Bicuspid."""

import json
import pathlib
import subprocess
import sys

target = sys.argv[1]
metadata = json.loads(
    subprocess.check_output(
        ["cargo", "metadata", "--locked", "--format-version", "1", "--filter-platform", target]
    )
)
packages = {package["id"]: package for package in metadata["packages"]}
nodes = {node["id"]: node for node in metadata["resolve"]["nodes"]}
ours = set(metadata["workspace_members"])
todo, linked = list(ours), set()
while todo:
    package = todo.pop()
    if package in linked:
        continue
    linked.add(package)
    for dependency in nodes[package]["deps"]:
        # Build and test dependencies do not end up in the program.
        if any(kind["kind"] is None for kind in dependency["dep_kinds"]):
            todo.append(dependency["pkg"])

print("Bicuspid に含まれるソフトウェアのライセンス")
texts = {}
for identifier in sorted(linked - ours, key=lambda one: packages[one]["name"]):
    package = packages[identifier]
    print(f"\n{package['name']} {package['version']}: {package['license'] or package['license_file']}")
    folder = pathlib.Path(package["manifest_path"]).parent
    for file in sorted(folder.iterdir()):
        name = file.name.upper()
        if file.is_file() and name.startswith(("LICENSE", "LICENCE", "COPYING", "NOTICE", "COPYRIGHT")):
            text = file.read_text(errors="replace").strip()
            number = texts.setdefault(text, len(texts) + 1)
            print(f"  [{number}] {file.name}")
for text, number in texts.items():
    print(f"\n{'=' * 78}\n[{number}]\n\n{text}")
