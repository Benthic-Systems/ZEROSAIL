#!/usr/bin/env python3
"""QA validator for the ZEROSAIL landing page (stdlib only; no server needed).
Run: python -B validate_site.py. Exit 0 only if every check passes.
Allowlist: "Serein/Digitalis", "AOSP", "LDPlayer", evidence paths and github
handles are ignored in visible-copy scans, as are HTML/CSS/JS comments.
"""

import ast
import json
import os
import re
import shutil
import subprocess
import sys
from functools import lru_cache
from html import unescape
from pathlib import Path

BASE = Path(__file__).resolve().parent
SCHEMA = "dive-schedule/v1"
STATES = ("QUEUED", "COUNTING", "DIVING", "SURFACED", "STALE")
STAGE_IDS = ("p2-a37-image-audit", "p2-digitalis-overlay",
             "p2-frame-gate")
PALETTE = ("#101216 #15181D #1C2027 #232831 #0B0D10 #2D333D #E2E8F0 "
           "#8B96A5 #AAB5C2 #5EC5D6 #091C20 #4ADE80 #FACC15 #F87171").split()
LEGACY = ("#57d9c4 #e8b45c #e0685a #9d8fe0 #070b12 #0b121c "
          "#111b28 #e8f1f4 #8fa6b2 #61727e").split()
FLIGHT_WORDS = ("launch", "launched", "flight", "in flight", "landed", "flying")
CREDIT_MARKERS = ("niizam", "digitalisx64", "github.com", "aosp")
IDS = ("brief-title tracks-title gauges-title countdown-title evidence-title "
       "tracks gauges countdown evidence g-confidence-val g-confidence-bar "
       "g-confidence-range g-score-val g-score-bar g-p90-bar g-p90-val "
       "g-target-bar g-target-val feed-mode feed-updated hero-kicker "
       "hero-clock hero-label hero-track hero-state hero-note feed-endpoint "
       "feed-hint flight-list ticker schedule-data hero-status hero-baseline "
       "hero-target hero-current").split()
CLASSES = ("brand masthead track-card gauge countdown-section flight-board "
           "site-footer status-pill site-nav hero-status card-details feed-info "
           "org-endorsement org-endorsement-link org-endorsement-mark").split()
REPO_URL = "https://github.com/Benthic-Systems/ZEROSAIL"
ORG_URL = "https://github.com/Benthic-Systems"
CREDITS = ("niizam github.com/niizam/serein digitalisx64 "
           "github.com/DigitalisX64/digitalis aosp berberis google").split()
ALLOW = ("Serein/Digitalis AOSP LDPlayer github.com").split()
ADOPTED_FONTS = frozenset((
    "chakra-petch-latin-600.woff2",
    "ibm-plex-sans-latin-var.woff2",
    "ibm-plex-mono-latin-400.woff2",
    "ibm-plex-mono-latin-500.woff2",
    "ttf/ChakraPetch-SemiBold.ttf",
    "ttf/IBMPlexSans-Regular.ttf",
    "ttf/IBMPlexMono-Regular.ttf",
))
EM_DASH = "\u2014"


@lru_cache(maxsize=None)
def text(name):
    return (BASE / name).read_text(encoding="utf-8", errors="replace")


def bare(s):
    return unescape(re.sub(r"<[^>]+>", "", s)).strip()


def no_html_comments(s):
    return re.sub(r"<!--.*?-->", " ", s, flags=re.S)


def no_c_comments(s):
    return re.sub(r"(?m)^\s*//.*$", " ", re.sub(r"/\*.*?\*/", " ", s, flags=re.S))


def visible():
    s = no_html_comments(text("index.html"))
    s = re.sub(r"<(script|style)\b.*?</\1>", " ", s, flags=re.S | re.I)
    return bare(re.sub(r"<[^>]+>", " ", s))


def need(cond, msg):
    assert cond, msg


def events_of(doc, label):
    need(isinstance(doc, dict), label + ": not a JSON object")
    need(doc.get("schema") == SCHEMA, label + ": schema != " + SCHEMA)
    events = doc.get("events")
    need(isinstance(events, list) and events, label + ": empty/missing events")
    for i, ev in enumerate(events):
        need(isinstance(ev, dict), "%s: event %d not an object" % (label, i))
        for key in ("id", "label", "track", "state"):
            need(key in ev, "%s: event %d missing %s" % (label, i, key))
        need(ev["state"] in STATES, "%s: event %d bad state %r" % (label, i, ev["state"]))
    return events


def embedded():
    m = re.search(r'<script\b[^>]*id=["\']schedule-data["\'][^>]*>(.*?)</script>',
                  text("index.html"), re.S | re.I)
    need(m, "no embedded schedule-data script")
    return json.loads(m.group(1))


def _body_at(js, pos):
    """Brace-match a function body starting at the first { after pos."""
    i = js.find("{", pos)
    if i < 0:
        return None
    depth = 0
    quote = None
    j = i
    while j < len(js):
        c = js[j]
        if quote:
            if c == "\\":
                j += 2
                continue
            if c == quote:
                quote = None
        elif c in "'\"`":
            quote = c
        elif c == "/" and j + 1 < len(js) and js[j + 1] == "/":
            k = js.find("\n", j)
            j = len(js) if k < 0 else k
            continue
        elif c == "/" and j + 1 < len(js) and js[j + 1] == "*":
            k = js.find("*/", j + 2)
            j = len(js) if k < 0 else k + 2
            continue
        elif c == "{":
            depth += 1
        elif c == "}":
            depth -= 1
            if depth == 0:
                return js[i:j + 1]
        j += 1
    return None


def function_bodies(js):
    """Return {name: body} for every named function declaration in js."""
    out = {}
    for m in re.finditer(r"\bfunction\s+([A-Za-z_$][\w$]*)\s*\(", js):
        body = _body_at(js, m.end())
        if body is not None:
            out[m.group(1)] = body
    return out


class QA:
    def __init__(self):
        self.passed = self.failed = 0

    def check(self, name, fn):
        try:
            fn()
        except Exception as exc:  # report every failure, never abort early
            self.failed += 1
            print("FAIL  %s: %s" % (name, exc))
        else:
            self.passed += 1
            print("PASS  %s" % name)

    def summary(self):
        total = self.passed + self.failed
        print("-" * 60)
        print("Summary: %d/%d passed, %d failed -> %s" % (
            self.passed, total, self.failed, "PASS" if not self.failed else "FAIL"))
        return 0 if not self.failed else 1


def main():
    qa = QA()

    def files_present():
        names = ("index.html", "style.css", "app.js", "schedule.json", "README.md")
        for name in names:
            need((BASE / name).is_file(), "missing " + name)

    def brand():
        h = text("index.html")
        need(re.search(r"<h1\b[^>]*>\s*ZEROSAIL\s*</h1>", h, re.I), "no all-caps ZEROSAIL h1")
        need(not re.search(r"\bzero\s+sail\b", visible(), re.I), "off-brand Zero Sail visible")
        need(not re.search(r"\bVII\b", h), "VII mark present")
        need(not re.search(r"<[a-z]+\b[^>]*class=[\"'][^\"']*\bemblem\b", h, re.I),
             "VII-style emblem element present")

    def required_markup():
        h = text("index.html")
        for ident in IDS:
            need(re.search(r'\bid=["\']%s["\']' % re.escape(ident), h), "missing id=" + ident)
        for cls in CLASSES:
            need(re.search(r'class=["\'][^"\']*\b%s\b[^"\']*["\']' % re.escape(cls), h),
                 "missing class=" + cls)

    def credits_and_blurb():
        low = text("index.html").lower()
        for item in CREDITS:
            need(item.lower() in low, "missing credit token: " + item)
        v = visible().lower()
        need("fgo" in v and "jp server" in v and "all servers" in v,
             "missing FGO JP-server / all-servers blurb")

    def embedded_schedule():
        need(len(events_of(embedded(), "embedded JSON")) >= 5, "too few embedded events")

    def underwater_copy():
        s = visible().lower()
        for token in ALLOW:
            s = s.replace(token.lower(), " ")
        bad = [w for w in FLIGHT_WORDS if re.search(r"\b%s\b" % re.escape(w), s)]
        need(not bad, "flight-mode visible copy: " + ", ".join(bad))

    def part25():
        # h3 is the codename slot; p.codename holds the FGO part subtitle.
        cards = re.findall(r"<article\b[^>]*>.*?</article>", text("index.html"), re.S | re.I)
        card = next((c for c in cards if re.search(r"PART\s*2\.5", c, re.I)), None)
        need(card, "no PART 2.5 card")
        h3 = re.search(r"<h3\b[^>]*>(.*?)</h3>", card, re.S | re.I)
        need(h3, "PART 2.5 card has no h3")
        code = bare(h3.group(1))
        need(code.upper() in ("TBA", "-"), "PART 2.5 h3 codename %r != TBA" % code)
        need("ordeal call" not in code.lower(), "Ordeal Call used as codename")
        sub = re.search(r'<p\b[^>]*class=["\'][^"\']*\bcodename\b[^"\']*["\'][^>]*>(.*?)</p>',
                        card, re.S | re.I)
        need(sub, "PART 2.5 card has no p.codename")
        need("ordeal call" in bare(sub.group(1)).lower(), "PART 2.5 subtitle must be Ordeal Call")
        row = re.search(r"^\|\s*Part\s*2\.5\b.*$", text("README.md"), re.M | re.I)
        need(row, "README has no Part 2.5 row")
        cols = [c.strip() for c in row.group(0).strip().strip("|").split("|")]
        need(len(cols) >= 2 and cols[1] in ("TBA", "-"),
             "README Part 2.5 codename %r != TBA" % (cols[1] if len(cols) > 1 else ""))
        for ev in json.loads(text("schedule.json")).get("events", []):
            if "codename" in ev:
                need(str(ev["codename"]).strip().upper() in ("TBA", "-"),
                     "schedule codename %r != TBA" % ev["codename"])

    def tracks_heading():
        h = no_html_comments(text("index.html"))
        for old in ("SINGULARITY LEDGER", "The Four Parts"):
            need(old.lower() not in h.lower(), "old heading still present: " + old)
        m = re.search(r'<h2\b[^>]*id=["\']tracks-title["\'][^>]*>(.*?)</h2>', h, re.S | re.I)
        need(m, "no #tracks-title h2")
        need(bare(m.group(1)).lower() == "main quest", "tracks h2 != 'Main Quest'")

    def live_schedule():
        events = events_of(json.loads(text("schedule.json")), "schedule.json")

        def has(pred):
            return any(pred(e) for e in events)

        need(has(lambda e: "Part 2" in e["track"] and "Digitalis" in e["track"]),
             "no Part 2 / Digitalis event")
        need(has(lambda e: "Part 2.5" in e["track"]), "no Part 2.5 event")
        need(has(lambda e: "Part 1" in e["track"] and "ZEROSAIL" in e["track"]
                  and "A3" in e["label"] and e["state"] == "SURFACED"),
             "no Part 1 ZEROSAIL A3 SURFACED event")
        need(has(lambda e: "Part 1.5" in e["track"] and "Serein" in e["track"]
                  and e["state"] == "SURFACED"), "no Part 1.5 Serein SURFACED event")
        need(has(lambda e: "matched 1024x768" in e["label"]
                  and e["state"] == "SURFACED"), "no matched 1024x768 SURFACED event")
        need(has(lambda e: "LDPlayer" in e["label"]
                  and e["state"] == "SURFACED"), "no LDPlayer SURFACED event")
        need(has(lambda e: "isolation counted" in e["label"]
                  and e["state"] == "SURFACED"), "no isolation counted SURFACED event")

    def credits_not_in_schedule():
        low = text("schedule.json").lower()
        for marker in CREDIT_MARKERS:
            need(marker not in low, "credit marker in schedule.json: " + marker)

    def official_palette():
        low = text("style.css").lower()
        missing = [h for h in PALETTE if h.lower() not in low]
        bad = [h for h in LEGACY if h.lower() in low]
        need(not missing, "missing palette hexes: " + ", ".join(missing))
        need(not bad, "legacy off-palette hexes: " + ", ".join(bad))

    def app_wiring():
        js = text("app.js")
        low = js.lower()
        need("./schedule.json" in low, "app.js does not reference ./schedule.json")
        need("fetch(" in low, "app.js has no fetch()")
        need("5000" in js and "30000" in js,
             "app.js missing the 5 s active / 30 s idle poll intervals")
        need("nextPollDelay" in js, "app.js missing the idle poll backoff helper")
        for state in STATES:
            need(state in js, "app.js missing state " + state)
        need("8766" not in js, "app.js references legacy port 8766")
        need("state.json" not in low, "app.js references legacy state.json")

    def no_external_resources():
        html = no_html_comments(text("index.html"))
        other = no_c_comments(text("style.css")) + "\n" + no_c_comments(text("app.js"))
        patterns = (
            r'<(?:link|script|img|iframe|source|embed)\b[^>]*\b(?:src|href)\s*=\s*["\']https?://',
            r'url\(\s*["\']?https?://',
            r'@import\b[^;]*https?://',
        )
        for pat in patterns:
            need(not re.search(pat, html, re.I), "external link in index.html: " + pat)
            need(not re.search(pat, other, re.I), "external CDN in style.css/app.js: " + pat)
        # Anchors may link only to the project repo (including paths inside
        # it, such as a public report under docs/) or the org page (the
        # footer Benthic Systems endorsement).
        for href in re.findall(r'<a\b[^>]*\bhref\s*=\s*["\']([^"\']+)["\']', html, re.I):
            clean = href.rstrip("/")
            need(not (href.lower().startswith(("http://", "https://"))
                      and clean != REPO_URL and not clean.startswith(REPO_URL + "/")
                      and clean != ORG_URL),
                 "external anchor other than the project repo: " + href)

    def readme():
        low = text("README.md").lower()
        for token in ("zerosail", "niizam", "github.com/niizam/serein",
                      "digitalisx64", "github.com/digitalisx64/digitalis",
                      "aosp berberis", "google", "live", "schedule", "closed"):
            need(token in low, "README.md missing: " + token)

    # ---------------------------------------------------------------- new ---

    def unique_ids():
        h = no_html_comments(text("index.html"))
        ids = re.findall(r'\bid\s*=\s*["\']([^"\']+)["\']', h, re.I)
        need(ids, "no ids found in index.html")
        dupes = sorted({i for i in ids if ids.count(i) > 1})
        need(not dupes, "duplicate ids: " + ", ".join(dupes))

    def role_img_names():
        h = no_html_comments(text("index.html"))
        tags = re.findall(r"<[a-z][^>]*\brole\s*=\s*[\"']img[\"'][^>]*>", h, re.I)
        need(tags, "no role=img elements found")
        for tag in tags:
            named = (re.search(r'\baria-label\s*=\s*["\'][^"\']*\S[^"\']*["\']', tag, re.I)
                     or re.search(r'\baria-labelledby\s*=\s*["\'][^"\']*\S[^"\']*["\']', tag, re.I))
            need(named, "role=img without accessible name: " + tag[:90])

    def skip_link_and_focus():
        h = no_html_comments(text("index.html"))
        skip = (re.search(r'<a\b[^>]*\bclass\s*=\s*["\'][^"\']*\bskip-link\b[^"\']*["\'][^>]*\bhref\s*=\s*["\']#main["\']', h, re.I)
                or re.search(r'<a\b[^>]*\bhref\s*=\s*["\']#main["\'][^>]*\bclass\s*=\s*["\'][^"\']*\bskip-link\b', h, re.I))
        need(skip, "skip link is not <a class=skip-link href=#main>")
        css = no_c_comments(text("style.css"))
        need(re.search(r"\.skip-link[^{]*:focus[^{]*\{", css, re.I),
             "no visible .skip-link:focus rule in style.css")
        need(re.search(r":focus-visible\s*\{", css, re.I),
             "no global :focus-visible outline rule in style.css")

    def live_regions():
        h = no_html_comments(text("index.html"))
        clock = re.search(r"<[^>]*\bid=[\"']hero-clock[\"'][^>]*>", h, re.I)
        need(clock, "no #hero-clock element")
        need("aria-live" not in clock.group(0).lower(), "#hero-clock still has aria-live")
        row = re.search(r'<[^>]*\bclass=["\'][^"\']*\bhero-state-row\b[^"\']*["\'][^>]*>', h, re.I)
        need(row, "no .hero-state-row element")
        need("aria-live" not in row.group(0).lower(), ".hero-state-row still has aria-live")
        ann = re.search(r"<[^>]*\bid=[\"']sr-announce[\"'][^>]*>", h, re.I)
        need(ann, "no #sr-announce element")
        tags = ann.group(0)
        need(re.search(r'\baria-live\s*=\s*["\']polite["\']', tags, re.I),
             "#sr-announce is not aria-live=polite")
        need(re.search(r'\baria-atomic\s*=\s*["\']true["\']', tags, re.I),
             "#sr-announce is not aria-atomic=true")
        need(re.search(r"\bsr-only\b", tags, re.I), "#sr-announce is not sr-only")
        countdown = re.search(r'<section\b[^>]*\bid=["\']countdown["\'][^>]*>(.*?)</section>',
                              h, re.S | re.I)
        need(countdown and "sr-announce" in countdown.group(1),
             "#sr-announce is not inside #countdown")

    def board_semantics():
        h = no_html_comments(text("index.html"))
        board = re.search(r'<[^>]*\bclass=["\'][^"\']*\bflight-board\b[^"\']*["\'][^>]*>', h, re.I)
        need(board, "no .flight-board element")
        need(re.search(r'\brole\s*=\s*["\']table["\']', board.group(0), re.I),
             ".flight-board has no role=table")
        need(re.search(r'\baria-label\s*=\s*["\'][^"\']*\S[^"\']*["\']', board.group(0), re.I),
             ".flight-board has no aria-label")
        head = re.search(r'<[^>]*\bclass=["\'][^"\']*\bboard-head\b[^"\']*["\'][^>]*>', h, re.I)
        need(head and re.search(r'\brole\s*=\s*["\']row["\']', head.group(0), re.I),
             ".board-head has no role=row")
        css = no_c_comments(text("style.css"))
        need(not re.search(r"\.flight-list\s*\{[^}]*overflow-y\s*:\s*auto", css, re.I),
             "schedule list still scrolls inside its own inner area")
        need(re.search(r"@media[^{]*max-width\s*:\s*600px", css, re.I),
             "no narrow-width schedule card breakpoint in style.css")
        cols = re.findall(r"<span\b[^>]*\brole\s*=\s*[\"']columnheader[\"'][^>]*>(.*?)</span>", h, re.I | re.S)
        labels = [bare(c).upper() for c in cols]
        need(labels == ["DIVE", "TRACK", "STATUS"],
             "schedule column headers are %r, expected DIVE/TRACK/STATUS" % labels)
        lst = re.search(r"<[^>]*\bid=[\"']flight-list[\"'][^>]*>", h, re.I)
        need(lst and re.search(r'\brole\s*=\s*["\']rowgroup["\']', lst.group(0), re.I),
             "#flight-list has no role=rowgroup")
        js = text("app.js")
        need(re.search(r"role\s*=\s*[\"']row[\"']", js), "app.js does not emit role=row")
        need(re.search(r"role\s*=\s*[\"']cell[\"']", js), "app.js does not emit role=cell")

    def head_metadata():
        m = re.search(r"<head\b[^>]*>(.*?)</head>", no_html_comments(text("index.html")),
                      re.S | re.I)
        need(m, "no <head> element")
        head = m.group(1)
        favicon = (
            re.search(r'<link\b[^>]*\brel\s*=\s*["\']icon["\'][^>]*\bhref\s*=\s*["\']data:image/svg\+xml,', head, re.I)
            or re.search(r'<link\b[^>]*\bhref\s*=\s*["\']data:image/svg\+xml,[^"\']*["\'][^>]*\brel\s*=\s*["\']icon["\']', head, re.I)
            or re.search(r'<link\b[^>]*\brel\s*=\s*["\']icon["\'][^>]*\bhref\s*=\s*["\'](?:\./)?assets/favicon\.svg["\']', head, re.I)
            or re.search(r'<link\b[^>]*\bhref\s*=\s*["\'](?:\./)?assets/favicon\.svg["\'][^>]*\brel\s*=\s*["\']icon["\']', head, re.I)
        )
        need(favicon, "no local favicon (data URI or ./assets/favicon.svg) in head")
        need(re.search(r'<meta\b[^>]*\bname\s*=\s*["\']theme-color["\'][^>]*\bcontent\s*=\s*["\']#101216["\']', head, re.I),
             "no theme-color #101216 meta")
        for prop in ("og:title", "og:description", "og:type"):
            need(re.search(r'<meta\b[^>]*\b(?:property|name)\s*=\s*["\']' + re.escape(prop) + r'["\']', head, re.I),
                 "no " + prop + " meta")
        need(re.search(r"<title>\s*ZEROSAIL, FGO on PC\s*</title>", head, re.I),
             "<title> is not the short ZEROSAIL, FGO on PC title")
        need(re.search(r'<meta\b[^>]*\bproperty\s*=\s*["\']og:title["\'][^>]*\bcontent\s*=\s*["\']ZEROSAIL, FGO on PC["\']', head, re.I)
             or re.search(r'<meta\b[^>]*\bcontent\s*=\s*["\']ZEROSAIL, FGO on PC["\'][^>]*\bproperty\s*=\s*["\']og:title["\']', head, re.I),
             "og:title does not match the short title")
        need(not re.search(r'\b(?:src|href)\s*=\s*["\']https?://', head, re.I),
             "external URL in head attribute")
        need(not re.search(r'\bcontent\s*=\s*["\']https?://', head, re.I),
             "external URL in head meta content")

    def schedule_parity():
        emb = embedded()
        live = json.loads(text("schedule.json"))
        need(emb.get("source") == "embedded-fallback", "embedded source != embedded-fallback")
        need(live.get("source") != "embedded-fallback", "schedule.json source is embedded-fallback")
        need(emb.get("generatedAt") == live.get("generatedAt"),
             "generatedAt differs between embedded and schedule.json")
        need(emb.get("announcement") == live.get("announcement"), "announcement differs")
        ee = events_of(emb, "embedded JSON")
        le = events_of(live, "schedule.json")
        need([e["id"] for e in ee] == [e["id"] for e in le], "event ids/order differ")
        for a, b in zip(ee, le):
            for key in ("state", "label", "note", "featured", "summary",
                        "outcome", "date", "durationSeconds"):
                need(a.get(key) == b.get(key),
                     "event %s %s differs" % (a["id"], key))
        ek = set(emb) - {"source"}
        lk = set(live) - {"source"}
        need(ek == lk, "top-level keys differ beyond source: %s" % sorted(ek ^ lk))
        for key in ek:
            need(emb.get(key) == live.get(key), "top-level %s differs beyond source" % key)

    def no_em_dashes():
        for name in ("index.html", "schedule.json", "README.md", "app.js",
                     "make_schedule.py", "build_public.py", "LICENSE"):
            p = BASE / name
            need(p.is_file(), "missing file for em-dash check: " + name)
            need(EM_DASH not in p.read_text(encoding="utf-8", errors="replace"),
                 name + " contains U+2014 em dash")

    def stage_rail():
        h = no_html_comments(text("index.html"))
        tracks = re.search(r'<section\b[^>]*\bid=["\']tracks["\'][^>]*>(.*?)</section>',
                           h, re.S | re.I)
        need(tracks, "no #tracks section")
        body = tracks.group(1)
        grid = body.find("track-grid")
        rail = body.find("p2-stage-rail")
        need(grid >= 0 and rail > grid, "#p2-stage-rail not inside #tracks after .track-grid")
        need(re.search(r'<[^>]*\bid=["\']p2-stage-title["\'][^>]*>', h, re.I),
             "no #p2-stage-title")
        need(re.search(r'<ol\b[^>]*\bclass=["\'][^"\']*\bstage-list\b[^"\']*["\'][^>]*\bid=["\']stage-list["\']', h, re.I)
             or re.search(r'<ol\b[^>]*\bid=["\']stage-list["\'][^>]*\bclass=["\'][^"\']*\bstage-list\b', h, re.I),
             "no ol.stage-list#stage-list")
        items = []
        for attrs, inner in re.findall(r"<li\b([^>]*)>(.*?)</li>", body, re.S | re.I):
            mid = re.search(r'\bdata-stage-id\s*=\s*["\']([^"\']+)["\']', attrs, re.I)
            if re.search(r"\bstage-item\b", attrs) and mid:
                items.append((mid.group(1), inner))
        need(len(items) == 3, "expected exactly 3 .stage-item li, got %d" % len(items))
        live_ids = [e["id"] for e in events_of(json.loads(text("schedule.json")), "schedule.json")
                    if e["id"].startswith("p2-")]
        need(live_ids == list(STAGE_IDS),
             "schedule p2 event ids %r != %r" % (live_ids, list(STAGE_IDS)))
        need([i for i, _ in items] == list(STAGE_IDS),
             "stage ids/order %r != %r" % ([i for i, _ in items], list(STAGE_IDS)))
        for sid, inner in items:
            need(re.search(r'\bclass=["\'][^"\']*\bstage-num\b', inner, re.I),
                 sid + " missing .stage-num")
            sbody = re.search(r'<[^>]*\bclass=["\'][^"\']*\bstage-body\b[^"\']*["\'][^>]*>(.*)',
                              inner, re.S | re.I)
            need(sbody, sid + " missing .stage-body")
            need(re.search(r'\bclass=["\'][^"\']*\bstage-label\b', sbody.group(1), re.I),
                 sid + " missing .stage-label")
            need(re.search(r'\bclass=["\'][^"\']*\bstage-note\b', sbody.group(1), re.I),
                 sid + " missing .stage-note")
            sstate = re.search(r'<[^>]*\bclass=["\'][^"\']*\bstage-state\b[^"\']*["\'][^>]*>(.*)',
                               inner, re.S | re.I)
            need(sstate, sid + " missing .stage-state")
            need(re.search(r'\bstatus-pill\b', sstate.group(1), re.I),
                 sid + " .stage-state missing .status-pill")
            need(re.search(r'\bstage-time\b', sstate.group(1), re.I),
                 sid + " .stage-state missing .stage-time")
        note = re.search(r'<p\b[^>]*\bclass=["\'][^"\']*\bstage-rail-note\b[^"\']*["\'][^>]*>(.*?)</p>',
                         body, re.S | re.I)
        need(note, "missing .stage-rail-note")
        note_text = bare(note.group(1)).lower()
        need("budget" in note_text or "time box" in note_text,
             "stage rail note does not explain the time budget")
        need("conditional" in note_text
             and ("starts only if" in note_text or "started only if" in note_text),
             "stage rail note does not mark later stages as conditional")
        need("stages 2 and 3" in note_text or "stage 3" in note_text,
             "stage rail note does not mark stages 2 and 3 as conditional")

    def part2_canonical_model():
        doc = json.loads(text("schedule.json"))
        events = events_of(doc, "schedule.json")
        p2 = [e for e in events if str(e["id"]).startswith("p2-")]
        need([e["id"] for e in p2] == list(STAGE_IDS),
             "Part 2 event ids %r != %r" % ([e["id"] for e in p2], list(STAGE_IDS)))
        by = {e["id"]: e for e in events}
        s1, s2, s3 = (by[i] for i in STAGE_IDS)
        need(s1["label"] == "Stage 1: try Android 17 with FGO", "Stage 1 label mismatch")
        need(s2["label"] == "Stage 2: switch on Digitalis", "Stage 2 label mismatch")
        need(s3["label"] == "Stage 3: measure battle frame times",
             "Stage 3 label mismatch")
        numbers = []
        for sid in STAGE_IDS:
            m = re.match(r"^Stage\s+(\d+):", by[sid]["label"])
            need(m, "Part 2 stage label missing number: " + sid)
            numbers.append(int(m.group(1)))
        need(numbers == [1, 2, 3], "Part 2 stage numbers %r != [1, 2, 3]" % numbers)
        need(s1["state"] == "SURFACED", "Stage 1 is not SURFACED")
        need(s2["state"] == "SURFACED", "Stage 2 is not SURFACED")
        need(s3["state"] == "SURFACED", "Stage 3 is not SURFACED")
        s1n = s1.get("note", "").lower()
        for token in ("16 kb", "4 kb", "tutorial battle", "frame-time or gauge claim"):
            need(token in s1n, "Stage 1 note missing: " + token)
        s2n = s2.get("note", "").lower()
        for token in ("g0-g6", "74", "51 memfd:exec", "bliss-seeded",
                      "no re-download", "rendered", "frame-time or gauge claim"):
            need(token in s2n, "Stage 2 note missing: " + token)
        need(s2.get("outcome") == "GO: all bring-up gates passed",
             "Stage 2 outcome is not the GO verdict")
        featured = [e["id"] for e in events if e.get("featured") is True]
        need(featured == ["p2-frame-gate"],
             "featured events %r != ['p2-frame-gate']" % featured)
        need(s3.get("durationSeconds") == 7200, "Stage 3 durationSeconds != 7200")
        need("target" not in s3 and "tMinusSeconds" not in s3,
             "surfaced measurement stage has a target/countdown")
        s3n = s3.get("note", "").lower()
        for token in ("counted measurement complete", "2340x1080",
                      "surfaceflinger --latency", "500 valid intervals",
                      "36.715", "37.585", "60.2 ms", "33.3 ms",
                      "fail", "median_b >= median_a", "confidence was separately amended",
                      "no fps or stable-30 claim"):
            need(token in s3n, "Stage 3 note missing: " + token)
        need(str(doc.get("announcement", "")).startswith("Part 2 measured"),
             "announcement does not keep the Part 2 measured message")
        old_id = "p2-" + "fgo" + "-dive"
        forbidden = (
            re.compile(re.escape(old_id), re.I),
            re.compile(r"\bstage\s+4\b", re.I),
            re.compile(r"\bstages?\s+2\s+to\s+4\b", re.I),
            re.compile(r"stage\s+3\s*:\s*install\s+fgo", re.I),
        )
        for name in ("index.html", "schedule.json", "app.js", "README.md",
                     "make_schedule.py", "build_public.py", "test_app.js",
                     "validate_site.py"):
            body = text(name)
            for pattern in forbidden:
                need(not pattern.search(body),
                     "stale Part 2 numbering in " + name + ": " + pattern.pattern)

    def dive_log():
        h = no_html_comments(text("index.html"))
        sec = re.search(r'<section\b[^>]*\bid=["\']dive-log["\'][^>]*>(.*?)</section>',
                        h, re.S | re.I)
        need(sec, "no #dive-log section")
        need(re.search(r'\baria-labelledby\s*=\s*["\']dive-log-title["\']',
                       h[max(0, h.find("dive-log") - 200):h.find("dive-log") + 200], re.I),
             "#dive-log has no aria-labelledby=dive-log-title")
        need(re.search(r'<h2\b[^>]*\bid=["\']dive-log-title["\']', h, re.I),
             "no h2#dive-log-title")
        need(re.search(r'<ol\b[^>]*\bid=["\']dive-log-list["\']', sec.group(1), re.I),
             "no ol#dive-log-list inside #dive-log")
        need(re.search(r'\bdive-log-item\b', sec.group(1), re.I),
             "no initial .dive-log-item in #dive-log")

    def app_hidden_pause():
        js = text("app.js")
        need(re.search(r"addEventListener\(\s*[\"']visibilitychange[\"']", js, re.I),
             "app.js has no visibilitychange listener")
        need(re.search(r"\bdocument\.hidden\b", js),
             "app.js does not check document.hidden")

    def app_demo_presets():
        js = text("app.js")
        low = js.lower()
        for preset in ("counting", "diving", "surfaced"):
            need(preset in low, "app.js missing demo preset " + preset)
        need("demo" in low, "app.js missing demo mode")
        need("DEMO" in js, "app.js has no DEMO badge text")
        need("data-mode" in js, "app.js does not set data-mode on the badge")
        need(not re.search(r"[\"']demo[\"']\s*:\s*[\"'][^\"']*LIVE", js),
             "demo mode maps to a LIVE badge")

    def app_feed_allowlist():
        js = text("app.js")
        strong = (
            re.search(r"startsWith\(\s*[\"']\./[\"']\s*\)", js)
            or re.search(r"indexOf\(\s*[\"']\./[\"']\s*\)\s*===?\s*0", js)
            or re.search(r"slice\(\s*0\s*,\s*2\s*\)\s*===?\s*[\"']\./[\"']", js)
        )
        helper = (re.search(r"function\s+\w*(?:safe|allow|valid|feed)\w*\s*\(", js, re.I)
                  and re.search(r"[\"']\./[\"']", js))
        need(strong or helper,
             "app.js has no allowlist that rejects feed URLs not starting with ./")

    def app_gauge_guard():
        js = text("app.js")
        need("goalProbability" in js and "bestValidP90" in js, "gauge fields missing in app.js")
        body = function_bodies(js).get("updateGauges") or js
        low = body.lower()
        need("source" in low, "gauge update does not require source")
        need("evidence" in low, "gauge update does not require evidence")

    def app_render_tick_split():
        js = text("app.js")
        bodies = function_bodies(js)
        tick = bodies.get("tickClocks")
        if tick is None:
            cands = [(n, b) for n, b in bodies.items() if "tick" in n.lower()]
            if not cands:
                cands = [(n, b) for n, b in bodies.items()
                         if ("tminus" in b.lower() or "flight-tminus" in b)
                         and ("clock" in b.lower() or "hero-clock" in b)]
            need(cands, "app.js has no separated 1 s clock tick function")
            tick = cands[0][1]
        need("innerHTML" not in tick, "tick function rewrites innerHTML")
        need(not re.search(r"\brender\s*\(", tick), "tick function calls the full render()")
        need("tminus" in tick.lower(), "tick function does not update .flight-tminus")
        need("clock" in tick.lower(), "tick function does not update the clock")
        feed = bodies.get("renderFeed")
        if feed is None:
            cands = [(n, b) for n, b in bodies.items()
                     if "feed" in n.lower() and "render" in n.lower()]
            if cands:
                feed = cands[0][1]
        if feed is None:
            cands = [(n, b) for n, b in bodies.items()
                     if re.search(r"\.innerHTML\s*=", b)
                     and ("list" in b.lower() or "flight-list" in b)]
            need(cands, "no function assigns the flight list innerHTML")
            feed = cands[0][1]
        need(re.search(r"\.innerHTML\s*=", feed),
             "renderFeed does not assign the flight list innerHTML")
        need("list" in feed.lower() or "flight-list" in feed,
             "renderFeed does not target the flight list")

    def app_announcer_stage_log():
        js = text("app.js")
        bodies = function_bodies(js)
        ann = [b for b in bodies.values() if "sr-announce" in b]
        need(ann, "app.js never references #sr-announce inside a function")
        need(any("textContent" in b for b in ann), "#sr-announce is not updated via textContent")
        need("data-stage-id" in js, "app.js does not target stage items by data-stage-id")
        need("stage-state" in js, "app.js does not update .stage-state")
        need("dive-log-list" in js, "app.js does not render into #dive-log-list")
        need("SURFACED" in js, "app.js does not handle SURFACED events for the dive log")

    def app_stage_time():
        js = text("app.js")
        need("formatDuration" in js, "app.js has no formatDuration helper")
        need("stageTimeParts" in js, "app.js has no stageTimeParts helper")
        need("stage-time" in js, "app.js does not render .stage-time")
        need("data-stage-clock" in js, "app.js has no ticking stage clock hook")
        bodies = function_bodies(js)
        tick = bodies.get("tickClocks") or js
        need("data-stage-clock" in tick, "tickClocks does not update stage clocks")
        need("textContent" in tick, "tickClocks does not update stage clocks via textContent")
        rail = bodies.get("updateStageRail") or js
        need("stageTimeHtml" in rail, "updateStageRail does not render stage time")

    def tooling_files():
        for name in ("make_schedule.py", "build_public.py"):
            p = BASE / name
            need(p.is_file(), "missing tool: " + name)
            src = p.read_text(encoding="utf-8", errors="replace")
            try:
                ast.parse(src)
            except SyntaxError as exc:
                need(False, name + " does not parse: " + str(exc))
        make_src = (BASE / "make_schedule.py").read_text(encoding="utf-8", errors="replace")
        need("argparse" in make_src, "make_schedule.py has no argparse")
        need("embedded-fallback" in make_src,
             "make_schedule.py does not mention the embedded fallback")
        net_import = r"^\s*(?:import|from)\s+(?:requests|urllib|aiohttp|httpx|socket)\b"
        need(not re.search(net_import, make_src, re.M),
             "make_schedule.py imports a network module")
        build_src = (BASE / "build_public.py").read_text(encoding="utf-8", errors="replace")
        need(not re.search(net_import, build_src, re.M),
             "build_public.py imports a network module")

    def readme_new_content():
        low = text("README.md").lower()
        for token in ("make_schedule.py", "build_public.py", "validate_site.py",
                      "test_app.js", "node test_app.js", "fonts/", "demo=counting",
                      "demo=diving", "demo=surfaced", "feed=", "source", "evidence",
                      "stage rail", "dive log", "hidden", "redact", "copy",
                      "print", "python validate_site.py"):
            need(token in low, "README.md missing: " + token)
        need("faq" in low or "glossary" in low, "README.md missing FAQ/glossary")
        need("how to help" in low or "help" in low, "README.md missing How to Help")

    def style_tokens():
        css = no_c_comments(text("style.css"))
        need(re.search(r"@media\s*\(prefers-reduced-motion\s*:\s*reduce\)", css, re.I),
             "no prefers-reduced-motion rule in style.css")
        need(not re.search(r"\.emblem\b", css, re.I), ".emblem rules remain in style.css")
        need(not re.search(r"background-attachment\s*:\s*fixed", css, re.I),
             "background-attachment: fixed remains in style.css")
        m = re.search(r"\.st-inflight\s*\{([^}]*)\}", css, re.I)
        need(m, "no .st-inflight rule in style.css")
        body = m.group(1).lower()
        need("amber" not in body and "red" not in body, ".st-inflight still uses amber/red")
        need("accent" in body or "art-" in body, ".st-inflight does not use accent/art tokens")

    def local_fonts():
        css = text("style.css")
        for family in ("Chakra Petch", "IBM Plex Sans", "IBM Plex Mono"):
            need(family in css, "style.css missing font family: " + family)
        for var in ("--display", "--sans", "--mono"):
            need(var + ":" in css, "style.css missing font variable: " + var)
        refs = re.findall(r"url\(\s*[\"']?([^\"')]+)[\"']?\s*\)", css, re.I)
        font_refs = [r.strip() for r in refs
                     if r.strip().lower().endswith((".woff2", ".ttf"))]
        need(font_refs, "no local font url() references in style.css")
        for ref in font_refs:
            need((BASE / ref.lstrip("./")).is_file(), "font url() target missing: " + ref)
        fdir = BASE / "fonts"
        need(fdir.is_dir(), "missing fonts directory")
        extra = []
        for p in fdir.rglob("*"):
            if p.is_file() and p.suffix.lower() in (".woff2", ".ttf"):
                rel = p.relative_to(fdir).as_posix()
                if rel not in ADOPTED_FONTS:
                    extra.append(rel)
        need(not extra, "unadopted font files: " + ", ".join(sorted(extra)))

    def faq_section():
        h = no_html_comments(text("index.html"))
        sec = re.search(r'<section\b[^>]*\bid=["\']faq["\'][^>]*>(.*?)</section>',
                        h, re.S | re.I)
        need(sec, "no #faq section")
        need(re.search(r'\baria-labelledby\s*=\s*["\']faq-title["\']',
                       sec.group(0)[:400], re.I), "#faq has no aria-labelledby=faq-title")
        need(re.search(r'<h2\b[^>]*\bid=["\']faq-title["\']', sec.group(1), re.I),
             "no h2#faq-title in #faq")
        need(re.search(r'\bclass=["\'][^"\']*\bfaq-list\b', sec.group(1), re.I),
             "#faq has no .faq-list")
        items = [(a, b) for a, b in re.findall(r"<details\b([^>]*)>(.*?)</details>",
                                               sec.group(1), re.S | re.I)
                 if re.search(r"\bfaq-item\b", a, re.I)]
        need(len(items) >= 8, "expected at least 8 .faq-item details, got %d" % len(items))
        faq_text = bare(sec.group(1)).lower()
        for kw in ("fps", "p90", "translator", "avd", "api 37", "surfaced",
                   "serein", "digitalis"):
            need(kw in faq_text, "FAQ missing topic: " + kw)
        need("cache" in faq_text or "lag" in faq_text,
             "FAQ missing hosted caching / lag note")
        need("five" in faq_text or "stale" in faq_text,
             "FAQ missing five-state / stale note")
        for attrs, inner in items:
            summary = re.search(r"<summary\b[^>]*>(.*?)</summary>", inner, re.S | re.I)
            need(summary and bare(summary.group(1)), "a .faq-item has empty/missing summary")
            para = re.search(r"<p\b[^>]*>(.*?)</p>", inner, re.S | re.I)
            need(para and bare(para.group(1)), "a .faq-item has empty/missing p")

    def help_section():
        h = no_html_comments(text("index.html"))
        sec = re.search(r'<section\b[^>]*\bid=["\']help["\'][^>]*>(.*?)</section>',
                        h, re.S | re.I)
        need(sec, "no #help section")
        need(re.search(r'\baria-labelledby\s*=\s*["\']help-title["\']',
                       sec.group(0)[:400], re.I), "#help has no aria-labelledby=help-title")
        need(re.search(r'<h2\b[^>]*\bid=["\']help-title["\']', sec.group(1), re.I),
             "no h2#help-title in #help")
        body = sec.group(1)
        low = bare(body).lower()
        need("evidence" in low, "#help does not point to the evidence method")
        need("500 valid frameready" not in low,
             "#help still repeats the 500-interval lab wording outside Evidence")
        need("data updates" in low or "never accept" in low,
             "#help does not say we never accept FGO data updates")
        for repo in ("github.com/niizam/serein", "github.com/digitalisx64/digitalis"):
            need(repo.lower() in low, "#help missing plain-text credit repo: " + repo)
        hrefs = re.findall(r'<a\b[^>]*\bhref\s*=\s*["\']([^"\']+)["\']', body, re.I)
        need(hrefs, "#help has no outbound links at all")
        for href in hrefs:
            need(href.rstrip("/") == REPO_URL,
                 "#help links somewhere other than the project repo: " + href)

    def public_source_privacy():
        h = no_html_comments(text("index.html"))
        sec = re.search(r'<section\b[^>]*\bid=["\']evidence["\'][^>]*>(.*?)</section>',
                        h, re.S | re.I)
        need(sec, "no #evidence section")
        body = sec.group(1)
        need(not re.search(r'<code\b[^>]*\bid=["\']ev-\d+["\']', body, re.I),
             "local evidence path list remains in the public source")
        need("data-copy-target" not in h, "copy-path buttons remain in index.html")
        need("class=\"copy-btn\"" not in h and "class='copy-btn'" not in h,
             "copy-btn button remains in index.html")
        users_re = "\\\\" + "Users" + "\\\\"
        root_name = "serein" + "-poc"
        path_re = re.compile(r"(?<![A-Za-z])[A-Za-z]:[\\/]|" + users_re + r"|/home/[A-Za-z0-9_-]+")
        for name in ("index.html", "style.css", "app.js", "schedule.json",
                     "README.md", "make_schedule.py", "build_public.py",
                     "validate_site.py", "test_app.js"):
            body = text(name)
            need(not path_re.search(body), "local drive/user path in " + name)
            need(root_name not in body.lower(), "private root name in " + name)
        js = text("app.js")
        need("navigator.clipboard" in js, "app.js has no navigator.clipboard helper")
        need("data-copy-target" in js, "app.js does not handle data-copy-target")

    def gauge_trend_note():
        h = no_html_comments(text("index.html"))
        sec = re.search(r'<section\b[^>]*\bid=["\']gauges["\'][^>]*>(.*?)</section>',
                        h, re.S | re.I)
        need(sec, "no #gauges section")
        note = (re.search(r'<p\b[^>]*\bclass=["\'][^"\']*\btrend-note\b[^"\']*["\'][^>]*\bid=["\']gauge-trend-note["\']', sec.group(1), re.I)
                or re.search(r'<p\b[^>]*\bid=["\']gauge-trend-note["\'][^>]*\bclass=["\'][^"\']*\btrend-note\b', sec.group(1), re.I))
        need(note, "no p.trend-note#gauge-trend-note in #gauges")

    def style_more():
        css = no_c_comments(text("style.css"))
        need(re.search(r"@media\s+print\b", css, re.I), "no @media print rule in style.css")
        need(re.search(r"\.copy-btn\b", css, re.I), "no .copy-btn rule in style.css")
        need(re.search(r"\.faq-item\b", css, re.I), "no .faq-item rule in style.css")
        need(re.search(r"\.trend-note\b", css, re.I), "no .trend-note rule in style.css")
        need(re.search(r"\.help-", css, re.I), "no .help-* rules in style.css")
        need(re.search(r"@media\s*\(prefers-reduced-motion\s*:\s*reduce\)", css, re.I),
             "no prefers-reduced-motion rule in style.css")

    def test_app():
        p = BASE / "test_app.js"
        need(p.is_file(), "missing test_app.js")
        src = p.read_text(encoding="utf-8", errors="replace")
        need(src.strip(), "test_app.js is empty")
        need(re.search(r"require\(\s*[\"']\./app\.js[\"']\s*\)", src),
             "test_app.js does not require ./app.js")
        node = shutil.which("node")
        if not node:
            return  # node unavailable: file presence checked, execution skipped
        env = dict(os.environ)
        env["PYTHONDONTWRITEBYTECODE"] = "1"
        try:
            proc = subprocess.run([node, "test_app.js"], cwd=str(BASE), env=env,
                                  capture_output=True, text=True, timeout=20)
        except subprocess.TimeoutExpired:
            need(False, "node test_app.js timed out after 20 s")
        need(proc.returncode == 0,
             "node test_app.js failed (rc=%d): %s" % (
                 proc.returncode, (proc.stderr or proc.stdout)[:300]))

    def license_file():
        p = BASE / "LICENSE"
        need(p.is_file(), "missing LICENSE")
        src = p.read_text(encoding="utf-8", errors="replace")
        need("MIT License" in src, "LICENSE has no MIT License heading")
        need("ZEROSAIL contributors" in src, "LICENSE missing copyright holder")
        need(all(ord(char) < 128 for char in src), "LICENSE is not pure ASCII")

    def assets_present():
        adir = BASE / "assets"
        need(adir.is_dir(), "missing assets directory")
        for name in ("og-card.png", "icon-180.png", "icon-512.png", "favicon.svg",
                     "benthic-systems-mark.png"):
            p = adir / name
            need(p.is_file(), "missing asset: " + name)
            need(p.stat().st_size > 0, "empty asset: " + name)

        def png_size(path, expected):
            data = path.read_bytes()
            need(data[:8] == b"\x89PNG\r\n\x1a\n", path.name + " is not a PNG")
            width = int.from_bytes(data[16:20], "big")
            height = int.from_bytes(data[20:24], "big")
            need((width, height) == expected,
                 "%s is %dx%d, expected %dx%d" % (
                     path.name, width, height, expected[0], expected[1]))

        png_size(adir / "og-card.png", (1200, 630))
        png_size(adir / "icon-180.png", (180, 180))
        png_size(adir / "icon-512.png", (512, 512))
        png_size(adir / "benthic-systems-mark.png", (32, 32))
        need("<svg" in (adir / "favicon.svg").read_text(
            encoding="utf-8", errors="replace").lower(), "favicon.svg has no <svg>")

    def public_head_metadata():
        h = no_html_comments(text("index.html"))
        m = re.search(r"<head\b[^>]*>(.*?)</head>", h, re.S | re.I)
        need(m, "no <head> element")
        head = m.group(1)
        need(re.search(r'<link\b[^>]*\brel\s*=\s*["\']apple-touch-icon["\'][^>]*\bhref\s*=\s*["\']\./assets/icon-180\.png["\']', head, re.I),
             "no apple-touch-icon ./assets/icon-180.png")
        need(re.search(r'<meta\b[^>]*\bname\s*=\s*["\']robots["\'][^>]*\bcontent\s*=\s*["\']index,\s*follow["\']', head, re.I),
             "no robots index,follow meta")
        need(re.search(r'<meta\b[^>]*\bproperty\s*=\s*["\']og:site_name["\'][^>]*\bcontent\s*=\s*["\']Benthic Systems["\']', head, re.I),
             "no og:site_name Benthic Systems")
        need(re.search(r'<meta\b[^>]*\bproperty\s*=\s*["\']og:image["\'][^>]*\bcontent\s*=\s*["\'](?:\./)?assets/og-card\.png["\']', head, re.I),
             "no og:image ./assets/og-card.png")
        need(re.search(r'<meta\b[^>]*\bproperty\s*=\s*["\']og:image:width["\'][^>]*\bcontent\s*=\s*["\']1200["\']', head, re.I),
             "no og:image:width 1200")
        need(re.search(r'<meta\b[^>]*\bproperty\s*=\s*["\']og:image:height["\'][^>]*\bcontent\s*=\s*["\']630["\']', head, re.I),
             "no og:image:height 630")
        need(re.search(r'<meta\b[^>]*\bname\s*=\s*["\']twitter:card["\'][^>]*\bcontent\s*=\s*["\']summary_large_image["\']', head, re.I),
             "no twitter:card summary_large_image")
        need(re.search(r'<meta\b[^>]*\bname\s*=\s*["\']twitter:image["\'][^>]*\bcontent\s*=\s*["\'](?:\./)?assets/og-card\.png["\']', head, re.I),
             "no twitter:image ./assets/og-card.png")

    def public_footer_disclaimer():
        h = no_html_comments(text("index.html"))
        m = re.search(r"<footer\b[^>]*>(.*?)</footer>", h, re.S | re.I)
        need(m, "no <footer> element")
        low = bare(m.group(1)).lower()
        need("benthic systems" in low, "footer missing Benthic Systems")
        need("not affiliated" in low, "footer missing not-affiliated notice")
        marks = ("type-moon", "lasengle", "aniplex", "fgo project")
        need(sum(1 for k in marks if k in low) >= 3, "footer missing trademark notice names")
        need("mit license" in low, "footer missing MIT License")
        need("sil ofl 1.1" in low or "sil ofl" in low, "footer missing SIL OFL notice")
        need("no game files" in low or "apks" in low, "footer missing no game files / APKs notice")
        need("readme.md" not in low, "footer still points to README.md")

    def org_endorsement():
        h = no_html_comments(text("index.html"))
        m = re.search(r"<footer\b[^>]*>(.*?)</footer>", h, re.S | re.I)
        need(m, "no <footer> element")
        link = re.search(r'<a\b[^>]*\bhref\s*=\s*["\']' + re.escape(ORG_URL)
                         + r'["\'][^>]*>(.*?)</a>', m.group(1), re.S | re.I)
        need(link, "footer has no Benthic Systems org link")
        img = re.search(r"<img\b[^>]*>", link.group(1), re.I)
        need(img, "org link contains no mark image")
        tag = img.group(0)
        need(re.search(r'\bsrc\s*=\s*["\']\./assets/benthic-systems-mark\.png["\']', tag, re.I),
             "org mark src is not ./assets/benthic-systems-mark.png")
        need(re.search(r'\balt\s*=\s*["\']Benthic Systems["\']', tag, re.I),
             "org mark alt is not Benthic Systems")
        need(re.search(r'\bwidth\s*=\s*["\']32["\']', tag, re.I)
             and re.search(r'\bheight\s*=\s*["\']32["\']', tag, re.I),
             "org mark lacks 32x32 width and height")
        need("Benthic Systems" in bare(link.group(1)),
             "org link text is not Benthic Systems")
        css = no_c_comments(text("style.css"))
        need(re.search(r"\.org-endorsement-mark\s*\{[^}]*width\s*:\s*32px", css, re.I),
             "no 32px .org-endorsement-mark rule in style.css")

    def masthead_state():
        h = no_html_comments(text("index.html"))
        need(re.search(r'\bid=["\']masthead-state["\']', h, re.I),
             "no id=masthead-state")
        need(not re.search(r"STATIC DRAFT", h, re.I), "STATIC DRAFT tag still present")

    def corrected_copy():
        low = no_html_comments(text("index.html")).lower()
        # The 500-interval floor and ANIM/WHOLE wording belong in Latest Evidence only.
        ev = re.search(r'<section\b[^>]*\bid=["\']evidence["\'][^>]*>(.*?)</section>',
                       no_html_comments(text("index.html")), re.S | re.I)
        need(ev, "no #evidence section")
        evlow = bare(ev.group(1)).lower()
        need("500 valid frameready" in evlow,
             "Latest Evidence missing the 500 frameReady sample floor")
        need("anim" in evlow and "whole dedup" in evlow,
             "Latest Evidence missing ANIM / WHOLE dedup floor")
        main_low = (low[:low.find('<section id="evidence"')]
                    + low[low.find('</section>', low.find('<section id="evidence"')):])
        need("dc zva" not in main_low, "DC ZVA lab wording is still outside Latest Evidence")
        need("figures we measure against" in low, "missing 'figures we measure against' wording")
        need("our own measurements" in low, "missing 'our own measurements' wording")
        need("official numbers" not in low, "old 'official numbers' wording remains")
        need("500 short intervals" not in low, "old '500 short intervals' wording remains")
        need("remind me later" not in low, "'Remind me later' label still present")
        need("performance research is paused for now" in low,
             "Part 1 card does not use public paused wording")
        need("resume performance research when work restarts" in low,
             "Part 1 NEXT line does not use public resume wording")
        need("the user" not in low and "user's" not in low and "go-ahead" not in low,
             "internal 'the user / go-ahead' wording remains in page copy")
        need("starting with jp first" not in low, "JP-first wording not updated")
        need("clearly explained" not in low, "old long title suffix remains")
        track_heads = re.search(r'<section\b[^>]*\bid=["\']tracks["\'][^>]*>(.*?)</section>',
                                no_html_comments(text("index.html")), re.S | re.I)
        need(track_heads and "jp server" in bare(track_heads.group(1)).lower()
             and "all servers" in bare(track_heads.group(1)).lower(),
             "JP-server explainer missing from the Main Quest section")
        sched = text("schedule.json").lower()
        need("8 and 6" in sched and "6-core" in sched, "A3 note not corrected")
        need("stopped early" not in sched, "A3 note still says the screen stopped early")
        need("50" in sched and ("no gain" in sched or "failed" in sched),
             "Serein note not corrected")
        need("dc zva" not in sched, "DC ZVA lab wording remains in schedule.json")

    def public_help_copy():
        h = no_html_comments(text("index.html"))
        sec = re.search(r'<section\b[^>]*\bid=["\']help["\'][^>]*>(.*?)</section>',
                        h, re.S | re.I)
        need(sec, "no #help section")
        low = bare(sec.group(1)).lower()
        need("never accept fgo data" in low, "#help missing never-accept FGO data rule")
        need("account" in low or "terms" in low or "credentials" in low,
             "#help missing account / ToS safety")
        help_html = sec.group(1)
        need(re.search(r'<a\b[^>]*\bhref\s*=\s*["\']' + re.escape(REPO_URL) + r'["\']',
                       help_html, re.I),
             "#help is missing a link to the ZEROSAIL repository")
        need("python validate_site.py" not in low,
             "#help still contains the private validator instruction")

    def evidence_summary():
        h = no_html_comments(text("index.html"))
        ev = re.search(r'<section\b[^>]*\bid=["\']evidence["\'][^>]*>(.*?)</section>',
                       h, re.S | re.I)
        need(ev, "no #evidence section")
        need(re.search(r'\bid=["\']evidence-summary["\']', ev.group(1), re.I),
             "no #evidence-summary inside #evidence")
        low = bare(ev.group(1)).lower()
        for token in ("public summary", "500 valid frameready", "12%", "45/100",
                      "60.2 ms", "a3", "serein"):
            need(token in low, "#evidence-summary missing: " + token)

    def css_public_rules():
        css = no_c_comments(text("style.css"))
        need(re.search(r'data-mode\s*=\s*["\']?demo["\']?', css, re.I),
             "no [data-mode=demo] rule in style.css")
        need(re.search(r"\.copy-btn\s*\{", css, re.I), "no .copy-btn rule in style.css")
        need(re.search(r"\.copy-btn\s*\{[^}]*(?:min-height|height)\s*:\s*44px",
                       css, re.I | re.S), "no 44px copy-btn touch target")
        need(re.search(r"\.evidence-summary\b", css, re.I),
             "no .evidence-summary style in style.css")

    def app_masthead_state():
        js = text("app.js")
        need("masthead-state" in js, "app.js does not update #masthead-state")

    def build_public_features():
        src = (BASE / "build_public.py").read_text(encoding="utf-8", errors="replace")
        for token in ("--public-url", "LICENSE", "assets/og-card.png",
                      "favicon.svg", "icon-180.png", "icon-512.png",
                      "benthic-systems-mark.png"):
            need(token in src, "build_public.py missing: " + token)

    def scan_public_tool():
        p = BASE / "scan_public.py"
        need(p.is_file(), "missing scan_public.py")
        try:
            ast.parse(p.read_text(encoding="utf-8", errors="replace"))
        except SyntaxError as exc:
            need(False, "scan_public.py does not parse: " + str(exc))

    def readme_public_content():
        low = text("README.md").lower()
        for token in ("license", "benthic systems", "benthic-systems/zerosail",
                      "--public-url", "scan_public.py", "og-card.png",
                      "500 valid", "frameready", "issue tracker", "fan project",
                      "not affiliated", "sil ofl 1.1", "gpl-3.0", "apache-2.0"):
            need(token in low, "README.md missing: " + token)

    qa.check("required files present", files_present)
    qa.check("brand ZEROSAIL / no VII emblem", brand)
    qa.check("required ids and classes", required_markup)
    qa.check("credits and FGO JP-first blurb", credits_and_blurb)
    qa.check("embedded JSON schema + states", embedded_schedule)
    qa.check("underwater dive copy", underwater_copy)
    qa.check("Part 2.5 codename TBA / Ordeal Call subtitle", part25)
    qa.check("tracks heading Main Quest", tracks_heading)
    qa.check("schedule.json schema + coverage", live_schedule)
    qa.check("credits absent from schedule.json", credits_not_in_schedule)
    qa.check("official palette / no legacy hexes", official_palette)
    qa.check("app.js feed wiring", app_wiring)
    qa.check("no external resource links / CDNs", no_external_resources)
    qa.check("README content", readme)
    qa.check("unique element ids", unique_ids)
    qa.check("role=img accessible names", role_img_names)
    qa.check("skip link and focus-visible styles", skip_link_and_focus)
    qa.check("live regions and polite announcer", live_regions)
    qa.check("flight board table semantics", board_semantics)
    qa.check("head metadata (icon / theme / OG)", head_metadata)
    qa.check("embedded / schedule.json parity", schedule_parity)
    qa.check("no em dashes in copy and scripts", no_em_dashes)
    qa.check("Part 2 stage rail", stage_rail)
    qa.check("Part 2 canonical 3-stage model", part2_canonical_model)
    qa.check("Surfaced dive log section", dive_log)
    qa.check("app.js hidden-tab pause", app_hidden_pause)
    qa.check("app.js demo presets and DEMO badge", app_demo_presets)
    qa.check("app.js feed allowlist", app_feed_allowlist)
    qa.check("app.js gauge guard", app_gauge_guard)
    qa.check("app.js render/tick split", app_render_tick_split)
    qa.check("app.js announcer, stage rail, dive log", app_announcer_stage_log)
    qa.check("app.js stage time budgets and live clocks", app_stage_time)
    qa.check("tool scripts present and parseable", tooling_files)
    qa.check("README new feature docs", readme_new_content)
    qa.check("style.css accessibility and tokens", style_tokens)
    qa.check("local fonts adopted set", local_fonts)
    qa.check("plain-language FAQ section", faq_section)
    qa.check("How to Help section", help_section)
    qa.check("public source privacy / no local paths", public_source_privacy)
    qa.check("gauge trend note", gauge_trend_note)
    qa.check("style.css FAQ / help / print rules", style_more)
    qa.check("test_app.js present and runnable", test_app)
    qa.check("MIT LICENSE file", license_file)
    qa.check("public brand assets present and valid", assets_present)
    qa.check("public head metadata (Benthic / OG / Twitter)", public_head_metadata)
    qa.check("public footer disclaimer and license", public_footer_disclaimer)
    qa.check("Benthic Systems org endorsement in footer", org_endorsement)
    qa.check("dynamic masthead state", masthead_state)
    qa.check("corrected public copy and schedule notes", corrected_copy)
    qa.check("public How to Help copy", public_help_copy)
    qa.check("public evidence summary", evidence_summary)
    qa.check("style.css public rules", css_public_rules)
    qa.check("app.js masthead-state update", app_masthead_state)
    qa.check("build_public.py hosted URL features", build_public_features)
    qa.check("scan_public.py tool", scan_public_tool)
    qa.check("README public-identity docs", readme_public_content)
    return qa.summary()


if __name__ == "__main__":
    sys.exit(main())
