#!/usr/bin/env python3
"""Checks the skills for coding agents in skills/ against a real graphrt binary.

Every skill directory holds a SKILL.md whose frontmatter `name` is the
directory name, and every relative Markdown link points at a file that exists.

Code blocks are checked through a marker on the line before the block:

  <!-- check: workflow NAME [ARGS...] -->  save as NAME, `graphrt validate NAME ARGS` must pass
  <!-- check: invalid NAME CODE -->        save as NAME, validation must fail with diagnostic CODE
  <!-- check: file PATH -->                save as PATH, for the other blocks to use
  <!-- check: sh -->                       run each command (not on Windows), in order
  <!-- check: skip REASON -->              not checked, the reason is required

Blocks of each Markdown file share one scratch directory, so a `sh` block can
run the workflows and files saved by the blocks of its file. In a `sh` block,
a line `# => TEXT` after a command means its output must contain TEXT. A YAML,
JSON, Python, JavaScript, Rust, TOML or Markdown block without a marker is an
error, so no example goes unchecked by accident.

Every `graphrt ...` line of every shell block, checked or not, must name
subcommands and flags that `graphrt <subcommand> --help` lists.

Usage: python3 scripts/check-agent-skills.py --graphrt PATH [--skills DIR] [--only FILE]
"""

import argparse
import json
import os
import pathlib
import re
import shlex
import subprocess
import sys
import tempfile

ROOT = pathlib.Path(__file__).resolve().parent.parent
MARKER = re.compile(r"^<!--\s*check:\s*(\S+)(.*?)\s*-->\s*$")
FENCE = re.compile(r"^(\s*)(`{3,})\s*([\w+-]*)\s*$")
LINK = re.compile(r"\]\(([^)\s]+)\)")
NAME = re.compile(r"^[a-z0-9]+(-[a-z0-9]+)*$")
MUST_CHECK = {"yaml", "yml", "json", "python", "py", "js", "javascript", "mjs", "ts", "typescript", "rust", "toml", "markdown", "md"}
SHELL = {"sh", "bash", "shell", "console", ""}
COMMAND_TIMEOUT = 120


class Failure(Exception):
    pass


def blocks(path):
    """Yields (line, lang, marker, body) for every fenced block of a Markdown file."""
    lines = path.read_text(encoding="utf-8").splitlines()
    index = 0
    while index < len(lines):
        fence = FENCE.match(lines[index])
        if fence is None:
            index += 1
            continue
        indent, ticks, lang = fence.group(1), fence.group(2), fence.group(3).lower()
        start = index + 1
        marker = None
        previous = index - 1
        while previous >= 0 and not lines[previous].strip():
            previous -= 1
        if previous >= 0 and (found := MARKER.match(lines[previous].strip())) is not None:
            marker = (found.group(1), found.group(2).strip())
        body = []
        index += 1
        while index < len(lines) and lines[index].strip() != ticks:
            line = lines[index]
            body.append(line.removeprefix(indent))
            index += 1
        if index >= len(lines):
            raise Failure(f"{path}:{start}: code block is not closed")
        index += 1
        yield start, lang, marker, "\n".join(body) + "\n"


def frontmatter(path):
    text = path.read_text(encoding="utf-8")
    if not text.startswith("---\n"):
        raise Failure(f"{path}: must start with a `---` frontmatter block")
    end = text.find("\n---\n", 4)
    if end < 0:
        raise Failure(f"{path}: frontmatter is not closed")
    fields = {}
    for line in text[4:end].splitlines():
        if line and not line.startswith(" ") and ":" in line:
            key, value = line.split(":", 1)
            fields[key.strip()] = value.strip()
    return fields


def check_skill(skill):
    manifest = skill / "SKILL.md"
    if not manifest.is_file():
        raise Failure(f"{skill}: no SKILL.md")
    fields = frontmatter(manifest)
    name = fields.get("name", "")
    if name != skill.name or not NAME.match(name) or len(name) > 64:
        raise Failure(f"{manifest}: `name` must be the directory name `{skill.name}` (a-z, 0-9, single hyphens)")
    description = fields.get("description", "")
    if not description or len(description) > 1024:
        raise Failure(f"{manifest}: `description` must be 1 to 1024 characters")
    if len(manifest.read_text(encoding="utf-8").splitlines()) > 500:
        raise Failure(f"{manifest}: keep SKILL.md under 500 lines, move details to references/")
    for path in sorted(skill.rglob("*.md")):
        text = path.read_text(encoding="utf-8")
        for target in LINK.findall(text):
            if re.match(r"^[a-z]+:", target) or target.startswith("#"):
                continue
            if not (path.parent / target.split("#", 1)[0]).exists():
                raise Failure(f"{path}: link `{target}` points at nothing")


class Help:
    """Subcommands and flags of the graphrt binary, read from `--help`."""

    def __init__(self, graphrt):
        self.graphrt = graphrt
        self.cache = {}

    def text(self, path):
        key = tuple(path)
        if key not in self.cache:
            done = subprocess.run([self.graphrt, *path, "--help"], capture_output=True, text=True, check=False, timeout=30)
            self.cache[key] = done.stdout + done.stderr if done.returncode == 0 else None
        return self.cache[key]

    def subcommands(self, path):
        text = self.text(path) or ""
        names, inside = set(), False
        for line in text.splitlines():
            if line.strip().lower().startswith("commands:"):
                inside = True
                continue
            if inside:
                if not line.startswith("  "):
                    inside = False
                    continue
                word = line.split()[0] if line.split() else ""
                names.update(part for part in word.split(",") if part)
        return names

    def lint(self, where, command):
        words = shlex.split(command, comments=True)
        while words and re.match(r"^[A-Z_][A-Z0-9_]*=", words[0]):
            words.pop(0)
        if not words or words[0] != "graphrt":
            return
        stop = ("|", ">", ">>", "&&", "||", ";", "2>&1")
        args = []
        for word in words[1:]:
            if word in stop:
                break
            args.append(word)
        path, after_flag = [], False
        for word in args:
            if word.startswith("-"):
                after_flag = "=" not in word
                continue
            names = self.subcommands(path)
            if word in names:
                path.append(word)
                after_flag = False
                continue
            if after_flag:
                after_flag = False
                continue
            if names:
                raise Failure(f"{where}: `graphrt {' '.join(path)}` has no subcommand `{word}`")
            break
        texts = [self.text(path[:depth]) or "" for depth in range(len(path) + 1)]
        if self.text(path) is None:
            raise Failure(f"{where}: `graphrt {' '.join(path)}` has no --help")
        for word in args:
            if word.startswith("--"):
                flag = word.split("=", 1)[0]
                pattern = re.escape(flag) + r"(?![\w-])"
            elif re.match(r"^-[a-zA-Z]$", word):
                flag = word
                pattern = r"(^|\s)" + re.escape(word) + r"[,\s]"
            else:
                continue
            if not any(re.search(pattern, text) for text in texts):
                raise Failure(f"{where}: `graphrt {' '.join(path)}` has no flag `{flag}`")


def commands(body):
    """Splits a shell block into (command, [expected texts]), joining `\\` continuations."""
    result, current = [], ""
    for line in body.splitlines():
        stripped = line.strip()
        if stripped.startswith("# =>"):
            if not result:
                raise Failure("`# =>` before any command")
            result[-1][1].append(stripped[4:].strip())
            continue
        if not stripped or (stripped.startswith("#") and not current):
            continue
        if stripped.endswith("\\"):
            current += stripped[:-1] + " "
            continue
        result.append((current + stripped, []))
        current = ""
    return result


def run_validate(graphrt, scratch, where, name, args, expect_code=None):
    argv = [graphrt, "validate", name, "--format", "json", *args]
    if "--plugins" not in args:
        argv.append("--no-default-plugins")
    done = subprocess.run(argv, cwd=scratch, capture_output=True, text=True, check=False,
                          timeout=COMMAND_TIMEOUT, env=environment(graphrt, scratch))
    try:
        report = json.loads(done.stdout)
    except json.JSONDecodeError:
        raise Failure(f"{where}: `graphrt validate {name}` printed no report:\n{done.stdout}{done.stderr}")
    codes = [d.get("code") for d in report.get("diagnostics", []) if d.get("severity") == "error"]
    if expect_code is None and (done.returncode != 0 or codes):
        raise Failure(f"{where}: `graphrt validate {name}` failed:\n{json.dumps(report, indent=2)}{done.stderr}")
    if expect_code is not None and expect_code not in codes:
        raise Failure(f"{where}: `graphrt validate {name}` should fail with `{expect_code}`, got {codes}")


def environment(graphrt, scratch):
    env = {key: value for key, value in os.environ.items() if not key.startswith("GRAPHRT_")}
    home = scratch / ".home"
    home.mkdir(exist_ok=True)
    env["HOME"] = str(home)
    env["USERPROFILE"] = str(home)
    env["PATH"] = str(pathlib.Path(graphrt).resolve().parent) + os.pathsep + env.get("PATH", "")
    env["GRAPHRT_TELEMETRY"] = "off"
    env["DO_NOT_TRACK"] = "1"
    return env


def display(path):
    try:
        return path.relative_to(ROOT)
    except ValueError:
        return path


def check_file(path, graphrt, help_, run_shell):
    scratch = pathlib.Path(tempfile.mkdtemp(prefix="skill-"))
    validations, shells = [], []
    for line, lang, marker, body in blocks(path):
        where = f"{display(path)}:{line}"
        if lang in SHELL:
            for command, _ in commands(body):
                help_.lint(where, command)
        if marker is None:
            if lang in MUST_CHECK:
                raise Failure(f"{where}: `{lang}` block needs a `<!-- check: ... -->` marker")
            continue
        kind, rest = marker
        args = shlex.split(rest)
        if kind in ("workflow", "invalid", "file"):
            if not args:
                raise Failure(f"{where}: `check: {kind}` needs a file name")
            target = scratch / args[0]
            if target.exists():
                raise Failure(f"{where}: `{args[0]}` is saved twice in this file")
            target.parent.mkdir(parents=True, exist_ok=True)
            target.write_text(body, encoding="utf-8")
            if kind == "workflow":
                validations.append((where, args[0], args[1:], None))
            elif kind == "invalid":
                if len(args) != 2:
                    raise Failure(f"{where}: `check: invalid NAME CODE`")
                validations.append((where, args[0], [], args[1]))
        elif kind == "sh":
            if lang not in SHELL:
                raise Failure(f"{where}: `check: sh` on a `{lang}` block")
            shells.append((where, body))
        elif kind == "skip":
            if not args:
                raise Failure(f"{where}: `check: skip` needs a reason")
        else:
            raise Failure(f"{where}: unknown marker `check: {kind}`")
    for where, name, args, code in validations:
        run_validate(graphrt, scratch, where, name, args, code)
    if not run_shell:
        return len(validations), 0
    ran = 0
    for where, body in shells:
        for command, expected in commands(body):
            done = subprocess.run(["sh", "-c", command], cwd=scratch, capture_output=True, text=True, check=False,
                                  timeout=COMMAND_TIMEOUT, env=environment(graphrt, scratch))
            output = done.stdout + done.stderr
            if done.returncode != 0:
                raise Failure(f"{where}: `{command}` exited with {done.returncode}:\n{output}")
            for text in expected:
                if text not in output:
                    raise Failure(f"{where}: output of `{command}` does not contain `{text}`:\n{output}")
            ran += 1
    return len(validations), ran


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--graphrt", required=True)
    parser.add_argument("--skills", default=str(ROOT / "skills"))
    parser.add_argument("--only", action="append", default=[])
    options = parser.parse_args()
    graphrt = str(pathlib.Path(options.graphrt).resolve())
    skills = pathlib.Path(options.skills).resolve()
    help_ = Help(graphrt)
    run_shell = os.name != "nt"
    try:
        found = [entry for entry in sorted(skills.iterdir()) if entry.is_dir()]
        if not found:
            raise Failure(f"{skills}: no skills")
        for skill in found:
            check_skill(skill)
        validated = ran = 0
        for path in sorted(skills.rglob("*.md")):
            if options.only and not any(str(path).endswith(only) for only in options.only):
                continue
            counts = check_file(path, graphrt, help_, run_shell)
            validated += counts[0]
            ran += counts[1]
    except (Failure, subprocess.TimeoutExpired) as error:
        sys.exit(f"check-agent-skills: {error}")
    shell_note = f"{ran} command(s) run" if run_shell else "commands not run on Windows"
    print(f"check-agent-skills: {len(found)} skill(s), {validated} workflow(s) validated, {shell_note}")


if __name__ == "__main__":
    main()
