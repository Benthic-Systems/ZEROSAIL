#!/usr/bin/env python3
"""Repo-specific documentation checks for zero-sail (Python 3, stdlib only).

Run from the repository root, or pass the worktree path as ROOT:

    python3 scripts/check-docs.py
    python scripts/check-docs.py /path/to/worktree
    python scripts/check-docs.py --check-commands --help-text help.txt

Every violation is printed as FILE:LINE: message.  The exit status is 1 when
any blocking violation was found, 0 otherwise (or with --non-blocking).
"""

from __future__ import annotations

import argparse
import fnmatch
import re
import subprocess
import sys
from pathlib import Path

MAX_README_LINES = 150

# Rule 2 patterns.  Run IDs are case-sensitive ("R4c", "R7"), commit hashes are
# 7+ hex chars (in backticks, or bare with a digit such as 69ae8f4), and
# timestamps look like HH:MM:SS.
RUN_ID_RE = re.compile(r"\bR[0-9]+[a-z]?\b")
HEX_TOKEN_RE = re.compile(r"(?<![0-9A-Za-z_])([0-9a-fA-F]{7,})(?![0-9A-Za-z_])")
TIMESTAMP_RE = re.compile(r"\b\d{1,2}:\d{2}:\d{2}(?:\.\d+)?\b")

# Rule 4 patterns: only rank-letter *tokens in rank context* count.  Bare
# single letters ("A", "S") are deliberately ignored to avoid ordinary words.
RANK_HEADING_RE = re.compile(r"^#{1,6}\s+.*\brank\s+scale\b", re.I)
RANK_HEADING_FALLBACK_RE = re.compile(r"^#{1,6}\s+.*\brank\b", re.I)
RANK_DEF_RE = re.compile(
    # "Rank S = ..." / "Rank S: ..." (letter next to the first use)
    r"\b[Rr]ank\s+(EX|S|A|B|C|D)\b\s*(?:=|:|\bmeans\b|\bis\b)"
    # "... the ranks are S, A, ..." (letter after the definition marker)
    r"|\b[Rr]ank\b[^.\n]{0,60}?(?::|=|\bmeans\b|\bis\b)[^.\n]{0,20}?\b(EX|S|A|B|C|D)\b",
    re.I,
)
RANK_EXPLICIT_RE = re.compile(
    r"\b[Rr]ank\s+(EX|S|A|B|C|D)(?:\s*\+\s*(?:EX|S|A|B|C|D))*\b"
)
RANK_LIST_RE = re.compile(
    r"(?<![A-Za-z0-9])(?:EX|S|A|B|C|D)"
    r"(?:\s*[/|]\s*(?:EX|S|A|B|C|D)){2,}(?![A-Za-z0-9])"
)

# Rule 6 patterns.
DOC_HEADING_RE = re.compile(r"^#{1,6}\s+.*\bDocumentation\b.*$", re.I)
MD_LINK_RE = re.compile(r"\[[^\]]*\]\(([^)]+)\)")

# Rule 5 patterns: `cargo run -- X` plus help-text parsers for both clap-style
# "Commands:" blocks and zero-sail's custom "USAGE:" list.
CARGO_RUN_RE = re.compile(r"cargo\s+run\s+--\s+([A-Za-z0-9][A-Za-z0-9_-]*)")
CUSTOM_HELP_RE = re.compile(
    r"^\s*(?:zero-sail(?:\.exe)?|\$)\s+([A-Za-z][A-Za-z0-9_-]*)\b"
)
CLAP_CMD_RE = re.compile(r"^\s{2,}([A-Za-z][A-Za-z0-9_-]*)\s{2,}\S")
COMMANDS_HEADING_RE = re.compile(r"^\s*Commands:\s*$", re.I)
OPTIONS_HEADING_RE = re.compile(r"^\s*(?:Options|Arguments):\s*$", re.I)

# Rule 5b: documented flags must appear in CLI help or as a literal in src/.
FLAG_RE = re.compile(r"--[a-zA-Z][a-zA-Z0-9-]*")

# Subcommands that exit on --help without spawning QEMU, adb or a guest.
# Never call the others on a CI runner.
HELP_ONLY_SUBCOMMANDS = (
    "setup", "checkpoint", "image", "disk", "prep", "update", "play", "gui",
    "memsample", "measure-fps", "watch-boot", "parse-anim", "attribute-pcdump",
)

SKIP_DIRS = {".git", "target", "node_modules", ".venv"}


def relpath(path: Path, root: Path) -> str:
    """Return a POSIX-style path relative to the repository root."""
    try:
        return path.relative_to(root).as_posix()
    except ValueError:
        return path.as_posix()


def read_lines(path: Path) -> list[str]:
    """Read a text file into lines, tolerating BOMs and bad bytes."""
    text = path.read_text(encoding="utf-8", errors="replace")
    lines = text.splitlines()
    if lines and lines[0].startswith("\ufeff"):
        lines[0] = lines[0][1:]
    return lines


def markdown_files(root: Path):
    """Yield every Markdown file under ROOT except build/vendor directories."""
    for path in sorted(root.rglob("*.md")):
        if any(part in SKIP_DIRS for part in path.relative_to(root).parts):
            continue
        yield path


# ---------------------------------------------------------------------------
# Rule 1: README length
# ---------------------------------------------------------------------------
def check_readme_length(root: Path, report) -> None:
    readme = root / "README.md"
    if not readme.is_file():
        report("README.md", 1, "README.md not found")
        return
    count = len(read_lines(readme))
    if count > MAX_README_LINES:
        report(
            "README.md",
            1,
            f"README.md is {count} lines long (limit {MAX_README_LINES})",
        )


# ---------------------------------------------------------------------------
# Rule 2: experiment IDs / commit hashes / timestamps in README.md
# ---------------------------------------------------------------------------
def check_readme_artifacts(root: Path, report) -> None:
    readme = root / "README.md"
    if not readme.is_file():
        return
    name = relpath(readme, root)
    for lineno, line in enumerate(read_lines(readme), 1):
        for match in RUN_ID_RE.finditer(line):
            report(
                name,
                lineno,
                f"experiment-style run ID '{match.group()}' "
                "belongs in docs/experiments/",
            )
        for match in HEX_TOKEN_RE.finditer(line):
            token = match.group(1)
            # An odd number of backticks before the token means it is inside
            # an inline code span.  Backticked hashes always count; bare ones
            # must contain a digit so English words like "acceded" do not.
            in_backticks = line[: match.start(1)].count("`") % 2 == 1
            if not in_backticks and not re.search(r"\d", token):
                continue
            kind = "commit hash in backticks" if in_backticks else "commit hash"
            report(name, lineno, f"{kind} '{token}' belongs in docs/experiments/")
        for match in TIMESTAMP_RE.finditer(line):
            report(
                name,
                lineno,
                f"timestamp '{match.group()}' belongs in docs/experiments/",
            )


# ---------------------------------------------------------------------------
# Rule 3: top-level docs/*.md pages need an H1
# ---------------------------------------------------------------------------
def check_docs_h1(root: Path, report) -> None:
    docs_dir = root / "docs"
    if not docs_dir.is_dir():
        return
    for path in sorted(docs_dir.glob("*.md")):
        lines = read_lines(path)
        i = 0
        # Allow YAML front matter at the very top.
        if lines and lines[0].strip() == "---":
            i = 1
            while i < len(lines) and lines[i].strip() != "---":
                i += 1
            if i < len(lines):
                i += 1
        while i < len(lines) and not lines[i].strip():
            i += 1
        if i >= len(lines) or not lines[i].startswith("# "):
            report(
                relpath(path, root),
                1,
                "missing top-level H1 ('# ' at the start of a line)",
            )


# ---------------------------------------------------------------------------
# Rule 4: rank letters before the Rank scale section / one-line definition
# ---------------------------------------------------------------------------
def rank_mention(line: str):
    """Return the rank-context match on a line, or None."""
    match = RANK_EXPLICIT_RE.search(line) or RANK_LIST_RE.search(line)
    return match


def check_rank_usage(root: Path, report) -> None:
    readme = root / "README.md"
    if not readme.is_file():
        return
    name = relpath(readme, root)
    lines = read_lines(readme)

    heading_line = None
    for lineno, line in enumerate(lines, 1):
        if RANK_HEADING_RE.match(line):
            heading_line = lineno
            break
    if heading_line is None:
        for lineno, line in enumerate(lines, 1):
            if RANK_HEADING_FALLBACK_RE.match(line):
                heading_line = lineno
                break

    # A one-line inline definition next to the first use is also acceptable.
    definition_line = None
    for lineno, line in enumerate(lines, 1):
        if RANK_DEF_RE.search(line):
            definition_line = lineno
            break

    # The Rank scale heading is the primary boundary.  If it is missing, the
    # one-line definition becomes the boundary.  Either way, a line that *is*
    # the inline definition is allowed (definition next to the first use).
    if heading_line is not None:
        boundary = heading_line
        where = f"before the Rank scale heading (line {heading_line})"
    elif definition_line is not None:
        boundary = definition_line
        where = f"before the one-line Rank definition (line {definition_line})"
    else:
        boundary = len(lines) + 1
        where = "before any Rank scale heading or definition"

    for lineno, line in enumerate(lines, 1):
        if lineno >= boundary:
            break
        if lineno == definition_line:
            continue
        match = rank_mention(line)
        if match:
            report(
                name,
                lineno,
                f"rank letter used {where}: '{match.group().strip()}'",
            )


# ---------------------------------------------------------------------------
# Rule 5: cargo run -- <subcommand> must exist in `cargo run -- help`
# ---------------------------------------------------------------------------
def parse_help_subcommands(text: str) -> set[str]:
    """Extract valid subcommands from clap-style or zero-sail-style help."""
    subs: set[str] = set()
    in_commands = False
    for line in text.splitlines():
        if COMMANDS_HEADING_RE.match(line):
            in_commands = True
            continue
        if in_commands:
            if not line.strip():
                continue
            if not line[0].isspace() or OPTIONS_HEADING_RE.match(line):
                in_commands = False
            else:
                match = CLAP_CMD_RE.match(line)
                if match:
                    subs.add(match.group(1))
        # zero-sail's hand-written help lists "  zero-sail <cmd> ..." lines.
        match = CUSTOM_HELP_RE.match(line)
        if match:
            subs.add(match.group(1))
    return subs


def obtain_help_text(args, root: Path) -> str | None:
    """Return captured help text, or None when it cannot be obtained."""
    if args.help_text:
        path = Path(args.help_text)
        if path.is_file():
            try:
                return path.read_text(encoding="utf-8", errors="replace")
            except OSError as exc:
                print(f"note: cannot read --help-text {path}: {exc}", file=sys.stderr)
        else:
            print(f"note: --help-text file not found: {path}", file=sys.stderr)

    # --help-text was absent or unusable: try the real CLI.  Collect every
    # safe help form so the flag check sees subcommand flags too. Only
    # subcommands that short-circuit on --help are called; the others would
    # spawn QEMU/adb on a runner with no guest.
    # Prefer the already-built binary: each `cargo run` re-enters cargo and
    # costs seconds, which makes a CI job with many help forms exceed its
    # time cap. Fall back to `cargo run` when no binary is present.
    exe_name = "zero-sail.exe" if sys.platform == "win32" else "zero-sail"
    exe = root / "target" / "debug" / exe_name
    if exe.is_file():
        commands = [[str(exe), "help"], [str(exe), "--help"], [str(exe), "-h"]]
        commands += [[str(exe), sub, "--help"] for sub in HELP_ONLY_SUBCOMMANDS]
    else:
        commands = [
            ["cargo", "run", "--", "help"],
            ["cargo", "run", "--", "--help"],
            ["cargo", "run", "--help"],
        ]
        commands += [["cargo", "run", "--", sub, "--help"] for sub in HELP_ONLY_SUBCOMMANDS]

    chunks: list[str] = []
    errors = []
    for command in commands:
        try:
            proc = subprocess.run(
                command,
                cwd=str(root),
                capture_output=True,
                text=True,
                timeout=120,
                encoding="utf-8",
                errors="replace",
            )
        except (OSError, subprocess.SubprocessError) as exc:
            errors.append(f"{' '.join(command)}: {exc}")
            continue
        chunks.append((proc.stdout or "") + (proc.stderr or ""))
    if not chunks:
        if errors:
            print(f"note: help lookup failed ({'; '.join(errors)})", file=sys.stderr)
        return None
    return "\n".join(chunks)


def check_commands(root: Path, help_text: str | None, report) -> bool:
    """Rule 5.  Returns True if the rule actually ran."""
    if help_text is None:
        print(
            "note: rule 5 (cargo run subcommands) skipped: neither "
            "--help-text nor a working `cargo run -- help` is available",
            file=sys.stderr,
        )
        return False

    valid = parse_help_subcommands(help_text)
    if not valid:
        print(
            "note: rule 5 (cargo run subcommands) skipped: no subcommands "
            "could be parsed from the supplied help text",
            file=sys.stderr,
        )
        return False

    seen: set[tuple[str, int, str]] = set()
    for path in markdown_files(root):
        name = relpath(path, root)
        lines = read_lines(path)
        in_fence = False
        for lineno, line in enumerate(lines, 1):
            stripped = line.lstrip()
            if stripped.startswith("```") or stripped.startswith("~~~"):
                in_fence = not in_fence
                continue
            # Fenced lines are code; elsewhere inspect inline code spans and
            # the plain line (docs sometimes show commands without backticks).
            segments = [line]
            if not in_fence:
                segments += [m.group(1) for m in re.finditer(r"`([^`]+)`", line)]
            for segment in segments:
                for match in CARGO_RUN_RE.finditer(segment):
                    command = match.group(1)
                    key = (name, lineno, command)
                    if key in seen or command in valid:
                        continue
                    seen.add(key)
                    report(
                        name,
                        lineno,
                        f"unknown cargo run subcommand '{command}' "
                        "(not listed in `cargo run -- help`)",
                    )
    return True


# ---------------------------------------------------------------------------
# Rule 5b: documented flags must exist in CLI help or src/
# ---------------------------------------------------------------------------
def check_flags(root: Path, help_text: str | None, report) -> bool:
    """Fail when a Markdown example documents a flag the CLI does not know."""
    if help_text is None:
        print(
            "note: flag check skipped: neither --help-text nor a working "
            "`cargo run -- help` is available",
            file=sys.stderr,
        )
        return False

    known = set(FLAG_RE.findall(help_text))
    src = root / "src"
    if src.is_dir():
        for source in src.rglob("*.rs"):
            try:
                known.update(FLAG_RE.findall(
                    source.read_text(encoding="utf-8", errors="replace")
                ))
            except OSError:
                continue

    seen: set[tuple[str, int, str]] = set()
    for path in markdown_files(root):
        name = relpath(path, root)
        for lineno, line in enumerate(read_lines(path), 1):
            for segment in line.split("`"):
                if "zero-sail " in segment:
                    excerpt = segment
                elif "cargo run" in segment:
                    parts = re.split(r"(?<!\S)--(?!\S)", segment, maxsplit=1)
                    excerpt = parts[1] if len(parts) > 1 else ""
                else:
                    continue
                for flag in FLAG_RE.findall(excerpt):
                    key = (name, lineno, flag)
                    if key in seen or flag in known:
                        continue
                    seen.add(key)
                    report(
                        name,
                        lineno,
                        f"flag '{flag}' is absent from CLI help and src/",
                    )
    return True


# ---------------------------------------------------------------------------
# Rule 6: every docs/*.md page must be linked from README's Documentation list
# ---------------------------------------------------------------------------
def find_documentation_section(lines: list[str]):
    start = None
    level = 0
    for lineno, line in enumerate(lines, 1):
        heading = re.match(r"^(#{1,6})\s+", line)
        if not heading:
            continue
        if start is None:
            if DOC_HEADING_RE.match(line):
                start, level = lineno, len(heading.group(1))
        elif len(heading.group(1)) <= level:
            return start, lineno - 1
    return (start, len(lines)) if start is not None else (None, None)


def normalize_link(target: str) -> str:
    target = target.strip().split("#", 1)[0].split("?", 1)[0]
    target = re.sub(r"^(\./)+", "", target)
    return target.replace("\\", "/")


def check_docs_links(root: Path, report) -> None:
    readme = root / "README.md"
    docs_dir = root / "docs"
    if not readme.is_file() or not docs_dir.is_dir():
        return

    # The experiments index links to every experiment record with paths that
    # are relative to docs/experiments/ (not the repo root).  Cover the whole
    # tree recursively so nested records (comparators/, translators/) count
    # too; the index itself is exempt.
    experiments_dir = docs_dir / "experiments"
    index = experiments_dir / "README.md"
    if index.is_file():
        exp_links = {
            normalize_link(m.group(1))
            for line in read_lines(index)
            for m in MD_LINK_RE.finditer(line)
        }
        for path in sorted(experiments_dir.rglob("*.md")):
            if path == index:
                continue
            rel_to_index = relpath(path, experiments_dir)
            filename = path.name
            linked = any(
                link == rel_to_index
                or link == filename
                or link.endswith("/" + rel_to_index)
                for link in exp_links
            )
            if not linked:
                report(
                    relpath(index, root),
                    1,
                    f"{relpath(path, root)} is not linked from "
                    "docs/experiments/README.md",
                )

    lines = read_lines(readme)
    start, end = find_documentation_section(lines)
    if start is None:
        report("README.md", 1, "no 'Documentation' section found in README.md")
        return

    links = {
        normalize_link(m.group(1))
        for lineno in range(start, end + 1)
        for m in MD_LINK_RE.finditer(lines[lineno - 1])
    }
    for path in sorted(docs_dir.glob("*.md")):
        rel = relpath(path, root)
        filename = path.name
        linked = any(
            link == rel or link == filename or link.endswith("/" + rel)
            for link in links
        )
        if not linked:
            report(
                "README.md",
                start,
                f"{rel} is not linked from the Documentation list",
            )


# ---------------------------------------------------------------------------
# Rule 7: banned migration phrases in README.md or docs/
# ---------------------------------------------------------------------------
def check_migration_phrases(root: Path, report) -> None:
    targets = [root / "README.md"] + sorted((root / "docs").rglob("*.md"))
    for path in targets:
        if not path.is_file():
            continue
        name = relpath(path, root)
        for lineno, line in enumerate(read_lines(path), 1):
            for phrase in (
                "original line",
                r"lines [0-9]+-[0-9]+",
                "record moved",
                "migrated",
                "formerly",
                "source order",
            ):
                if re.search(phrase, line, re.I):
                    report(name, lineno, f"banned migration phrase '{phrase}'")


# ---------------------------------------------------------------------------
# Rule 8: no links into target/ or gitignored paths
# ---------------------------------------------------------------------------
def _gitignore_patterns(root: Path) -> list[str]:
    patterns: list[str] = []
    gi = root / ".gitignore"
    if gi.is_file():
        for raw in read_lines(gi):
            line = raw.strip()
            if not line or line.startswith("#"):
                continue
            patterns.append(line)
    return patterns


def _git_check_ignore(root: Path, target: str) -> bool | None:
    """Ask git whether TARGET is ignored, evaluated relative to ROOT.

    Returns None when git is unavailable or errors, so callers can fall back to
    literal fnmatch.  --no-index makes tracked paths match too; --quiet means
    exit 0 is "ignored" and exit 1 is "not ignored".
    """
    try:
        proc = subprocess.run(
            ["git", "check-ignore", "--quiet", "--no-index", "--", target],
            cwd=str(root),
            capture_output=True,
            text=True,
            encoding="utf-8",
            errors="replace",
        )
    except (OSError, subprocess.SubprocessError):
        return None
    if proc.returncode == 0:
        return True
    if proc.returncode == 1:
        return False
    return None


def check_gitignored_links(root: Path, report) -> None:
    patterns = _gitignore_patterns(root)
    ignored_cache: dict[str, bool] = {}
    for path in markdown_files(root):
        name = relpath(path, root)
        for lineno, line in enumerate(read_lines(path), 1):
            for match in MD_LINK_RE.finditer(line):
                target = normalize_link(match.group(1))
                if target.startswith("http://") or target.startswith("https://"):
                    continue
                if not target:
                    continue
                if any(part == "target" for part in Path(target).parts):
                    report(name, lineno, f"link points into target/: '{target}'")
                    continue
                ignored = ignored_cache.get(target)
                if ignored is None:
                    # git understands anchored/directory patterns such as
                    # /images/, userdata*/ and *.qcow2.bak; fnmatch on raw
                    # .gitignore lines does not.
                    ignored = _git_check_ignore(root, target)
                    if ignored is None:
                        # No git (or git failed): keep the old literal matching.
                        ignored = any(
                            fnmatch.fnmatch(target, pattern)
                            or fnmatch.fnmatch(target.lstrip("./"), pattern)
                            for pattern in patterns
                        )
                    ignored_cache[target] = ignored
                if ignored:
                    report(
                        name,
                        lineno,
                        f"link points into a gitignored path: '{target}'",
                    )


# ---------------------------------------------------------------------------
# Rule 9: no migration label in a heading anchor
# ---------------------------------------------------------------------------
def check_heading_anchors(root: Path, report) -> None:
    for path in markdown_files(root):
        name = relpath(path, root)
        for lineno, line in enumerate(read_lines(path), 1):
            if not line.lstrip().startswith("#"):
                continue
            if re.search(r"md-[0-9]+-[0-9]+", line):
                report(name, lineno, "heading anchor contains a migration label")


# ---------------------------------------------------------------------------
# Rule 10: no table row inside a list item
# ---------------------------------------------------------------------------
def check_table_in_list(root: Path, report) -> None:
    for path in markdown_files(root):
        name = relpath(path, root)
        lines = read_lines(path)
        for i, line in enumerate(lines):
            if not line.lstrip().startswith("|"):
                continue
            if i > 0 and lines[i - 1].strip() == "":
                # A blank line separates the table from any list item.
                continue
            j = i - 1
            while j >= 0 and not lines[j].strip():
                j -= 1
            if j < 0:
                continue
            if re.match(r"\s*([-*+]|\d+\.)\s", lines[j]):
                report(
                    name,
                    i + 1,
                    "table row inside a list item",
                )


# ---------------------------------------------------------------------------
# Rule 11: at most 3 'Work paused' and 'Next step: TODO' per file
# ---------------------------------------------------------------------------
def check_paused_todo_counts(root: Path, report) -> None:
    for path in markdown_files(root):
        name = relpath(path, root)
        lines = read_lines(path)
        paused = [i for i, line in enumerate(lines, 1) if "Work paused" in line]
        todos = [
            i for i, line in enumerate(lines, 1) if "Next step: TODO" in line
        ]
        if len(paused) > 3:
            report(
                name,
                paused[3],
                f"more than 3 occurrences of 'Work paused' ({len(paused)})",
            )
        if len(todos) > 3:
            report(
                name,
                todos[3],
                f"more than 3 occurrences of 'Next step: TODO' ({len(todos)})",
            )


# ---------------------------------------------------------------------------
# Rule 12: Score/gauge mentions must link to the definition page
# ---------------------------------------------------------------------------
DEFINITION_PAGE = "score-and-gauge.md"
GAUGE_VALUE_RE = re.compile(r"\bgauge\b[^\n]{0,32}?\b\d+\s*%", re.I)


def has_score_or_gauge_value(line: str) -> bool:
    return "Score 45/100" in line or bool(GAUGE_VALUE_RE.search(line))


def check_score_links(root: Path, report) -> None:
    for path in markdown_files(root):
        name = relpath(path, root)
        lines = read_lines(path)
        text = "\n".join(lines)
        if relpath(path, root) == "docs/experiments/" + DEFINITION_PAGE:
            continue
        if not any(has_score_or_gauge_value(line) for line in lines):
            continue
        if DEFINITION_PAGE in text:
            continue
        for lineno, line in enumerate(lines, 1):
            if has_score_or_gauge_value(line):
                report(
                    name,
                    lineno,
                    "score/gauge value without a link to the definition page",
                )
                break


# ---------------------------------------------------------------------------
# CLI
# ---------------------------------------------------------------------------
def build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(
        description="Check zero-sail's repo-specific documentation rules.",
        epilog=(
            "Examples:\n"
            "  python3 scripts/check-docs.py\n"
            "  python3 scripts/check-docs.py /path/to/worktree\n"
            "  python3 scripts/check-docs.py --check-commands "
            "--help-text help.txt\n"
            "  python3 scripts/check-docs.py --non-blocking\n"
        ),
        formatter_class=argparse.RawDescriptionHelpFormatter,
    )
    parser.add_argument(
        "root",
        nargs="?",
        default=".",
        help="repository/worktree root (default: current directory)",
    )
    parser.add_argument(
        "--help-text",
        metavar="FILE",
        help="captured `cargo run -- help` output for rule 5 (CI)",
    )
    parser.add_argument(
        "--check-commands",
        action="store_true",
        help="only run the CLI checks (cargo run subcommands and flags), then exit",
    )
    parser.add_argument(
        "--non-blocking",
        action="store_true",
        help="print violations but still exit 0 (off by default)",
    )
    return parser


def main(argv: list[str] | None = None) -> int:
    args = build_parser().parse_args(argv)
    root = Path(args.root).resolve()
    violations: list[str] = []

    def report(path: str, line: int, message: str) -> None:
        violations.append(f"{path}:{line}: {message}")

    if args.check_commands:
        help_text = obtain_help_text(args, root)
        commands_ran = check_commands(root, help_text, report)
        flags_ran = check_flags(root, help_text, report)
        # --check-commands is an explicit request to validate the CLI docs.
        # If help text cannot be obtained or parsed, the checks did not
        # actually run: fail closed instead of silently passing the gate.
        if not commands_ran or not flags_ran:
            report(
                "(repo)",
                0,
                "--check-commands was requested but CLI help could not be "
                "obtained/parsed; command and flag checks did not run",
            )
    else:
        for check in (
            check_readme_length,
            check_readme_artifacts,
            check_docs_h1,
            check_rank_usage,
            check_migration_phrases,
            check_gitignored_links,
            check_heading_anchors,
            check_table_in_list,
            check_paused_todo_counts,
            check_score_links,
        ):
            try:
                check(root, report)
            except OSError as exc:
                report("(repo)", 0, f"could not run {check.__name__}: {exc}")
        try:
            help_text = obtain_help_text(args, root)
            check_commands(root, help_text, report)
            check_flags(root, help_text, report)
        except OSError as exc:
            report("(repo)", 0, f"could not run CLI checks: {exc}")
        try:
            check_docs_links(root, report)
        except OSError as exc:
            report("README.md", 0, f"could not run check_docs_links: {exc}")

    if violations:
        print("Documentation rule violations:")
        for violation in violations:
            print(f"  {violation}")
        print(f"{len(violations)} violation(s) found.")
        return 0 if args.non_blocking else 1

    print("All documentation checks passed.")
    return 0


if __name__ == "__main__":
    sys.exit(main())
