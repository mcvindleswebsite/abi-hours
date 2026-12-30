"""Collects the licences of everything the app contains into THIRD_PARTY.txt."""

import json
import re
import subprocess
from pathlib import Path

root = Path(__file__).parent.parent
core = root / "core"
target = "aarch64-apple-ios"

used = set(
    subprocess.run(
        ["cargo", "tree", "--target", target, "-e", "normal", "--prefix", "none", "--format", "{p}"],
        cwd=core, check=True, capture_output=True, text=True,
    ).stdout.split("\n")
)
used = {tuple(line.split()[:2]) for line in used if line.strip()}
metadata = json.loads(
    subprocess.run(["cargo", "metadata", "--format-version", "1", "--filter-platform", target],
                   cwd=core, check=True, capture_output=True, text=True).stdout
)

texts: dict[str, list[str]] = {}
missing = []
for package in sorted(metadata["packages"], key=lambda p: p["name"]):
    name = f"{package['name']} {package['version']}"
    if (package["name"], "v" + package["version"]) not in used or package["name"] == "loadin_core":
        continue
    folder = Path(package["manifest_path"]).parent
    files = [f for f in sorted(folder.iterdir()) if f.is_file() and re.match(r"(?i)(un)?licen[cs]e|copying", f.name)]
    # Where there's a choice, MIT.
    files = [f for f in files if "MIT" in f.name.upper()] or [f for f in files if "APACHE" not in f.name.upper()] or files
    label = f"{name} ({package['license'] or 'see below'})"
    if not files:
        missing.append(f"{label}, {', '.join(package['authors']) or package['repository']}")
        continue
    text = "\n\n".join(f.read_text(errors="replace").strip() for f in files[:2])
    texts.setdefault(text, []).append(label)

IDEVICE = (core / "src/pair/LICENSE-idevice").read_text().strip()
RUSTUNES = (core / "tests/LICENSE-rustunes").read_text().strip()

parts = [
    "Load In is built with the work of others. Thank you.",
    "Pairing on the iPhone itself is adapted from idevice, and what iOS writes to its music library "
    "when a computer syncs a song was worked out by the rustunes project. ByeTunes showed that all of "
    "this can be done on the phone.",
    f"idevice\n\n{IDEVICE}",
    f"rustunes\n\n{RUSTUNES}",
    "SQLite is in the public domain.",
]
for text, names in sorted(texts.items(), key=lambda item: item[1][0].lower()):
    parts.append(", ".join(names) + "\n\n" + text)
if missing:
    parts.append("These come without a licence text of their own:\n\n" + "\n".join(missing))
line = "\n\n" + "-" * 40 + "\n\n"
(root / "THIRD_PARTY.txt").write_text(line.join(parts) + "\n")
print(len(texts), "texts,", len(missing), "without")
