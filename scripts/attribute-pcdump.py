#!/usr/bin/env python
"""Attribute pcdump UnityMain samples (R64[16] = RIP) to DSOs via the maps
section pcdump prints first.

Usage: python scripts/attribute-pcdump.py <pcdump-output.txt>

Buckets: file-backed libs (basename), named/anonymous VMAs (Houdini's JIT
arenas appear as anon VMAs), and [unmapped]. Prints a %-table plus a
thread-state histogram (R = executing, S = parked while sampled).
"""
import collections
import re
import sys

MAPS_RE = re.compile(r"^([0-9a-f]+)-([0-9a-f]+)\s+(\S+)\s+(\S+)\s+(\S+)\s*(.*)$")
# Records are multi-line: header line, then a line carrying `] R64=[...]`.
REC_RE = re.compile(r"^SAMPLE (\d+) COMM (\S+) TID (\d+) STATE=(\S+)")


def main(path):
    maps, samples = [], []
    cur = None
    for ln in open(path, encoding="utf-8", errors="replace"):
        m = MAPS_RE.match(ln)
        if m:
            maps.append(
                (int(m.group(1), 16), int(m.group(2), 16),
                 m.group(6).strip() or "[anon]", m.group(3))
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
    if not samples:
        print("attribute-pcdump: no R64 samples parsed")
        return 1

    def attribute(rip):
        for lo, hi, name, perm in maps:
            if lo <= rip < hi:
                return name, perm
        return "[unmapped]", "?"

    by_comm = collections.defaultdict(collections.Counter)
    perms = {}
    states = collections.defaultdict(collections.Counter)
    for rip, st, comm, tid in samples:
        name, perm = attribute(rip)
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
        for name, c in cnt.most_common(15):
            print(f"{100 * c / tot:5.1f}%  {c:5d}  {perms[name]:<5} {name}")
    return 0


if __name__ == "__main__":
    if len(sys.argv) < 2:
        print(__doc__)
        sys.exit(2)
    sys.exit(main(sys.argv[1]))
