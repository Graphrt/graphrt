#!/usr/bin/env python3
"""Keeps agent-plugin/skills equal to skills/graphrt*.

The coding agent plugin (agent-plugin/) is a self-contained folder, because the plugin directories of Claude and
Codex take a plugin folder and nothing outside it (a symlink to skills/ is not followed). So it holds a copy of the
skills. This script writes the copy; `--check` fails when the copy differs from what it would write.

The copy differs from the source in one way: the directories of some agents refuse a file called AGENTS.md inside
a plugin, so skills/graphrt/assets/AGENTS.md becomes assets/agents-template.md, and the SKILL.md that names it
names the new file.

  python3 scripts/sync-agent-plugin.py          # write agent-plugin/skills
  python3 scripts/sync-agent-plugin.py --check  # CI: fail if it is out of date, or the versions differ
"""
import json
import shutil
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
SRC = ROOT / "skills"
DST = ROOT / "agent-plugin" / "skills"
RENAMES = {"graphrt/assets/AGENTS.md": "graphrt/assets/agents-template.md"}
TEXT_REPLACE = [("assets/AGENTS.md", "assets/agents-template.md")]
MANIFESTS = [
    ROOT / "agent-plugin" / ".claude-plugin" / "plugin.json",
    ROOT / "agent-plugin" / ".codex-plugin" / "plugin.json",
]


def expected() -> dict[str, bytes]:
    files: dict[str, bytes] = {}
    for skill in sorted(p for p in SRC.iterdir() if p.is_dir() and p.name.startswith("graphrt")):
        for path in sorted(p for p in skill.rglob("*") if p.is_file()):
            rel = path.relative_to(SRC).as_posix()
            data = path.read_bytes()
            if path.suffix == ".md":
                text = data.decode("utf-8")
                for old, new in TEXT_REPLACE:
                    text = text.replace(old, new)
                data = text.encode("utf-8")
            files[RENAMES.get(rel, rel)] = data
    return files


def actual() -> dict[str, bytes]:
    return {
        p.relative_to(DST).as_posix(): p.read_bytes()
        for p in sorted(DST.rglob("*"))
        if p.is_file()
    } if DST.exists() else {}


def main() -> int:
    want = expected()
    if "--check" not in sys.argv:
        if DST.exists():
            shutil.rmtree(DST)
        for rel, data in want.items():
            out = DST / rel
            out.parent.mkdir(parents=True, exist_ok=True)
            out.write_bytes(data)
        print(f"wrote {len(want)} files to {DST.relative_to(ROOT)}")
        return 0
    have = actual()
    problems = [f"missing or different: {rel}" for rel in want if have.get(rel) != want[rel]]
    problems += [f"not in skills/: {rel}" for rel in have if rel not in want]
    versions = {json.loads(m.read_text())["version"] for m in MANIFESTS}
    if len(versions) != 1:
        problems.append(f"plugin.json versions differ: {sorted(versions)}")
    if problems:
        print("agent-plugin/skills is out of date; run: python3 scripts/sync-agent-plugin.py", file=sys.stderr)
        print("\n".join(problems), file=sys.stderr)
        return 1
    print(f"agent-plugin/skills matches skills/ ({len(want)} files)")
    return 0


if __name__ == "__main__":
    sys.exit(main())
