#!/usr/bin/env python3
"""Pre-publish privacy and leak checks for the ZEROSAIL landing page.

Stdlib only, offline, no browser, no network. Run from any directory:

    python -B scan_public.py [TARGET_DIR] [--json] [--strict] [--allow-local]

TARGET_DIR defaults to the directory containing this script.

Modes and exit codes:
  default       Public mode. Fails (exit 1) on Windows paths, local user paths,
                private network/dev markers, secrets, external resources and
                dev files. Copy/style and personal findings are info only.
  --strict      Fails on any finding in any category (adds copy/style and
                personal data). CSS em dash hits stay info (comment context).
  --allow-local Local site mode. Windows paths, local user paths, private
                markers and dev files are downgraded to info (expected in the
                local site, must be excluded from a public build). Fails only
                on secrets and external resource references.

Absolute http(s) URLs are allowed only in <link rel="canonical">, in social
card meta tags (og:url, og:image, twitter:image), and in a plain anchor that
points to the project repository itself (https://github.com/Benthic-Systems/ZEROSAIL)
or to the Benthic Systems organization (https://github.com/Benthic-Systems) for
the footer endorsement; canonical and social tags are injected by the public
build. Other external anchors, scripts, stylesheets, images and CSS url() or
@import references are still flagged.

--json prints a machine readable report instead of the text report.
"""

import argparse
import bisect
import html as html_mod
import json
import os
import re
import sys
from pathlib import Path

MAX_FILE_BYTES = 2 * 1024 * 1024
MAX_SNIPPET = 160
MAX_PER_CATEGORY = 40
EM_DASH = "\u2014"

TEXT_EXTS = frozenset((
    ".html", ".css", ".js", ".json", ".md", ".txt",
    ".py", ".svg", ".xml", ".yml", ".yaml", ".toml", ".ini",
))
SKIP_DIRS = frozenset((".git", "__pycache__", "node_modules", ".venv", "venv"))

CATEGORIES = (
    "win_path", "local_user", "private_net", "secrets",
    "personal", "external", "copy_rules", "dev_files",
)
CATEGORY_HELP = {
    "win_path": "Windows drive paths (expected locally, must be zero in public build)",
    "local_user": "Local user/profile hints (Users, /home, USERPROFILE, Temp)",
    "private_net": "Private network or dev-only markers (loopback, LAN, file://, QEMU/ADB, private roots)",
    "secrets": "Secrets and tokens (high signal patterns only)",
    "personal": "Emails, phone numbers, stray handles",
    "external": "External resource references in HTML/CSS/JS",
    "copy_rules": "Public copy/style rules (em dash, flight words, off-brand, h3 misuse)",
    "dev_files": "Dev files present in the target (expected locally, exclude from public build)",
}
PUBLIC_BLOCK = frozenset((
    "win_path", "local_user", "private_net", "secrets", "external", "dev_files",
))
LOCAL_BLOCK = frozenset(("secrets", "external"))

WIN_PATH_RE = re.compile(r"\b[A-Za-z]:[\\/][^\s\"'<>]+")

LOCAL_USER_RES = (
    re.compile(r"\b[A-Za-z]:[\\/]Users[\\/][^\\/\s\"'<>]+", re.I),
    re.compile(r"/home/[A-Za-z0-9._-]+"),
    re.compile(r"%USERPROFILE%|%APPDATA%|%TEMP%|%TMP%", re.I),
    re.compile(r"\.local[\\/]share[\\/][A-Za-z0-9._-]+", re.I),
    re.compile(r"[A-Za-z]:[\\/][^\\/\s\"'<>]*[\\/]Temp[\\/][^\\/\s\"'<>]+", re.I),
    re.compile(r"/tmp/[A-Za-z0-9._-]+"),
)

PRIVATE_RES = (
    re.compile(r"\blocalhost\b", re.I),
    re.compile(r"\b127(?:\.\d{1,3}){3}\b"),
    re.compile(r"\b192\.168\.\d{1,3}\.\d{1,3}\b"),
    re.compile(r"\b10\.\d{1,3}\.\d{1,3}\.\d{1,3}\b"),
    re.compile(r"file://[^\s\"'<>]*", re.I),
    re.compile(r"\bzero-sail\b", re.I),
    re.compile(r"\b8766\b"),
    re.compile(r"\b[A-Za-z]:[\\/][^\s\"'<>]*\b(?:qmp|qemu|adb)\b[^\s\"'<>]*", re.I),
    re.compile(r"\b(?:qmp|qemu|adb)[\\/](?:[A-Za-z0-9._-]+[\\/])+[A-Za-z0-9._-]+", re.I),
    re.compile(r"(?:qmp|adb)[-._]?[A-Za-z0-9_-]*\.sock", re.I),
    re.compile(r"qmp[._-]?sock", re.I),
    re.compile(r"-qmp\b", re.I),
    re.compile(r"\badb\b\s+(?:shell|devices|pull|push|install|connect)\b", re.I),
)

SECRET_RES = (
    ("github token", re.compile(r"\bghp_[A-Za-z0-9]{20,}\b")),
    ("github fine-grained token", re.compile(r"\bgithub_pat_[A-Za-z0-9_]{20,}\b")),
    ("aws access key", re.compile(r"\bAKIA[0-9A-Z]{16}\b")),
    ("private key block", re.compile(r"-----BEGIN (?:RSA |EC |DSA |OPENSSH |ENCRYPTED )?PRIVATE KEY-----")),
    ("api_key value", re.compile(r"\b(?:api[_-]?key|apikey)\s*[:=]\s*[\"']?[A-Za-z0-9_\-]{16,}", re.I)),
    ("token assignment", re.compile(r"\b(?:access[_-]?token|auth[_-]?token|bearer[_-]?token|token)\s*[:=]\s*[\"']?[A-Za-z0-9_\-/+=]{20,}", re.I)),
    ("password assignment", re.compile(r"\b(?:password|passwd|pwd)\s*[:=]\s*[\"']?[^\s\"'&,;]{6,}", re.I)),
)

EMAIL_RE = re.compile(r"\b[A-Za-z0-9._%+-]+@[A-Za-z0-9.-]+\.[A-Za-z]{2,}\b")
PHONE_RE = re.compile(
    r"(?<!\d)(?:\+\d{1,3}[ .-]?)?(?:\(\d{3}\)|\d{2,4})[ .-]\d{3,4}[ .-]\d{4}(?!\d)"
)
HANDLE_RE = re.compile(r"(?<![A-Za-z0-9_-])@([A-Za-z0-9_-]{3,20})\b")
CSS_ATRULES = frozenset((
    "media", "import", "font-face", "supports", "keyframes", "charset",
    "namespace", "page", "layer", "container", "scope", "property",
))
ALLOW_HANDLES = frozenset(("niizam", "digitalisx64"))

EXT_RES = (
    ("src/href attribute", re.compile(r"(?:src|href)\s*=\s*[\"']\s*(https?://[^\"']+)", re.I)),
    ("content attribute", re.compile(r"content\s*=\s*[\"']\s*(https?://[^\"']+)", re.I)),
    ("url() reference", re.compile(r"url\(\s*[\"']?\s*(https?://[^)'\" ]+)", re.I)),
    ("@import reference", re.compile(r"@import\b[^;]*?\b(https?://[^\s;'\"]+)", re.I)),
)
EXT_ALLOW = ("www.w3.org/2000/svg",)
PROJECT_REPO_URL = "https://github.com/Benthic-Systems/ZEROSAIL"
ORG_URL = "https://github.com/Benthic-Systems"
SOCIAL_META_KEYS = frozenset((
    "og:url", "og:image", "og:image:width", "og:image:height",
    "twitter:image", "twitter:card",
))
META_KEY_RE = re.compile(r"(?:property|name)\s*=\s*[\"']([^\"']+)[\"']", re.I)
CANONICAL_RE = re.compile(r"\brel\s*=\s*[\"']canonical[\"']", re.I)

DEV_FILE_RES = (
    re.compile(r"\.py$", re.I),
    re.compile(r"\.md$", re.I),
    re.compile(r"(?:^|/)font-preview(?:/|$)", re.I),
    re.compile(r"(?:^|/)node_modules(?:/|$)", re.I),
)

FLIGHT_WORD_RE = re.compile(r"\b(?:launch(?:ed|es|ing)?|flight|in flight|landed|flying)\b", re.I)
OFFBRAND_RE = re.compile(r"\bzero\s+sail\b", re.I)
H3_RE = re.compile(r"<h3\b[^>]*>(.*?)</h3>", re.S | re.I)
ALLOW_COPY = (
    "serein/digitalis", "aosp", "ldplayer", "github.com",
)


def short(text, limit=MAX_SNIPPET):
    text = " ".join(text.split())
    if len(text) > limit:
        return text[:limit - 3] + "..."
    return text


def mask_secret(text):
    text = re.sub(r"((?:ghp_|github_pat_)[A-Za-z0-9_]+)",
                  lambda m: m.group(1)[:5] + "*" * 8, text)
    text = re.sub(r"\bAKIA[0-9A-Z]{16}\b", "AKIA" + "*" * 16, text)
    text = re.sub(r"-----BEGIN [^-]*PRIVATE KEY-----", "PRIVATE KEY BLOCK HIDDEN", text)
    text = re.sub(r"(\b(?:api[_-]?key|token|password)\s*[:=]\s*)([^\s\"'&,;]{4,})",
                  lambda m: m.group(1) + "*" * 8, text, flags=re.I)
    return text


def line_starts(text):
    starts = []
    pos = 0
    for line in text.splitlines(keepends=True):
        starts.append(pos)
        pos += len(line)
    return starts


def line_at(starts, offset):
    return bisect.bisect_right(starts, offset) or 1


def strip_preserve(pattern, text, flags=re.S):
    return re.sub(pattern, lambda m: "\n" * m.group(0).count("\n"), text, flags=flags)


def visible_html_with_lines(raw):
    text = strip_preserve(r"<!--.*?-->", raw)
    text = strip_preserve(r"<script\b[^>]*>.*?</script>", text)
    text = strip_preserve(r"<style\b[^>]*>.*?</style>", text)
    text = re.sub(r"<[^>]*>", lambda m: "\n" * m.group(0).count("\n"), text, flags=re.S)
    text = html_mod.unescape(text)
    return text, line_starts(text)


def mask_allowed_copy(text):
    for token in ALLOW_COPY:
        text = re.sub(re.escape(token), lambda m: " " * len(m.group(0)), text, flags=re.I)
    return text


def is_dev_file(rel):
    return any(rx.search(rel) for rx in DEV_FILE_RES)


def enclosing_tag(line, offset):
    """Return the HTML tag that contains a match, or an empty string."""
    start = line.rfind("<", 0, offset)
    end = line.find(">", offset)
    if start == -1 or end == -1 or end < start:
        return ""
    return line[start:end + 1]


def is_allowed_public_url(line, offset, url):
    """Allow only http(s) canonical links and social card meta URLs."""
    if not url.lower().startswith(("http://", "https://")):
        return False
    tag = enclosing_tag(line, offset)
    if not tag:
        return False
    if re.match(r"<link\b", tag, re.I) and CANONICAL_RE.search(tag):
        return True
    if re.match(r"<meta\b", tag, re.I):
        key = META_KEY_RE.search(tag)
        if key and key.group(1).lower() in SOCIAL_META_KEYS:
            return True
    if re.match(r"<a\b", tag, re.I):
        href = re.search(r"\bhref\s*=\s*[\"']([^\"']+)[\"']", tag, re.I)
        if href and url == href.group(1):
            clean = url.rstrip("/")
            if clean in (PROJECT_REPO_URL, ORG_URL) or clean.startswith(PROJECT_REPO_URL + "/"):
                return True
    return False


def add(findings, cat, rel, line, snippet, note="", soft=False):
    findings.append({
        "file": rel,
        "line": int(line),
        "category": cat,
        "severity": "info",
        "snippet": short(snippet),
        "note": note,
        "soft": bool(soft),
    })


def scan_file(rel, raw, findings):
    suffix = Path(rel).suffix.lower()
    lines = raw.splitlines()

    for number, line in enumerate(lines, 1):
        if WIN_PATH_RE.search(line):
            add(findings, "win_path", rel, number, line)
        for rx in LOCAL_USER_RES:
            if rx.search(line):
                add(findings, "local_user", rel, number, line, note=rx.pattern[:40])
        for rx in PRIVATE_RES:
            if rx.search(line):
                add(findings, "private_net", rel, number, line, note=rx.pattern[:40])
        for label, rx in SECRET_RES:
            if rx.search(line):
                add(findings, "secrets", rel, number, mask_secret(line), note=label)
        if EMAIL_RE.search(line):
            add(findings, "personal", rel, number, line, note="email address")
        if PHONE_RE.search(line):
            add(findings, "personal", rel, number, line, note="phone-like number")
        if suffix in (".html", ".md", ".txt"):
            for match in HANDLE_RE.finditer(line):
                handle = match.group(1)
                if handle.lower() not in ALLOW_HANDLES and handle.lower() not in CSS_ATRULES:
                    add(findings, "personal", rel, number, line, note="stray @handle")
        if suffix in (".html", ".css", ".js"):
            for label, rx in EXT_RES:
                for match in rx.finditer(line):
                    url = match.group(1)
                    if any(token in url for token in EXT_ALLOW):
                        continue
                    if suffix == ".html" and is_allowed_public_url(line, match.start(1), url):
                        continue
                    add(findings, "external", rel, number, short(url), note=label + ": " + short(url))
        if EM_DASH in line:
            soft = suffix == ".css"
            add(findings, "copy_rules", rel, number, line,
                note="em dash U+2014" + (" (CSS comment context)" if soft else ""),
                soft=soft)

    if suffix != ".html":
        return
    visible, vis_starts = visible_html_with_lines(raw)
    masked = mask_allowed_copy(visible)
    for match in FLIGHT_WORD_RE.finditer(masked):
        add(findings, "copy_rules", rel, line_at(vis_starts, match.start()),
            match.group(0), note="flight/launch word in visible HTML text")
    for match in OFFBRAND_RE.finditer(masked):
        add(findings, "copy_rules", rel, line_at(vis_starts, match.start()),
            match.group(0), note="off-brand Zero Sail visible")
    raw_starts = line_starts(raw)
    for match in H3_RE.finditer(raw):
        inner = html_mod.unescape(re.sub(r"<[^>]*>", " ", match.group(1)))
        if "ordeal call" in inner.lower():
            add(findings, "copy_rules", rel, line_at(raw_starts, match.start()),
                match.group(0), note="Ordeal Call used as h3 codename")


def scan(target, local_mode):
    findings = []
    scanned = []
    total_bytes = 0
    for root, dirs, files in os.walk(str(target)):
        dirs[:] = [d for d in dirs if d not in SKIP_DIRS]
        for name in files:
            path = Path(root) / name
            rel = path.relative_to(target).as_posix()
            if path.suffix.lower() not in TEXT_EXTS:
                continue
            try:
                size = path.stat().st_size
                if size > MAX_FILE_BYTES:
                    continue
                raw = path.read_text(encoding="utf-8", errors="replace")
            except OSError:
                continue
            scanned.append(rel)
            total_bytes += size
            if is_dev_file(rel):
                note = "expected locally, exclude from public build" if local_mode else "dev file in public target"
                add(findings, "dev_files", rel, 0, rel, note=note)
            scan_file(rel, raw, findings)
    return findings, scanned, total_bytes


def make_summary(findings):
    summary = {}
    for cat in CATEGORIES:
        items = [f for f in findings if f["category"] == cat]
        summary[cat] = {
            "total": len(items),
            "block": sum(1 for f in items if f["severity"] == "block"),
            "info": sum(1 for f in items if f["severity"] == "info"),
        }
    return summary


def print_text_report(target, mode, strict, block_cats, findings, scanned, total_bytes):
    summary = make_summary(findings)
    blocking = sum(1 for f in findings if f["severity"] == "block")
    print("Pre-publish privacy scan")
    print("target: " + str(target))
    print("mode: %s%s" % (mode, ", strict" if strict else ""))
    print("scanned: %d text files, %d bytes" % (len(scanned), total_bytes))
    print()
    print("Summary (total / blocking / info)")
    for cat in CATEGORIES:
        s = summary[cat]
        print("  %-12s %3d / %3d / %3d  %s" % (
            cat, s["total"], s["block"], s["info"], CATEGORY_HELP[cat]))
    print()
    print("Blocking categories: " + ", ".join(sorted(block_cats)))
    if mode == "local":
        print("Local mode: Windows paths, local user paths, private markers and "
              "dev files are info only; they must be absent from a public build.")
    print()
    print("Findings")
    for cat in CATEGORIES:
        items = [f for f in findings if f["category"] == cat]
        if not items:
            continue
        print("[%s] %s" % (cat, CATEGORY_HELP[cat]))
        for f in items[:MAX_PER_CATEGORY]:
            loc = "%s:%d" % (f["file"], f["line"]) if f["line"] else f["file"]
            extra = " (" + f["note"] + ")" if f["note"] else ""
            print("  %s [%s] %s%s" % (loc, f["severity"], f["snippet"], extra))
        more = len(items) - MAX_PER_CATEGORY
        if more > 0:
            print("  ... and %d more finding(s) in this category" % more)
    print()
    if blocking:
        print("RESULT: FAIL (%d blocking finding(s))" % blocking)
    else:
        print("RESULT: PASS (no blocking findings)")
    return blocking


def main(argv=None):
    parser = argparse.ArgumentParser(
        formatter_class=argparse.RawDescriptionHelpFormatter,
        description="Offline pre-publish privacy/leak scan of a static site directory.",
        epilog=(
            "Examples:\n"
            "  python -B scan_public.py                 # public scan of this script's folder\n"
            "  python -B scan_public.py dist            # public scan of a build output\n"
            "  python -B scan_public.py . --allow-local # local site, paths are info only\n"
            "  python -B scan_public.py dist --strict   # fail on any finding, including copy\n"
            "  python -B scan_public.py dist --json     # machine readable output\n\n"
            "Allowed in built output: http(s) URLs in <link rel=\"canonical\">, in\n"
            "og:url / og:image / twitter:image meta content (social cards), an anchor\n"
            "to the project repository https://github.com/Benthic-Systems/ZEROSAIL,\n"
            "and the footer anchor to https://github.com/Benthic-Systems.\n"
            "All other external URLs are reported.\n\n"
            "Exit codes: 0 = no blocking findings, 1 = at least one blocking finding."
        ),
    )
    parser.add_argument("target", nargs="?", default=None,
                        help="directory to scan (default: directory containing this script)")
    parser.add_argument("--json", action="store_true", help="emit JSON instead of text")
    parser.add_argument("--strict", action="store_true",
                        help="fail on any finding in any category (note: CSS em dashes stay info)")
    parser.add_argument("--allow-local", action="store_true",
                        help="local site mode: downgrade local paths/dev files to info, fail only on secrets and external resources")
    args = parser.parse_args(argv)

    target = Path(args.target).expanduser().resolve() if args.target else Path(__file__).resolve().parent
    if not target.is_dir():
        parser.error("target is not a directory: %s" % target)

    local_mode = bool(args.allow_local)
    mode = "local" if local_mode else "public"
    if args.strict:
        block_cats = set(CATEGORIES)
    elif local_mode:
        block_cats = set(LOCAL_BLOCK)
    else:
        block_cats = set(PUBLIC_BLOCK)

    findings, scanned, total_bytes = scan(target, local_mode)
    for finding in findings:
        if not finding["soft"] and finding["category"] in block_cats:
            finding["severity"] = "block"

    blocking = sum(1 for f in findings if f["severity"] == "block")
    if args.json:
        payload = {
            "target": str(target),
            "mode": mode,
            "strict": bool(args.strict),
            "blocking_categories": sorted(block_cats),
            "scanned_files": len(scanned),
            "scanned_bytes": total_bytes,
            "summary": make_summary(findings),
            "findings": findings,
            "exit_code": 1 if blocking else 0,
        }
        print(json.dumps(payload, indent=2, ensure_ascii=False))
    else:
        blocking = print_text_report(
            target, mode, args.strict, block_cats, findings, scanned, total_bytes)
    return 1 if blocking else 0


if __name__ == "__main__":
    sys.exit(main())
