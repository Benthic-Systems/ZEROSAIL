#!/usr/bin/env python3
"""Build a hosted-safe static copy of the ZEROSAIL site (stdlib only).

The public build keeps only the runtime files, the license, the social assets,
and the adopted local fonts. It redacts Windows local absolute paths, file://
references and internal tokens from copied text, and removes the evidence copy
buttons. No robots directive, external runtime resource, or python tool is
added to the output. Use --public-url to inject absolute social/canonical tags.

Run: python -B build_public.py [--site-dir DIR] [--out DIR]
                               [--public-url URL] [--check]
"""

import argparse
import re
import shutil
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
LABEL = "Not published in the public build"
SITE_FILES = ("index.html", "style.css", "app.js", "schedule.json", "LICENSE")
TEXT_RUNTIME_FILES = ("index.html", "style.css", "app.js", "schedule.json")
ADOPTED_FONT_FILES = (
    "chakra-petch-latin-600.woff2",
    "ibm-plex-sans-latin-var.woff2",
    "ibm-plex-mono-latin-400.woff2",
    "ibm-plex-mono-latin-500.woff2",
    "OFL-ChakraPetch.txt",
    "OFL-IBMPlex.txt",
)
ASSET_FILES = ("favicon.svg", "icon-180.png", "icon-512.png", "og-card.png",
               "benthic-systems-mark.png")
TEXT_SUFFIXES = frozenset((".html", ".css", ".js", ".json", ".txt", ".svg"))

DRIVE_PATH_RE = re.compile(r"\b[A-Za-z]:[\\/][^\s<>\"'`]*")
FILE_URL_RE = re.compile(r"file://[^\s<>\"'`]*", re.I)
PRIVATE_TOKEN_RES = (
    re.compile(r"\bzero-sail\b"),
    re.compile(r"\b127(?:\.\d{1,3}){3}\b"),
    re.compile(r"\b8766\b"),
    re.compile(r"\bQMP\b"),
    re.compile(r"\badb\b", re.I),
    re.compile(r"/home/[A-Za-z0-9._-]+"),
    re.compile(r"\bgui-polish-spec\b"),
    re.compile(r"\bresearch-[A-Za-z0-9._-]+"),
)
COPY_BTN_RE = re.compile(
    r'<button\b[^>]*\bclass\s*=\s*["\'][^"\']*\bcopy-btn\b[^"\']*["\'][^>]*>.*?</button>',
    re.I | re.S)
DATA_TARGET_RE = re.compile(r'\s+data-copy-target\s*=\s*["\'][^"\']*["\']', re.I)
COPY_BTN_MARKUP_RE = re.compile(r'\bclass\s*=\s*["\'][^"\']*\bcopy-btn\b', re.I)
ASSET_REF_RE = re.compile(r'["\'](?:\./)?assets/([A-Za-z0-9._-]+)["\']', re.I)
EXTERNAL_RES_RE = re.compile(
    r'<(?:link|script|img|iframe|source|embed)\b[^>]*\b(?:src|href)\s*=\s*["\']https?://'
    r'|url\(\s*["\']?https?://'
    r'|@import\b[^;]*https?://'
    r'|<a\b[^>]*\bhref\s*=\s*["\']https?://',
    re.I)
PROJECT_REPO_URL = "https://github.com/Benthic-Systems/ZEROSAIL"
ORG_URL = "https://github.com/Benthic-Systems"
META_TAG_RE = re.compile(
    r'<(?:meta|link)\b[^>]*\b(?:property|name|rel)\s*=\s*["\']'
    r'(?:canonical|og:url|og:image:width|og:image:height|og:image|twitter:card|twitter:image)'
    r'["\'][^>]*>', re.I)
URL_RE = re.compile(r"^https?://[^/?#\s]+(?:/[^?#\s]*)?$", re.I)


class BuildError(Exception):
    pass


def normalize_url(value):
    """Accept only an http(s) URL, without query or fragment, with a trailing slash."""
    if not value or "?" in value or "#" in value or "\\" in value:
        raise BuildError("--public-url must be an http(s) URL without query or fragment")
    if not URL_RE.match(value):
        raise BuildError("--public-url must be an absolute http(s) URL")
    if re.search(r"localhost|127\.0\.0\.1", value, re.I):
        raise BuildError("--public-url must not be a local address")
    return value.rstrip("/") + "/"


def expected_files(site_dir):
    """The exact relative file set a public build should contain."""
    files = []
    for name in SITE_FILES:
        src = site_dir / name
        if not src.is_file():
            raise BuildError("missing source file: " + name)
        files.append(name)
    fonts = site_dir / "fonts"
    for name in ADOPTED_FONT_FILES:
        src = fonts / name
        if not src.is_file():
            raise BuildError("missing adopted font: " + name)
        files.append("fonts/" + name)
    licenses = fonts / "licenses"
    if licenses.is_dir():
        for p in sorted(licenses.iterdir()):
            if p.is_file():
                files.append("fonts/licenses/" + p.name)
    assets = site_dir / "assets"
    for name in ASSET_FILES:
        src = assets / name
        if not src.is_file():
            raise BuildError("missing asset: " + name)
        files.append("assets/" + name)
    return files


def redact(text):
    """Return (clean_text, replacement_count, removed_button_count)."""
    count = [0]

    def replace(match):
        count[0] += 1
        return LABEL

    clean = DRIVE_PATH_RE.sub(replace, text)
    clean = FILE_URL_RE.sub(replace, clean)
    for pattern in PRIVATE_TOKEN_RES:
        clean = pattern.sub(replace, clean)
    clean, buttons = COPY_BTN_RE.subn("", clean)
    clean = DATA_TARGET_RE.sub("", clean)
    return clean, count[0], buttons


def inject_public_urls(index_html, url):
    """Replace relative social tags and add canonical/absolute URL tags."""
    clean = META_TAG_RE.sub("", index_html)
    image = url + "assets/og-card.png"
    tags = (
        '<link rel="canonical" href="%s">' % url,
        '<meta property="og:url" content="%s">' % url,
        '<meta property="og:image" content="%s">' % image,
        '<meta property="og:image:width" content="1200">',
        '<meta property="og:image:height" content="630">',
        '<meta name="twitter:card" content="summary_large_image">',
        '<meta name="twitter:image" content="%s">' % image,
    )
    block = "\n    " + "\n    ".join(tags) + "\n  "
    if "</head>" not in clean:
        raise BuildError("index.html has no </head> for social tag injection")
    return clean.replace("</head>", block + "</head>", 1)


def private_findings(text):
    hits = []
    if DRIVE_PATH_RE.search(text):
        hits.append("drive path")
    if FILE_URL_RE.search(text):
        hits.append("file://")
    for pattern in PRIVATE_TOKEN_RES:
        found = pattern.search(text)
        if found:
            hits.append(found.group(0))
    return hits


def external_findings(text):
    findings = []
    for match in EXTERNAL_RES_RE.finditer(text):
        tag = match.group(0)
        end = text.find(">", match.start())
        full_tag = text[match.start():end + 1] if end != -1 else tag
        if re.search(r'rel\s*=\s*["\']canonical["\']', full_tag, re.I):
            continue
        if re.search(r'property\s*=\s*["\']og:url["\']', full_tag, re.I):
            continue
        # External anchors are intentional only inside the project's own
        # GitHub repo, and the Benthic Systems org endorsement in the footer.
        if re.match(r"<a\b", full_tag, re.I):
            href = re.search(r'\bhref\s*=\s*["\']([^"\']+)["\']', full_tag, re.I)
            if href:
                clean = href.group(1).rstrip("/")
                if clean in (PROJECT_REPO_URL, ORG_URL) or clean.startswith(PROJECT_REPO_URL + "/"):
                    continue
        findings.append(full_tag[:140])
    return findings


def public_url_findings(index_html, url):
    image = url + "assets/og-card.png"
    problems = []
    checks = (
        (r'<link\b[^>]*\brel\s*=\s*["\']canonical["\'][^>]*\bhref\s*=\s*["\']' + re.escape(url) + r'["\']',
         "canonical link missing or wrong"),
        (r'<meta\b[^>]*\bproperty\s*=\s*["\']og:url["\'][^>]*\bcontent\s*=\s*["\']' + re.escape(url) + r'["\']',
         "og:url missing or wrong"),
        (r'<meta\b[^>]*\bproperty\s*=\s*["\']og:image["\'][^>]*\bcontent\s*=\s*["\']' + re.escape(image) + r'["\']',
         "absolute og:image missing or wrong"),
        (r'<meta\b[^>]*\bname\s*=\s*["\']twitter:image["\'][^>]*\bcontent\s*=\s*["\']' + re.escape(image) + r'["\']',
         "absolute twitter:image missing or wrong"),
    )
    for pattern, message in checks:
        if not re.search(pattern, index_html, re.I):
            problems.append(message)
    if re.search(r'<meta\b[^>]*\bproperty\s*=\s*["\']og:image["\'][^>]*\bcontent\s*=\s*["\'](?:\./)?assets/',
                 index_html, re.I):
        problems.append("relative og:image remains")
    return problems


def verify(out_dir, files, public_url=None):
    """Return a list of problems found in a built (or --check) output dir."""
    problems = []
    if not out_dir.is_dir():
        return ["output directory does not exist: " + str(out_dir)]
    actual = sorted(p.relative_to(out_dir).as_posix()
                    for p in out_dir.rglob("*") if p.is_file())
    if actual != sorted(files):
        problems.append("file set mismatch: extra=%s missing=%s" % (
            sorted(set(actual) - set(files)), sorted(set(files) - set(actual))))
    for rel in actual:
        path = out_dir / rel
        if path.suffix.lower() not in TEXT_SUFFIXES:
            continue
        body = path.read_text(encoding="utf-8", errors="replace")
        hits = private_findings(body)
        if hits:
            problems.append("private token in %s: %s" % (rel, ", ".join(hits)))
        if rel.lower().endswith(".html") and COPY_BTN_MARKUP_RE.search(body):
            problems.append("copy button remains in " + rel)
        ext = external_findings(body)
        if ext:
            problems.append("external resource in %s: %s" % (rel, ext[:2]))
    index_path = out_dir / "index.html"
    if index_path.is_file():
        index_html = index_path.read_text(encoding="utf-8", errors="replace")
        for ref in sorted(ASSET_REF_RE.findall(index_html)):
            if not (out_dir / "assets" / ref).is_file():
                problems.append("referenced asset missing: assets/" + ref)
        if public_url:
            problems.extend(public_url_findings(index_html, public_url))
    return problems


def build(site_dir, out_dir, public_url=None):
    files = expected_files(site_dir)
    if out_dir.resolve() == site_dir.resolve():
        raise BuildError("refusing to build into the site directory itself")
    if out_dir.exists():
        shutil.rmtree(str(out_dir))
    out_dir.mkdir(parents=True, exist_ok=True)

    replacements = 0
    buttons = 0
    for name in SITE_FILES:
        src = site_dir / name
        dst = out_dir / name
        dst.parent.mkdir(parents=True, exist_ok=True)
        if name in TEXT_RUNTIME_FILES:
            clean, paths, removed = redact(src.read_text(encoding="utf-8"))
            replacements += paths
            buttons += removed
            if name == "index.html" and public_url:
                clean = inject_public_urls(clean, public_url)
            with dst.open("w", encoding="utf-8", newline="") as handle:
                handle.write(clean)
        else:
            shutil.copy2(str(src), str(dst))

    fonts = site_dir / "fonts"
    out_fonts = out_dir / "fonts"
    for name in ADOPTED_FONT_FILES:
        src = fonts / name
        dst = out_fonts / name
        dst.parent.mkdir(parents=True, exist_ok=True)
        shutil.copy2(str(src), str(dst))
    licenses = fonts / "licenses"
    if licenses.is_dir():
        out_licenses = out_fonts / "licenses"
        out_licenses.mkdir(parents=True, exist_ok=True)
        for p in sorted(licenses.iterdir()):
            if p.is_file():
                shutil.copy2(str(p), str(out_licenses / p.name))

    assets = site_dir / "assets"
    out_assets = out_dir / "assets"
    out_assets.mkdir(parents=True, exist_ok=True)
    for name in ASSET_FILES:
        shutil.copy2(str(assets / name), str(out_assets / name))

    return files, replacements, buttons


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--site-dir", type=Path, default=HERE,
                        help="source site directory (default: directory of this script)")
    parser.add_argument("--out", type=Path, default=None,
                        help="output directory (default: public under the site directory)")
    parser.add_argument("--public-url", default=None,
                        help="absolute http(s) hosted URL for canonical and social tags")
    parser.add_argument("--check", action="store_true",
                        help="verify an existing output directory without writing")
    args = parser.parse_args(argv)

    site_dir = args.site_dir.resolve()
    out_dir = (args.out if args.out is not None else site_dir / "public").resolve()
    try:
        public_url = normalize_url(args.public_url) if args.public_url else None
        if args.check:
            files = expected_files(site_dir)
            replacements = buttons = 0
            problems = verify(out_dir, files, public_url)
        else:
            files, replacements, buttons = build(site_dir, out_dir, public_url)
            problems = verify(out_dir, files, public_url)
    except BuildError as exc:
        print("build_public.py: " + str(exc))
        return 1

    if problems:
        print("build_public.py: verification failed:")
        for problem in problems:
            print("  - " + problem)
        return 1

    print("Public build: " + str(out_dir))
    if public_url:
        print("Public URL: " + public_url)
    print("Copied %d files:" % len(files))
    for rel in files:
        print("  " + rel)
    print("Redactions: %d; copy buttons removed: %d" % (replacements, buttons))
    print("Verification: OK")
    return 0


if __name__ == "__main__":
    sys.exit(main())
