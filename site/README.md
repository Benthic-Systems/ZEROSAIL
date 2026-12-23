# ZEROSAIL: landing page and live dive schedule

ZEROSAIL is an open-source fan project by Benthic Systems (github.com/Benthic-Systems, repo `Benthic-Systems/ZEROSAIL`). This is the landing page source in the `site/` folder of that repo: FGO (Fate/Grand Order) on PC, JP first now with other servers as a goal. It needs working sound and controls, and it runs in a small Android virtual machine (QEMU with WHPX, Windows' built-in virtualization) instead of a heavy commercial emulator.

This is a fan project, not affiliated with or endorsed by TYPE-MOON, Lasengle, Aniplex, the FGO Project or Google. No game files, APKs, account data or FGO data updates are included. Contact route: open an issue on `github.com/Benthic-Systems/ZEROSAIL` once issues are enabled.

Success means a steady 30 FPS (frames per second) in battle. For a scored window we require at least 500 valid `frameReady` intervals (ANIM and WHOLE dedup each >=500); the p90 is the time 9 out of 10 frames beat. The target is <= 33.3 ms. These are our own measurements, not figures from other tools: 10% (range 6-25) confidence, updated 2026-12-16 from prev 12% (-2 pts) under separate approved amendment (Option 1, Conflict A/B resolved), 45/100 score, a 60.2 ms baseline, and a derived 44.7% reduction to close.

When nothing is scheduled the hero reads DOCK QUIET; the five feed states are QUEUED, COUNTING, DIVING, SURFACED and STALE.

## Track naming

Each track pairs an FGO story chapter name with a project codename (the technology being tried). The Part numbers follow FGO's main-story chapters.

| Part | Codename | What it is |
|---|---|---|
| Part 1 | ZEROSAIL | Daily setup: Bliss Android 12 with Houdini in a QEMU/WHPX virtual machine. A3 screened 8 and 6 virtual CPUs; 8 did not beat the 6-core default, so screening stopped and 6 cores stayed the daily default. Canonical numbers unchanged. |
| Part 1.5 (Epic of Remnant) | Serein | Closed Android 11 A/B test from the Serein/Digitalis fork (Digitalis's heavy optimizer ported into Serein). GATE FAIL / NO-CLAIM: the A/B showed no gain at about 50 ms p90, above the 33.3 ms target, so we make no performance claim. Credit: niizam (`github.com/niizam/serein`), GPL-3.0. |
| Part 2 (Cosmos in the Lostbelt) | Digitalis | Active: our own small Android 17 (API level 37) test device, an AVD (Android Virtual Device), with a switchable Digitalis translator. Stage 1 surfaced: the 16 KB image was blocked by a loader page-size mismatch, and the 4 KB API 37 fallback reached a rendered tutorial battle. Stage 2 surfaced GO: all bring-up gates G0-G6 passed, pinned FGO install and reach-battle were verified, and the Bliss-seeded save loaded with no re-download and rendered a free-quest attack. Stage 3 (measure battle frame times) counted complete at 2340x1080 with frozen verdict FAIL (median_B >= median_A; Arm A 36.715 ms, Arm B 37.585 ms), and a separate matched 1024x768 counted study also FAIL (37.335 ms vs 37.905 ms); confidence updated 2026-12-16 from 12% to 10% (-2 pts) under separate approved amendment (Option 1, Conflict A/B resolved), range 6-25, score 45/100, 60.2 ms baseline and <=33.3 ms target otherwise unchanged, no FPS claim. A separate ZEROSAIL display/rate-target isolation counted Legs A/B found Leg B at 27.5 to 28.5 unique frames per second in every counted B window (at most 35 per second), against an A control at 29 to 30 per second; a verified 144 Hz mode alone is insufficient on this stack, with no translator cause claimed (public report under `docs/experiments/`). A scoped LDPlayer fps-flip comparator confirmed frame production follows the 144/60 fps setting on that seeded instance (public report under `docs/experiments/comparators/`). Credit: DigitalisX64 (github.com/DigitalisX64/digitalis), Apache-2.0, built on AOSP Berberis; not endorsed by Google. |
| Part 2.5 (Ordeal Call) | TBA | Reserved follow-on phase. "Ordeal Call" is the story chapter name, not a codename. |

## Files

| File | Purpose |
|---|---|
| `index.html` | Page shell, tracks, gauges, stage rail, dive log, FAQ, help, evidence summary, footer disclaimer and the embedded fallback schedule |
| `style.css` | Dark theme, local fonts, focus styles, print and mobile rules, no external assets |
| `fonts/` | Only the adopted font files and their SIL OFL 1.1 licenses |
| `assets/` | Public social assets: `og-card.png` (1200 x 630), `icon-180.png`, `icon-512.png`, `favicon.svg`, and `benthic-systems-mark.png` (Benthic Systems organization mark for the footer endorsement, see below) |
| `app.js` | Dive loader and renderer, copy buttons, hidden-tab pause, demo presets; exports pure helpers under Node |
| `schedule.json` | The live schedule source (`dive-schedule/v1`): Part 2 stages (Stage 1, Stage 2 and Stage 3 surfaced), the matched 1024x768 counted study and the LDPlayer comparator (both surfaced), the counted display/rate-target isolation Legs A/B (surfaced), Part 1 and 1.5 surfaced history, Part 2.5 reserved |
| `make_schedule.py` | Operator helper that edits `schedule.json` and the embedded fallback together |
| `build_public.py` | Hosted-safe static build with redaction and optional absolute social URLs |
| `validate_site.py` | QA checks, run with `python -B validate_site.py` |
| `scan_public.py` | Offline pre-publish leak scan, run with `python -B scan_public.py <dist> --strict` |
| `test_app.js` | Node tests for pure helpers, run with `node test_app.js` |
| `LICENSE` | MIT License for the page code and text (fonts remain SIL OFL 1.1) |
| `README.md` | This file |

The footer endorsement mark (`assets/benthic-systems-mark.png`, a 32 x 32 PNG shown at 32 CSS px) is the approved Variant A (seabed-floor) Benthic Systems organization mark, mark only (Pale Ice on ink), copied from `revision-a-seabed-mark-tile-32.png` (SHA-256 `54fcc709d81deafe11bbbf92310daba18915a1f1412b6239692191ea77261c7b`) in the approved Variant A revision assets. The footer links it to `github.com/Benthic-Systems`. This is an organization endorsement only: the ZEROSAIL project wordmark, the site accent cyan `#5EC5D6`, the tracks, gauges and schedule are unchanged, and the mark does not imply an official FGO or company product.

## Typography

The brand fonts are bundled locally in `fonts/` (no CDN or network request):

- Display, wordmark, and headings: **Chakra Petch** 600
- Body and interface text: **IBM Plex Sans** (variable)
- Telemetry, numbers, and code: **IBM Plex Mono** 400/500

Only these adopted files live in `fonts/`: `chakra-petch-latin-600.woff2`, `ibm-plex-sans-latin-var.woff2`, `ibm-plex-mono-latin-400.woff2`, `ibm-plex-mono-latin-500.woff2`, the matching TTF sources in `fonts/ttf/`, and the SIL OFL 1.1 license texts. The candidate comparison was removed after the decision.

## Preview

Preview locally from the `site` folder with a static server, for example `python -m http.server 8088 --bind 127.0.0.1 --directory site`. The committed source contains no local file paths; the page shows a public evidence summary.

- Over HTTP the widget fetches `./schedule.json` with `cache: no-store` every 5 s and shows the `LIVE FEED` badge. A stalled fetch is aborted after 4 s via `AbortController`.
- Polling and the 1 s clock pause while the tab is hidden (`visibilitychange` / `document.hidden`) and refresh on return. The feed stamp reports the age of the schedule document itself from its `generatedAt` (for example `schedule 6 d old`), not how long ago the page fetched it. Fetch time appears only as a labeled fallback (`checked Xs ago`) when the document has no valid `generatedAt` (missing or malformed, including impossible calendar dates such as February 30); the tooltip shows the document timestamp and the last check time, or the last check time alone in that fallback, and never an invalid raw timestamp. Timestamps are validated as strict ISO 8601 date-times with a timezone, so `Date.parse` normalization cannot turn an invalid date into a valid one. Fractional seconds beyond milliseconds are ignored rather than rounded, and a `-00:00` offset (unknown local offset) is rejected. A `generatedAt` in the future is reported as `timestamp ahead` rather than shown as fresh.
- On a static host, `cache: no-store` cannot bypass a CDN cache, so a hosted copy can lag. Cloudflare Pages with an `_headers` rule serving `no-store` for `schedule.json` avoids most of that delay; GitHub Pages may cache for longer.
- On fetch or parse failure it falls back to the embedded `<script id="schedule-data">` JSON and shows `OFFLINE · EMBEDDED`. Over `file://` it starts in that fallback mode.
- `?feed=` accepts only relative `./...` paths; absolute or network URLs are rejected. `?poll=<seconds>` changes the interval, and the hint text reflects it.
- Demo presets `?demo=counting`, `?demo=diving`, and `?demo=surfaced` are preview only: the badge reads DEMO, never LIVE, and the gauges are untouched.
- Gauges move from a schedule only when `source` and `evidence` are supplied for `goalProbability` / `bestValidP90`. Otherwise the canonical numbers in `index.html` stand.

## Live schedule schema: `dive-schedule/v1`

```json
{
  "schema": "dive-schedule/v1",
  "generatedAt": "2026-12-15T09:00:00Z",
  "source": "zerosail-live-schedule",
  "announcement": "Dock quiet. No dive scheduled.",
  "events": [
    {
      "id": "p2-a37-image-audit",
      "label": "Stage 1: try Android 17 with FGO",
      "track": "Part 2: Digitalis",
      "durationSeconds": 5400,
      "state": "QUEUED",
      "note": "..."
    }
  ]
}
```

Optional document fields: `goalProbability: {point, low, high}` and `bestValidP90: {valueMs, targetMs}` update the gauges only when each also has `source` and `evidence`. Otherwise the canonical numbers stand (10% / range 6-25, 45/100, 60.2 ms to <=33.3 ms). Confidence updated 2026-12-16: 12% -> 10% (-2 pts) under separate approved amendment (Option 1, Conflict A/B resolved).

Event fields:

- `id`, `label`, `track`: identity and group shown in the board.
- `target`: an absolute ISO-8601 time. It wins when present, and invalid values fall back to `tMinusSeconds`.
- `tMinusSeconds`: a relative countdown anchored to `generatedAt` when it is a valid strict ISO 8601 timestamp (or the receive time otherwise), so a polled schedule does not reset the clock and an invalid timestamp cannot anchor it. An event's absolute `target` is used only when it is valid; otherwise the relative countdown applies.
- `durationSeconds`: an optional planned dive length.
- `state`: `QUEUED | COUNTING | DIVING | SURFACED | STALE`. Older state names from other feeds are mapped onto these five when the page reads the file.
- `stale`: a boolean that forces the STALE styling.
- `note`: a short description shown for the current dive.
- `date`: optional human-readable date or period, shown only in the surfaced dive log.
- `outcome`: optional short verdict, shown next to the date in the surfaced dive log.
- `featured`: optional boolean; when the dock is quiet the hero prefers the featured event, then falls back to the first event.

The hero picks DIVING first, then COUNTING, then the nearest target; when the dock is quiet it prefers the event marked `featured: true` (Stage 3), then falls back to the first event.

The Surfaced Dive Log lists the surfaced Part 2 stages (Stage 1 try Android 17 with FGO, Stage 2 switch on Digitalis and Stage 3 measure battle frame times), the matched 1024x768 counted study, the LDPlayer comparator and the counted display/rate-target isolation Legs A/B alongside the earlier completed dives: the Part 1 baseline measurement, the 4 versus 6 CPU screening and its matched follow-up, and the Serein baseline scout and native-Windows screening. Each card shows the track, a date or period when one is recorded, an outcome and a short factual note. Screening-only and below-floor results are labeled as such; none of them changes a gauge number.

## How to schedule a dive

`make_schedule.py` validates the state, updates `schedule.json` and the embedded fallback together, and keeps `generatedAt` current. Examples:

```bash
python make_schedule.py --id p2-frame-gate --state COUNTING --in 600 --announce "Dive starting soon."
python make_schedule.py --id p2-frame-gate --state DIVING --in 1800
```

Hand-editing `schedule.json` still works: keep `generatedAt` current and the embedded copy in sync except for `source`. The page picks up changes within 5 s locally; a hosted copy updates on deploy and may be cached.

## Accessibility and page features

- The Part 2 stage rail follows the 3-stage schedule ids `p2-a37-image-audit`, `p2-digitalis-overlay`, `p2-frame-gate`; stages are not marked done without evidence.
- Each stage shows a time element. Active stages with a real target tick a countdown ("starts in" for COUNTING, "time box left" for DIVING); queued conditional stages show their `durationSeconds` as a budget; each starts only if the earlier stage passes. A queued stage is never given a start time.
- The Surfaced Dive Log lists SURFACED events, and a trend note says when no trend is recorded.
- Keyboard users get a skip link and visible focus styles; polite live regions announce state changes, not the ticking clock. The board uses table roles, the masthead state tag tracks the hero, and motion respects reduced-motion settings. Print styles are included.
- The plain-language FAQ (`#faq`) covers FPS, p90, translator, AVD / API 37, dive states, Serein vs Digitalis and hosted caching.
- How to Help (`#help`) covers the 500 valid `frameReady` interval method, the rule that we never accept FGO data updates, account and terms safety, credit repos as plain code, and the public issue tracker path. No external links.
- The evidence section is a public summary with the method, sample floor, canonical numbers, A3 and Serein verdicts. No local file paths are published. The app still includes a clipboard helper for optional operator use, and the hosted build removes any copy buttons.
- The masthead state tag follows the hero, and the footer carries the fan-project disclaimer, trademark names, MIT license line and OFL font notice.

## Hosted build and checks

`python -B build_public.py --out <dist>` copies a safe static build to `--out` (default `public` under the site directory). It copies only `index.html`, `style.css`, `app.js`, `schedule.json`, `LICENSE`, the adopted fonts and OFL licenses, and the public assets. It redacts drive-letter paths, `file://` references and internal tokens, removes any evidence copy buttons, and excludes python tools, markdown docs, preview folders, unused fonts and build directories.

Pass `--public-url https://benthic-systems.github.io/ZEROSAIL/` to inject a canonical link, `og:url`, an absolute `og:image` pointing at `assets/og-card.png`, OG image dimensions, a `summary_large_image` Twitter card and the matching Twitter image. Use `--check` to verify an existing build without writing.

Before publishing, run `python -B scan_public.py <dist> --strict` (offline leak scan; exit 0 required). GitHub Pages is the default host for the repo under `site/`; Cloudflare Pages with a `no-store` header on `schedule.json` is the option if fast schedule updates matter.

## Tests

- `python validate_site.py` (56 checks) must pass. Use `python -B validate_site.py` to avoid bytecode files.
- `node test_app.js` runs Node tests for the pure helpers exported by `app.js`.

## Credits and license

Page code and text: MIT License, see `LICENSE`. Fonts: SIL OFL 1.1, see `fonts/OFL-ChakraPetch.txt` and `fonts/OFL-IBMPlex.txt`. The external projects keep their own licenses: Serein is GPL-3.0, Digitalis is Apache-2.0.

- **Serein**: niizam (`github.com/niizam/serein`), the external fork used for the closed Part 1.5 A/B test.
- **Digitalis**: DigitalisX64 (github.com/DigitalisX64/digitalis), built on AOSP Berberis, the external Part 2 translator; not endorsed by Google.
