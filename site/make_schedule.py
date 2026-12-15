#!/usr/bin/env python3
"""Operator helper for updating the ZEROSAIL live dive schedule.

Standard library only, Python 3.8+. No network access. This helper is meant to
stay out of the public hosted build.

It edits schedule.json and the embedded <script id="schedule-data"> JSON in
index.html together, so the page keeps working both over HTTP and via file://.
The embedded copy is identical to schedule.json except that its "source" field
is "embedded-fallback". Both files are written atomically.

Examples:
  python make_schedule.py --id p2-frame-gate --state COUNTING --in 120 --announce "Dive starting"
  python make_schedule.py --id p2-frame-gate --target 2026-12-15T10:00:00Z
  python make_schedule.py --id a3-smp8-smp6 --state SURFACED --note "Finished"
  python make_schedule.py --announce "Dock quiet" --dry-run
"""

import argparse
import json
import os
import re
import sys
import tempfile
from datetime import datetime, timezone

SCHEMA = "dive-schedule/v1"
EMBEDDED_SOURCE = "embedded-fallback"
DEFAULT_SITE_DIR = os.path.dirname(os.path.abspath(__file__))

# The id attribute may appear before or after the type attribute; only the
# literal id="schedule-data" is required inside the opening tag.
EMBEDDED_RE = re.compile(
    r"(?P<open><script\b(?=[^>]*\s+id\s*=\s*[\"']schedule-data[\"'])[^>]*>)"
    r"(?P<body>.*?)"
    r"(?P<close></script\s*>)",
    re.S | re.I,
)


class ScheduleError(Exception):
    """A clear, operator-facing failure."""


def non_negative_int(value):
    try:
        number = int(value)
    except (TypeError, ValueError):
        raise argparse.ArgumentTypeError("--in must be a non-negative integer")
    if number < 0:
        raise argparse.ArgumentTypeError("--in must be a non-negative integer")
    return number


def parse_iso(value, flag):
    text = str(value).strip()
    if not text:
        raise ScheduleError(flag + " must not be empty")
    candidate = text[:-1] + "+00:00" if text.endswith("Z") else text
    try:
        datetime.fromisoformat(candidate)
    except (TypeError, ValueError):
        raise ScheduleError(flag + " is not a valid ISO-8601 time: " + text)
    return text


def utc_now_iso():
    return datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")


def read_text(path):
    try:
        with open(path, "r", encoding="utf-8") as handle:
            return handle.read()
    except FileNotFoundError:
        raise ScheduleError("missing file: " + str(path))
    except OSError as exc:
        raise ScheduleError("cannot read " + str(path) + ": " + str(exc))


def load_json(path):
    text = read_text(path)
    try:
        return json.loads(text)
    except ValueError as exc:
        raise ScheduleError("invalid JSON in " + str(path) + ": " + str(exc))


def available_ids(events):
    return [str(ev.get("id", "")) for ev in events if isinstance(ev, dict)]


def load_schedule(path):
    doc = load_json(path)
    if not isinstance(doc, dict) or doc.get("schema") != SCHEMA:
        raise ScheduleError(str(path) + " must be a " + SCHEMA + " document")
    events = doc.get("events")
    if not isinstance(events, list) or not events:
        raise ScheduleError(str(path) + " must contain a non-empty events list")
    return doc


def embedded_match(html):
    match = EMBEDDED_RE.search(html)
    if not match:
        raise ScheduleError('index.html has no <script id="schedule-data"> block')
    try:
        json.loads(match.group("body"))
    except ValueError as exc:
        raise ScheduleError("embedded schedule-data JSON is malformed: " + str(exc))
    return match


def build_parser():
    parser = argparse.ArgumentParser(
        description="Update the ZEROSAIL dive schedule and its embedded fallback copy."
    )
    parser.add_argument(
        "--site-dir", default=DEFAULT_SITE_DIR, metavar="PATH",
        help="site directory (default: the directory containing this script)",
    )
    parser.add_argument(
        "--id", metavar="EVENT_ID",
        help="event id to update (required for event changes)",
    )
    parser.add_argument(
        "--state", choices=("QUEUED", "COUNTING", "DIVING", "SURFACED", "STALE"),
        help="set the event state",
    )
    parser.add_argument(
        "--in", dest="in_sec", type=non_negative_int, metavar="SECONDS",
        help="set a relative countdown (tMinusSeconds) and remove target",
    )
    parser.add_argument(
        "--target", metavar="ISO8601",
        help="set an absolute ISO-8601 target and remove tMinusSeconds",
    )
    parser.add_argument("--note", metavar="TEXT", help="replace the event note")
    parser.add_argument(
        "--announce", metavar="TEXT", help="replace the top-level announcement",
    )
    parser.add_argument(
        "--generated-at", metavar="ISO",
        help="override generatedAt (default: now, UTC); always refreshed on update",
    )
    parser.add_argument(
        "--dry-run", action="store_true",
        help="show the change summary without writing any files",
    )
    return parser


def apply_changes(doc, args):
    events = doc["events"]
    event_requested = any(value is not None for value in (
        args.state, args.in_sec, args.target, args.note,
    ))

    if event_requested and not args.id:
        raise ScheduleError(
            "--id is required for event changes; available ids: " +
            ", ".join(available_ids(events))
        )
    if args.in_sec is not None and args.target is not None:
        raise ScheduleError("--in and --target cannot be used together")

    target_event = None
    if args.id:
        target_event = next(
            (ev for ev in events if isinstance(ev, dict) and str(ev.get("id")) == args.id),
            None,
        )
        if target_event is None:
            raise ScheduleError(
                "unknown --id " + args.id + "; available ids: " +
                ", ".join(available_ids(events))
            )

    changes = []
    if args.in_sec is not None:
        if "target" in target_event:
            changes.append(("target", target_event.pop("target"), "<removed>"))
        changes.append(("tMinusSeconds", target_event.get("tMinusSeconds"), args.in_sec))
        target_event["tMinusSeconds"] = args.in_sec

    if args.target is not None:
        parse_iso(args.target, "--target")
        if "tMinusSeconds" in target_event:
            changes.append(("tMinusSeconds", target_event.pop("tMinusSeconds"), "<removed>"))
        changes.append(("target", target_event.get("target"), args.target))
        target_event["target"] = args.target

    if args.state is not None:
        changes.append(("state", target_event.get("state"), args.state))
        target_event["state"] = args.state

    if args.note is not None:
        changes.append(("note", target_event.get("note"), args.note))
        target_event["note"] = args.note

    if args.announce is not None:
        changes.append(("announcement", doc.get("announcement"), args.announce))
        doc["announcement"] = args.announce

    generated = utc_now_iso() if args.generated_at is None else parse_iso(args.generated_at, "--generated-at")
    changes.append(("generatedAt", doc.get("generatedAt"), generated))
    doc["generatedAt"] = generated
    return changes


def print_summary(changes, args):
    if args.id:
        print("Event: " + args.id)
    if changes:
        print("Changes:")
        for field, old, new in changes:
            print("  " + field + ": " + repr(old) + " -> " + repr(new))
    else:
        print("Changes: none")


def write_atomic(path, text):
    directory = os.path.dirname(os.path.abspath(path)) or "."
    handle_fd, tmp_path = tempfile.mkstemp(prefix=".schedule-", suffix=".tmp", dir=directory)
    try:
        with os.fdopen(handle_fd, "w", encoding="utf-8", newline="") as handle:
            handle.write(text)
        os.replace(tmp_path, path)
    except Exception:
        try:
            os.remove(tmp_path)
        except OSError:
            pass
        raise


def replace_embedded(html, match, schedule_doc):
    embedded = dict(schedule_doc)
    embedded["source"] = EMBEDDED_SOURCE
    body = json.dumps(embedded, indent=2, ensure_ascii=False)

    original = match.group("body")
    lead = re.match(r"\s*", original).group(0)
    trail = re.search(r"\s*$", original).group(0)
    new_inner = lead + body + trail

    try:
        parsed = json.loads(new_inner)
    except ValueError as exc:
        raise ScheduleError("new embedded JSON failed to parse: " + str(exc))
    if parsed != embedded:
        raise ScheduleError("new embedded JSON does not match schedule.json")

    return html[:match.start("body")] + new_inner + html[match.end("body") :]


def verify(schedule_path, index_path):
    doc = load_schedule(schedule_path)
    match = embedded_match(read_text(index_path))
    embedded = json.loads(match.group("body"))
    expected = dict(doc)
    expected["source"] = EMBEDDED_SOURCE
    if embedded != expected:
        raise ScheduleError("verification failed: embedded copy differs from schedule.json")


def main(argv=None):
    parser = build_parser()
    args = parser.parse_args(argv)

    try:
        if all(value is None for value in (
            args.state, args.in_sec, args.target, args.note, args.announce,
        )):
            raise ScheduleError(
                "at least one of --state, --in, --target, --note, --announce is required"
            )

        schedule_path = os.path.join(args.site_dir, "schedule.json")
        index_path = os.path.join(args.site_dir, "index.html")

        doc = load_schedule(schedule_path)
        html = read_text(index_path)
        embedded_match(html)  # fail closed if the current embedded JSON is malformed

        changes = apply_changes(doc, args)
        print_summary(changes, args)

        if args.dry_run:
            print("Dry run: no files written.")
            return 0

        schedule_text = json.dumps(doc, indent=2, ensure_ascii=False) + "\n"
        new_html = replace_embedded(html, embedded_match(html), doc)

        write_atomic(schedule_path, schedule_text)
        try:
            write_atomic(index_path, new_html)
        except Exception:
            raise ScheduleError("index.html update failed; schedule.json was already written")

        verify(schedule_path, index_path)
        print("Updated schedule.json and the embedded fallback in index.html.")
        return 0
    except ScheduleError as exc:
        print("ERROR: " + str(exc))
        return 1


if __name__ == "__main__":
    sys.exit(main())
