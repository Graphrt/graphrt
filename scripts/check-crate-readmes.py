#!/usr/bin/env python3
"""Every crate of the workspace says whether its Rust API is stable (docs/stability.md).

The Rust API of `graphrt-core`, `graphrt-llm`, `graphrt-plugin-sdk` and `graphrt-bundle` is
stable from 1.0 (checked by `cargo semver-checks` in the release workflow). `graphrt-cli` is the
`graphrt` binary: its commands are stable, its library API is not. Every other crate starts its
README with the **Internal** banner, and the five public ones do not.

    scripts/check-crate-readmes.py
"""
import re
import sys
import tomllib
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent

# Keep in step with docs/stability.md and the `semver` job of .github/workflows/release.yml.
STABLE_RUST_API = {"graphrt-core", "graphrt-llm", "graphrt-plugin-sdk", "graphrt-bundle"}
BINARY_ONLY = {"graphrt-cli"}  # the binary is stable, the library is internal


def members() -> list[str]:
    workspace = tomllib.loads((ROOT / "Cargo.toml").read_text())["workspace"]["members"]
    return sorted(Path(member).name for member in workspace)


def main() -> int:
    errors: list[str] = []
    for name in members():
        readme = ROOT / "crates" / name / "README.md"
        if not readme.is_file():
            errors.append(f"{name}: no README.md")
            continue
        head = "\n".join(readme.read_text().splitlines()[:8])
        banner = re.search(r"^> \*\*Internal\.\*\*", head, re.MULTILINE) is not None
        if name in BINARY_ONLY:
            if "library API" not in head:
                errors.append(f"{name}: the README must say that its library API is internal")
        elif name in STABLE_RUST_API:
            if banner:
                errors.append(f"{name}: has a stable Rust API, its README must not say Internal")
        elif not banner:
            errors.append(f"{name}: the README must start with the `> **Internal.**` banner (docs/stability.md#rust-crates)")
    stability = (ROOT / "docs" / "stability.md").read_text()
    for name in sorted(STABLE_RUST_API | BINARY_ONLY):
        if f"`{name}`" not in stability:
            errors.append(f"{name}: not named in docs/stability.md")
    for name in members():
        if name not in STABLE_RUST_API | BINARY_ONLY and f"`{name}`" not in stability:
            errors.append(f"{name}: Internal, but docs/stability.md does not say why (table under Rust crates)")
    release = (ROOT / ".github" / "workflows" / "release.yml").read_text()
    for name in sorted(STABLE_RUST_API):
        if f"-p {name}" not in release:
            errors.append(f"{name}: not checked by cargo semver-checks in release.yml")
    if "-p graphrt-ffi" not in release:
        errors.append("graphrt-ffi: the mobile SDK's Rust side is not checked by cargo semver-checks in release.yml")
    for error in errors:
        print(error, file=sys.stderr)
    return 1 if errors else 0


if __name__ == "__main__":
    sys.exit(main())
