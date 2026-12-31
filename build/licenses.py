#!/usr/bin/env python3
"""Writes the licenses of every library that is part of the program to one text file.

Usage: licenses.py [file] [target]
"""
import json, pathlib, subprocess, sys

TARGET = sys.argv[2] if len(sys.argv) > 2 else "x86_64-pc-windows-msvc"
out = pathlib.Path(sys.argv[1] if len(sys.argv) > 1 else "dist/THIRD-PARTY-LICENSES.txt")
cargo = lambda *a: subprocess.run(["cargo", *a], check=True, capture_output=True, encoding="utf-8").stdout

tree = cargo("tree", "--locked", "-p", "rustgate", "--target", TARGET, "-e", "normal", "--prefix", "none", "-f", "{p}")
# The helpers for direct copies are packed into it, for both systems.
for target in ("x86_64-pc-windows-msvc", "x86_64-unknown-linux-musl"):
    tree += cargo("tree", "--locked", "-p", "rustgate-courier", "--features", "rustgate-courier/engine", "--target", target, "-e", "normal", "--prefix", "none", "-f", "{p}")
used = {tuple(line.split()[:2]) for line in tree.splitlines() if line.strip()}
meta = json.loads(cargo("metadata", "--locked", "--format-version", "1", "--features", "rustgate-courier/engine"))
texts, listed, missing = {}, [], []
for p in sorted(meta["packages"], key=lambda p: (p["name"], p["version"])):
    if p["source"] is None or (p["name"], "v" + p["version"]) not in used:
        continue
    name = f'{p["name"]} {p["version"]}'
    listed.append(f'{name}: {p["license"] or "see below"}  {p["repository"] or ""}'.rstrip())
    root = pathlib.Path(p["manifest_path"]).parent
    found = [f for f in sorted(root.rglob("*")) if f.is_file() and f.name.upper().startswith(("LICEN", "COPYING", "NOTICE", "UNLICENSE", "OFL", "UFL")) and f.suffix.lower() not in (".rs", ".py", ".html", ".json", ".toml")]
    if not found:
        missing.append(name)
    for f in found:
        text = "\n".join(l.rstrip() for l in f.read_text("utf-8", "replace").strip().splitlines())
        texts.setdefault(text, []).append(name)

for f in sorted(pathlib.Path(__file__).parent.parent.glob("crates/app/res/fonts/*.txt")):
    texts.setdefault(f.read_text("utf-8").strip(), []).append("Font " + f.stem.rsplit("-", 1)[0])

rule = "\n\n" + "=" * 80 + "\n"
parts = ["RustGate contains these libraries. Their license texts follow.\n\n" + "\n".join(listed)]
if missing:
    parts.append("These come without a license file. The license named above applies: " + ", ".join(missing))
parts += [", ".join(dict.fromkeys(names)) + "\n\n" + text for text, names in texts.items()]
out.parent.mkdir(parents=True, exist_ok=True)
out.write_text(rule.join(parts) + "\n", "utf-8", newline="\n")
print(f"{out}: {len(listed)} libraries, {len(texts)} texts, {len(missing)} without a file")
