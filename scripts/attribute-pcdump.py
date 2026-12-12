#!/usr/bin/env python
"""Attribute pcdump UnityMain samples (R64[16] = RIP) to DSOs via the maps
section pcdump prints first.

Usage: python scripts/attribute-pcdump.py <pcdump-output.txt>
       [--hist MODULE]... [--comm NAME] [--bin N] [--sub-bin N]
       [--top N] [--min-cum F] [--csv FILE]

Buckets: file-backed libs (basename), named/anonymous VMAs (Houdini's JIT
arenas appear as anon VMAs), and [unmapped]. Prints a %-table plus a
thread-state histogram (R = executing, S = parked while sampled).

--hist MODULE adds a hot-region histogram (spec: fps-fix-hunt-2-parts/
houdini-hot-regions.md §4): samples whose RIP lands in a mapping whose
path ends with MODULE are binned by module-relative offset (file offset +
in-mapping delta), first at --bin granularity (desc-count table with
cumulative %), then re-binned at --sub-bin granularity for every page up
to --min-cum cumulative share. --comm filters samples by thread comm
(default: all comms). --csv FILE writes the tables as CSV. JIT-arena
samples never enter --hist (module_offset requires a path); they stay in
the VMA table.
"""
import argparse
import collections
import csv
import re
import sys

MAPS_RE = re.compile(r"^([0-9a-f]+)-([0-9a-f]+)\s+(\S+)\s+(\S+)\s+(\S+)\s*(.*)$")
# Records are multi-line: header line, then a line carrying `] R64=[...]`.
REC_RE = re.compile(r"^SAMPLE (\d+) COMM (\S+) TID (\d+) STATE=(\S+)")


def parse(path):
    """Maps: (lo, hi, name, perm, offset). Samples: (rip, state, comm, tid)."""
    maps, samples = [], []
    cur = None
    for ln in open(path, encoding="utf-8", errors="replace"):
        m = MAPS_RE.match(ln)
        if m:
            maps.append(
                (int(m.group(1), 16), int(m.group(2), 16),
                 m.group(6).strip() or "[anon]", m.group(3),
                 int(m.group(4), 16))
            )
            continue
        rm = REC_RE.match(ln)
        if rm:
            cur = {"comm": rm.group(2), "tid": rm.group(3),
                   "state": rm.group(4)}
            continue
        if "R64=[" in ln and cur is not None:
            rm = re.search(r"R64=\[(.*?)\]", ln)
            if not rm:
                continue
            # Quoted hex strings: "0x7e26...", separated by ", ".
            regs = [x.strip().strip('"') for x in rm.group(1).split(",")]
            if len(regs) < 17:
                continue
            # x86_64 user_regs_struct: rip is index 16.
            rip = int(regs[16], 16)
            samples.append((rip, cur["state"], cur["comm"], cur["tid"]))
    return maps, samples


def attribute(rip, maps):
    for lo, hi, name, perm, off in maps:
        if lo <= rip < hi:
            return name, perm
    return "[unmapped]", "?"


def module_offset(rip, maps, mod):
    """Module-relative offset of rip in the first mapping whose path ends
    with mod; None when no mapping matches. First containing range wins."""
    for lo, hi, name, perm, off in maps:
        if lo <= rip < hi and name.endswith(mod):
            return off + (rip - lo)
    return None


def collect_offsets(samples, maps, mod, comm):
    offs = []
    for rip, st, c, tid in samples:
        if comm and c != comm:
            continue
        o = module_offset(rip, maps, mod)
        if o is not None:
            offs.append(o)
    return offs


def hist_table(offsets, size, top):
    """(rows, total): rows = (range_start, n, pct, cum_pct), desc count."""
    h = collections.Counter(o // size for o in offsets)
    total = sum(h.values())
    rows, cum = [], 0
    for b, n in h.most_common():
        cum += n
        rows.append((b * size, n, 100.0 * n / total, 100.0 * cum / total))
    return rows[:top], total


def sub_bin_rows(offsets, page, bin_size, sub_size):
    lo, hi = page * bin_size, (page + 1) * bin_size
    h = collections.Counter((o - lo) // sub_size for o in offsets if lo <= o < hi)
    total = sum(h.values())
    rows = [(lo + b * sub_size, n, 100.0 * n / total) for b, n in h.most_common()]
    return rows, total


def main():
    ap = argparse.ArgumentParser(description="pcdump RIP attribution + hot-region histograms")
    ap.add_argument("path")
    ap.add_argument("--hist", action="append", default=[], metavar="MODULE",
                    help="module path suffix to histogram (repeatable)")
    ap.add_argument("--comm", default=None, help="filter --hist samples by thread comm")
    ap.add_argument("--bin", type=int, default=4096, dest="bin_size")
    ap.add_argument("--sub-bin", type=int, default=256, dest="sub_bin")
    ap.add_argument("--top", type=int, default=15)
    ap.add_argument("--min-cum", type=float, default=0.80, dest="min_cum")
    ap.add_argument("--csv", default=None, metavar="FILE")
    args = ap.parse_args()

    maps, samples = parse(args.path)
    if not samples:
        print("attribute-pcdump: no R64 samples parsed")
        return 1

    csvf = open(args.csv, "w", encoding="utf-8", newline="") if args.csv else None
    csvw = csv.writer(csvf) if csvf else None
    if csvw:
        csvw.writerow(["kind", "module", "comm", "bin", "range_start", "n", "pct", "cum_pct"])

    by_comm = collections.defaultdict(collections.Counter)
    perms = {}
    states = collections.defaultdict(collections.Counter)
    for rip, st, comm, tid in samples:
        name, perm = attribute(rip, maps)
        base = name.split("/")[-1] or name
        by_comm[comm][base] += 1
        perms[base] = perm
        states[comm][st] += 1
    for comm in sorted(by_comm, key=lambda c: -sum(by_comm[c].values())):
        cnt = by_comm[comm]
        tot = sum(cnt.values())
        print(f"--- COMM {comm}: {tot} samples, "
              f"states={dict(states[comm].most_common())}")
        print(f"{'%':>6}  {'n':>5}  perms  dso")
        for name, c in cnt.most_common(args.top):
            print(f"{100 * c / tot:5.1f}%  {c:5d}  {perms[name]:<5} {name}")
            if csvw:
                csvw.writerow(["vma", "", comm, "", name, c,
                               round(100.0 * c / tot, 2), ""])

    for mod in args.hist:
        offsets = collect_offsets(samples, maps, mod, args.comm)
        if not offsets:
            print(f"--- HIST {mod}: no samples (comm={args.comm or 'all'})")
            continue
        rows, total = hist_table(offsets, args.bin_size, args.top)
        print(f"--- HIST {mod} comm={args.comm or 'all'}: {total} samples, "
              f"bin={args.bin_size}")
        print(f"{'range':>12}  {'n':>5}  {'%':>6}  {'cum%':>6}")
        for r0, n, pct, cum in rows:
            print(f"{r0:>12}  {n:5d}  {pct:6.2f}  {cum:6.2f}")
            if csvw:
                csvw.writerow(["hist", mod, args.comm or "", args.bin_size,
                               r0, n, round(pct, 2), round(cum, 2)])
        # Pages (desc count) whose cumulative share reaches --min-cum.
        h = collections.Counter(o // args.bin_size for o in offsets)
        pages, cum = [], 0
        for b, n in h.most_common():
            pages.append(b)
            cum += n
            if cum / total >= args.min_cum:
                break
        for page in pages:
            srows, stot = sub_bin_rows(offsets, page, args.bin_size, args.sub_bin)
            print(f"  -- sub-bin {args.sub_bin} of page {page * args.bin_size:#x} "
                  f"(n={stot}):")
            for r0, n, pct in srows[:args.top]:
                print(f"  {r0:>12}  {n:5d}  {pct:6.2f}")
                if csvw:
                    csvw.writerow(["subhist", mod, args.comm or "", args.sub_bin,
                                   r0, n, round(pct, 2), ""])
    if csvf:
        csvf.close()
        print(f"csv written: {args.csv}")
    return 0


if __name__ == "__main__":
    if len(sys.argv) < 2:
        print(__doc__)
        sys.exit(2)
    sys.exit(main())