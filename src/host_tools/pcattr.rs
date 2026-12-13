//! pcdump RIP→DSO attribution core, shared by the host CLI
//! (`zero-sail attribute-pcdump`) and the in-guest `dso-attr` guest
//! tool.
//!
//! Deliberately dependency-free and self-contained (no `crate::`
//! references): `tools/guest-tools` includes this same file by path,
//! so the guest binary attributes pcdump output with the exact code
//! the host tool runs.
//!
//! Attributes pcdump `UnityMain` samples (`R64[16]` = RIP) to DSOs via
//! the maps section pcdump prints first. Buckets: file-backed libs
//! (basename), named/anonymous VMAs (Houdini's JIT arenas appear as
//! anon VMAs), and `[unmapped]`. Prints a %-table plus a thread-state
//! histogram (R = executing, S = parked while sampled).
//!
//! `--hist MODULE` adds a hot-region histogram (spec:
//! fps-fix-hunt-2-parts/houdini-hot-regions.md §4): samples whose RIP
//! lands in a mapping whose path ends with MODULE are binned by
//! module-relative offset (file offset + in-mapping delta), first at
//! `--bin` granularity (desc-count table with cumulative %), then
//! re-binned at `--sub-bin` granularity for every page up to
//! `--min-cum` cumulative share. `--comm` filters samples by thread
//! comm (default: all comms). `--csv FILE` writes the tables as CSV.
//! JIT-arena samples never enter `--hist` (module_offset requires a
//! path); they stay in the VMA table.
//!
//! Deliberate deviations from the Python original: a maps line whose hex
//! fields fail to parse is skipped instead of raising `ValueError`
//! (malformed captures still yield whatever parsed), a malformed `R64`
//! register is skipped the same way, and `--bin 0` / `--sub-bin 0` are
//! rejected up front (the script panics with `ZeroDivisionError`).

use std::collections::HashMap;
use std::fmt::Write as _;
use std::hash::Hash;
use std::path::PathBuf;
use std::process::ExitCode;

/// Split an argparse-style `--flag=value` argument into
/// `("--flag", Some("value"))`; anything else (including a bare
/// `--flag`) is returned unchanged with `None`. Positional arguments
/// containing `=` are left alone (only `--` flags split).
pub fn split_flag(arg: &str) -> (&str, Option<&str>) {
    match arg.split_once('=') {
        Some((flag, value)) if flag.starts_with("--") => (flag, Some(value)),
        _ => (arg, None),
    }
}

/// Python `repr(str)` for the simple ASCII values the tools log
/// (`'1'`, `''`): single quotes with backslash escaping.
pub fn py_str_repr(s: &str) -> String {
    let mut out = String::from("'");
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\'' => out.push_str("\\'"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            _ => out.push(c),
        }
    }
    out.push('\'');
    out
}

/// Python `repr(float)` shape for CSV cells: shortest round-trip
/// digits, but integral values keep a `.0` (`50.0`, not `50`).
pub fn py_float_repr(x: f64) -> String {
    if x.is_finite() && x == x.trunc() {
        format!("{x:.1}")
    } else {
        format!("{x}")
    }
}

/// One maps-section entry (`lo-hi perm offset dev path`).
#[derive(Debug, Clone, PartialEq, Eq)]
struct Map {
    lo: u64,
    hi: u64,
    name: String,
    perm: String,
    offset: u64,
}

/// One parsed sample: instruction pointer, thread state, comm, tid.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Sample {
    rip: u64,
    state: String,
    comm: String,
    tid: u64,
}

/// Parse a maps line (`^([0-9a-f]+)-([0-9a-f]+)\s+(\S+)\s+(\S+)\s+(\S+)\s*(.*)$`).
fn parse_map_line(ln: &str) -> Option<Map> {
    let is_lower_hex = |s: &str| {
        !s.is_empty()
            && s.chars()
                .all(|c| c.is_ascii_digit() || ('a'..='f').contains(&c))
    };
    let ln = ln.trim_end();
    let sp = ln.find(char::is_whitespace)?;
    let (lo, hi) = ln[..sp].split_once('-')?;
    if !is_lower_hex(lo) || !is_lower_hex(hi) {
        return None;
    }
    let mut rest = ln[sp..].trim_start();
    let field = |rest: &mut &str| -> Option<String> {
        let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
        let tok = rest[..end].to_string();
        *rest = rest[end..].trim_start();
        if tok.is_empty() {
            None
        } else {
            Some(tok)
        }
    };
    let perm = field(&mut rest)?;
    let offset = field(&mut rest)?;
    let _dev = field(&mut rest)?;
    let name = rest.trim();
    Some(Map {
        lo: u64::from_str_radix(lo, 16).ok()?,
        hi: u64::from_str_radix(hi, 16).ok()?,
        name: if name.is_empty() {
            "[anon]".to_string()
        } else {
            name.to_string()
        },
        perm,
        offset: u64::from_str_radix(&offset, 16).ok()?,
    })
}

/// Hex integer the way Python's `int(x, 16)` accepts it: optional
/// surrounding whitespace, optional `0x` prefix.
fn parse_hex_int(s: &str) -> Option<u64> {
    let s = s.trim();
    let s = s
        .strip_prefix("0x")
        .or_else(|| s.strip_prefix("0X"))
        .unwrap_or(s);
    u64::from_str_radix(s, 16).ok()
}

#[derive(Debug)]
struct CurRecord {
    comm: String,
    tid: u64,
    state: String,
}

/// `^SAMPLE (\d+) COMM (\S+) TID (\d+) STATE=(\S+)`.
fn parse_record_line(ln: &str) -> Option<CurRecord> {
    let rest = ln.strip_prefix("SAMPLE ")?;
    let (idx, rest) = rest.split_once(' ')?;
    if idx.is_empty() || !idx.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let rest = rest.strip_prefix("COMM ")?;
    let (comm, rest) = rest.split_once(' ')?;
    if comm.is_empty() {
        return None;
    }
    let rest = rest.strip_prefix("TID ")?;
    let (tid, rest) = rest.split_once(' ')?;
    if tid.is_empty() || !tid.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let state = rest.strip_prefix("STATE=")?;
    let state = state.split_whitespace().next()?;
    Some(CurRecord {
        comm: comm.to_string(),
        tid: tid.parse().ok()?,
        state: state.to_string(),
    })
}

/// Maps and samples from a pcdump output file.
fn parse(text: &str) -> (Vec<Map>, Vec<Sample>) {
    let mut maps = Vec::new();
    let mut samples = Vec::new();
    let mut cur: Option<CurRecord> = None;
    for ln in text.lines() {
        if let Some(m) = parse_map_line(ln) {
            maps.push(m);
            continue;
        }
        if let Some(rm) = parse_record_line(ln) {
            cur = Some(rm);
            continue;
        }
        if let Some(pos) = ln.find("R64=[") {
            let Some(cur) = cur.as_ref() else { continue };
            let after = &ln[pos + "R64=[".len()..];
            let Some(end) = after.find(']') else { continue };
            // Quoted hex strings: "0x7e26...", separated by ", ".
            let regs: Vec<&str> = after[..end]
                .split(',')
                .map(|x| x.trim().trim_matches('"'))
                .collect();
            if regs.len() < 17 {
                continue;
            }
            // x86_64 user_regs_struct: rip is index 16.
            let Some(rip) = parse_hex_int(regs[16]) else {
                continue;
            };
            samples.push(Sample {
                rip,
                state: cur.state.clone(),
                comm: cur.comm.clone(),
                tid: cur.tid,
            });
        }
    }
    (maps, samples)
}

/// Address-ordered lookup over the maps section: same answer a linear
/// scan would give ("first containing range wins", in maps-file order),
/// found with a bisect. Mappings are sorted by `lo` once; original
/// indices are kept so overlapping ranges still resolve to the
/// earliest one.
struct MapIndex {
    all: Vec<Map>,
    mod_cache: HashMap<String, MapIndex>,
    /// (original index, map) sorted by lo (stable).
    entries: Vec<(usize, Map)>,
    los: Vec<u64>,
    /// max_hi[i] = highest hi in entries[..=i]; once it is <= rip no
    /// remaining candidate can contain rip, so a lookup can stop.
    max_hi: Vec<u64>,
}

impl MapIndex {
    fn new(maps: Vec<Map>) -> Self {
        let mut entries: Vec<(usize, Map)> = maps.iter().cloned().enumerate().collect();
        entries.sort_by_key(|(_, m)| m.lo); // stable: equal lo keeps file order
        let los = entries.iter().map(|(_, m)| m.lo).collect();
        let mut max_hi = Vec::with_capacity(entries.len());
        let mut hi = 0u64;
        for (_, m) in &entries {
            hi = hi.max(m.hi);
            max_hi.push(hi);
        }
        Self {
            all: maps,
            mod_cache: HashMap::new(),
            entries,
            los,
            max_hi,
        }
    }

    /// First mapping (file order) containing `rip`, path-suffixed by `mod`.
    fn find(&self, rip: u64, mod_suffix: Option<&str>) -> Option<&Map> {
        let mut i = self.los.partition_point(|&lo| lo <= rip) as isize - 1;
        let mut best: Option<(usize, &Map)> = None;
        while i >= 0 && self.max_hi[i as usize] > rip {
            let (orig, m) = &self.entries[i as usize];
            if m.lo <= rip
                && rip < m.hi
                && mod_suffix.is_none_or(|suffix| m.name.ends_with(suffix))
                && best.is_none_or(|(b, _)| *orig < b)
            {
                best = Some((*orig, m));
            }
            i -= 1;
        }
        best.map(|(_, m)| m)
    }

    /// Index over only the mappings whose path ends with `mod`.
    fn for_module(&mut self, mod_suffix: &str) -> &MapIndex {
        if !self.mod_cache.contains_key(mod_suffix) {
            let maps = self
                .all
                .iter()
                .filter(|m| m.name.ends_with(mod_suffix))
                .cloned()
                .collect();
            self.mod_cache
                .insert(mod_suffix.to_string(), MapIndex::new(maps));
        }
        self.mod_cache.get(mod_suffix).unwrap()
    }
}

fn attribute(rip: u64, maps: &MapIndex) -> (String, String) {
    match maps.find(rip, None) {
        Some(m) => (m.name.clone(), m.perm.clone()),
        None => ("[unmapped]".to_string(), "?".to_string()),
    }
}

/// Module-relative offset of rip in the first mapping whose path ends
/// with `mod`; None when no mapping matches or the offset would exceed
/// u64 (Python's big ints would keep it; a crafted maps offset cannot
/// panic the port).
fn module_offset(rip: u64, maps: &mut MapIndex, mod_suffix: &str) -> Option<u64> {
    let m = maps.for_module(mod_suffix).find(rip, None)?;
    m.offset.checked_add(rip - m.lo)
}

fn collect_offsets(
    samples: &[Sample],
    maps: &mut MapIndex,
    mod_suffix: &str,
    comm: Option<&str>,
) -> Vec<u64> {
    let mut offs = Vec::new();
    for s in samples {
        if comm.is_some() && Some(s.comm.as_str()) != comm {
            continue;
        }
        if let Some(o) = module_offset(s.rip, maps, mod_suffix) {
            offs.push(o);
        }
    }
    offs
}

/// Insertion-ordered counter: `most_common()` is a stable sort by
/// count descending, matching Python's `collections.Counter`.
#[derive(Debug)]
struct Counter<K> {
    order: Vec<K>,
    counts: HashMap<K, usize>,
}

impl<K> Default for Counter<K> {
    fn default() -> Self {
        Self {
            order: Vec::new(),
            counts: HashMap::new(),
        }
    }
}

impl<K: Eq + Hash + Clone> Counter<K> {
    fn add(&mut self, key: K) {
        if !self.counts.contains_key(&key) {
            self.order.push(key.clone());
        }
        *self.counts.entry(key).or_insert(0) += 1;
    }

    fn total(&self) -> usize {
        self.counts.values().sum()
    }

    fn most_common(&self) -> Vec<(K, usize)> {
        let mut v: Vec<(K, usize)> = self
            .order
            .iter()
            .map(|k| (k.clone(), self.counts[k]))
            .collect();
        v.sort_by_key(|a| std::cmp::Reverse(a.1)); // stable: ties keep first-seen order
        v
    }
}

type HistRow = (u64, usize, f64, f64);

/// `(rows, total, counter)`: rows = `(range_start, n, pct, cum_pct)`,
/// descending count.
fn hist_table(offsets: &[u64], size: u64, top: usize) -> (Vec<HistRow>, usize, Counter<u64>) {
    let mut h = Counter::default();
    for o in offsets {
        h.add(o / size);
    }
    let total = h.total();
    let mut rows = Vec::new();
    let mut cum = 0usize;
    for (b, n) in h.most_common() {
        cum += n;
        rows.push((
            b * size,
            n,
            100.0 * n as f64 / total as f64,
            100.0 * cum as f64 / total as f64,
        ));
    }
    rows.truncate(top);
    (rows, total, h)
}

fn sub_bin_rows(
    page_offsets: &[u64],
    page: u64,
    bin_size: u64,
    sub_size: u64,
) -> (Vec<(u64, usize, f64)>, usize) {
    let lo = page * bin_size;
    let mut h = Counter::default();
    for o in page_offsets {
        h.add((o - lo) / sub_size);
    }
    let total = h.total();
    let rows = h
        .most_common()
        .into_iter()
        .map(|(b, n)| (lo + b * sub_size, n, 100.0 * n as f64 / total as f64))
        .collect();
    (rows, total)
}

/// Python `dict(Counter.most_common())` repr for the state histogram.
fn states_repr(c: &[(String, usize)]) -> String {
    let body: Vec<String> = c
        .iter()
        .map(|(k, v)| format!("{}: {v}", py_str_repr(k)))
        .collect();
    format!("{{{}}}", body.join(", "))
}

fn csv_field(s: &str) -> String {
    if s.contains(',') || s.contains('"') || s.contains('\n') || s.contains('\r') {
        format!("\"{}\"", s.replace('"', "\"\""))
    } else {
        s.to_string()
    }
}

fn csv_row(fields: &[String]) -> String {
    let mut line = fields
        .iter()
        .map(|f| csv_field(f))
        .collect::<Vec<_>>()
        .join(",");
    line.push_str("\r\n"); // Python csv.writer's default lineterminator
    line
}

#[derive(Debug)]
struct Args {
    path: PathBuf,
    hist: Vec<String>,
    comm: Option<String>,
    bin_size: u64,
    sub_bin: u64,
    top: usize,
    min_cum: f64,
    csv: Option<PathBuf>,
}

const USAGE: &str = "\
usage: zero-sail attribute-pcdump <pcdump-output.txt>
       [--hist MODULE]... [--comm NAME] [--bin N] [--sub-bin N]
       [--top N] [--min-cum F] [--csv FILE]";

fn parse_args(args: &[String]) -> Result<Args, String> {
    let mut path: Option<PathBuf> = None;
    let mut hist = Vec::new();
    let mut comm = None;
    let mut bin_size = 4096u64;
    let mut sub_bin = 256u64;
    let mut top = 15usize;
    let mut min_cum = 0.80f64;
    let mut csv = None;
    let mut i = 1; // args[0] is the subcommand
    while i < args.len() {
        let (flag, inline) = split_flag(&args[i]);
        let next = args.get(i + 1);
        let take = |i: &mut usize| -> Result<String, String> {
            if let Some(v) = inline {
                return Ok(v.to_string());
            }
            let v = next
                .cloned()
                .ok_or_else(|| format!("{flag} needs a value"))?;
            *i += 1;
            Ok(v)
        };
        match flag {
            "--hist" => hist.push(take(&mut i)?),
            "--comm" => comm = Some(take(&mut i)?),
            "--bin" => {
                bin_size = take(&mut i)?
                    .parse()
                    .map_err(|_| "--bin must be an integer".to_string())?
            }
            "--sub-bin" => {
                sub_bin = take(&mut i)?
                    .parse()
                    .map_err(|_| "--sub-bin must be an integer".to_string())?
            }
            "--top" => {
                top = take(&mut i)?
                    .parse()
                    .map_err(|_| "--top must be an integer".to_string())?
            }
            "--min-cum" => {
                min_cum = take(&mut i)?
                    .parse()
                    .map_err(|_| "--min-cum must be a float".to_string())?
            }
            "--csv" => csv = Some(PathBuf::from(take(&mut i)?)),
            other if other.starts_with("--") => {
                return Err(format!("unrecognized argument: {other}"))
            }
            p => {
                if path.is_some() {
                    return Err(format!("unexpected extra argument: {p}"));
                }
                path = Some(PathBuf::from(p));
            }
        }
        i += 1;
    }
    if bin_size == 0 {
        return Err("--bin must be > 0".to_string());
    }
    if sub_bin == 0 {
        return Err("--sub-bin must be > 0".to_string());
    }
    Ok(Args {
        path: path.ok_or_else(|| "missing pcdump output path".to_string())?,
        hist,
        comm,
        bin_size,
        sub_bin,
        top,
        min_cum,
        csv,
    })
}

/// Python's `if comm:`: an empty `--comm` means "all", not a filter
/// for the empty comm.
fn comm_filter(comm: Option<&str>) -> Option<&str> {
    comm.filter(|s| !s.is_empty())
}

pub fn run(args: &[String]) -> ExitCode {
    if args.iter().any(|a| a == "-h" || a == "--help") {
        println!("{USAGE}");
        return ExitCode::SUCCESS;
    }
    let a = match parse_args(args) {
        Ok(a) => a,
        Err(e) => {
            eprintln!("attribute-pcdump: {e}\n{USAGE}");
            return ExitCode::from(2);
        }
    };
    let text = match std::fs::read(&a.path) {
        Ok(b) => String::from_utf8_lossy(&b).into_owned(),
        Err(e) => {
            eprintln!("attribute-pcdump: cannot read {}: {e}", a.path.display());
            return ExitCode::FAILURE;
        }
    };
    let (maps, samples) = parse(&text);
    let mut maps = MapIndex::new(maps);
    if samples.is_empty() {
        println!("attribute-pcdump: no R64 samples parsed");
        return ExitCode::FAILURE;
    }

    let mut out = String::new();
    let mut csv = String::new();
    if a.csv.is_some() {
        csv.push_str(&csv_row(&[
            "kind".into(),
            "module".into(),
            "comm".into(),
            "bin".into(),
            "range_start".into(),
            "n".into(),
            "pct".into(),
            "cum_pct".into(),
        ]));
    }

    // comm → (base name → count), kept in first-seen order for the
    // stable sorts Python gets from dict/Counter insertion order.
    let mut comm_order: Vec<String> = Vec::new();
    let mut by_comm: HashMap<String, Counter<String>> = HashMap::new();
    let mut perms: HashMap<String, String> = HashMap::new();
    let mut states: HashMap<String, Counter<String>> = HashMap::new();
    for s in &samples {
        let (name, perm) = attribute(s.rip, &maps);
        let base = name
            .rsplit_once('/')
            .map(|(_, b)| b.to_string())
            .filter(|b| !b.is_empty())
            .unwrap_or_else(|| name.clone());
        if !by_comm.contains_key(&s.comm) {
            comm_order.push(s.comm.clone());
        }
        by_comm.entry(s.comm.clone()).or_default().add(base.clone());
        perms.insert(base, perm);
        states
            .entry(s.comm.clone())
            .or_default()
            .add(s.state.clone());
    }

    // Stable sort by total samples desc (Python `sorted(key=-sum)`).
    let mut comms = comm_order;
    comms.sort_by_key(|c| std::cmp::Reverse(by_comm[c].total()));

    for comm in &comms {
        let cnt = &by_comm[comm];
        let tot = cnt.total();
        let _ = writeln!(
            out,
            "--- COMM {comm}: {tot} samples, states={}",
            states_repr(&states[comm].most_common())
        );
        let _ = writeln!(out, "{:>6}  {:>5}  perms  dso", "%", "n");
        for (name, c) in cnt.most_common().into_iter().take(a.top) {
            let perm = perms.get(&name).map(|p| p.as_str()).unwrap_or("?");
            let _ = writeln!(
                out,
                "{:5.1}%  {c:5}  {perm:<5} {name}",
                100.0 * c as f64 / tot as f64
            );
            if a.csv.is_some() {
                csv.push_str(&csv_row(&[
                    "vma".into(),
                    String::new(),
                    comm.clone(),
                    String::new(),
                    name,
                    c.to_string(),
                    py_float_repr(round2(100.0 * c as f64 / tot as f64)),
                    String::new(),
                ]));
            }
        }
    }

    for mod_suffix in &a.hist {
        // Python's `if comm:`: an empty --comm means "all".
        let comm_filter = comm_filter(a.comm.as_deref());
        let offsets = collect_offsets(&samples, &mut maps, mod_suffix, comm_filter);
        let comm_label = comm_filter.unwrap_or("all");
        if offsets.is_empty() {
            let _ = writeln!(out, "--- HIST {mod_suffix}: no samples (comm={comm_label})");
            continue;
        }
        let (rows, total, h) = hist_table(&offsets, a.bin_size, a.top);
        let _ = writeln!(
            out,
            "--- HIST {mod_suffix} comm={comm_label}: {total} samples, bin={}",
            a.bin_size
        );
        let _ = writeln!(
            out,
            "{:>12}  {:>5}  {:>6}  {:>6}",
            "range", "n", "%", "cum%"
        );
        for (r0, n, pct, cum) in rows {
            let _ = writeln!(out, "{r0:>12}  {n:5}  {pct:6.2}  {cum:6.2}");
            if a.csv.is_some() {
                csv.push_str(&csv_row(&[
                    "hist".into(),
                    mod_suffix.clone(),
                    a.comm.clone().unwrap_or_default(),
                    a.bin_size.to_string(),
                    r0.to_string(),
                    n.to_string(),
                    py_float_repr(round2(pct)),
                    py_float_repr(round2(cum)),
                ]));
            }
        }
        // Pages (desc count) whose cumulative share reaches --min-cum.
        let mut pages = Vec::new();
        let mut cum = 0usize;
        for (b, n) in h.most_common() {
            pages.push(b);
            cum += n;
            if cum as f64 / total as f64 >= a.min_cum {
                break;
            }
        }
        // Bucket offsets by page once instead of rescanning per page.
        let mut by_page: HashMap<u64, Vec<u64>> = HashMap::new();
        for o in &offsets {
            by_page.entry(o / a.bin_size).or_default().push(*o);
        }
        for page in pages {
            let page_offsets = by_page.get(&page).cloned().unwrap_or_default();
            let (srows, stot) = sub_bin_rows(&page_offsets, page, a.bin_size, a.sub_bin);
            let _ = writeln!(
                out,
                "  -- sub-bin {} of page {:#x} (n={stot}):",
                a.sub_bin,
                page * a.bin_size
            );
            for (r0, n, pct) in srows.into_iter().take(a.top) {
                let _ = writeln!(out, "  {r0:>12}  {n:5}  {pct:6.2}");
                if a.csv.is_some() {
                    csv.push_str(&csv_row(&[
                        "subhist".into(),
                        mod_suffix.clone(),
                        a.comm.clone().unwrap_or_default(),
                        a.sub_bin.to_string(),
                        r0.to_string(),
                        n.to_string(),
                        py_float_repr(round2(pct)),
                        String::new(),
                    ]));
                }
            }
        }
    }

    print!("{out}");
    if let Some(csv_path) = &a.csv {
        if let Err(e) = std::fs::write(csv_path, csv) {
            eprintln!("attribute-pcdump: cannot write {}: {e}", csv_path.display());
            return ExitCode::FAILURE;
        }
        println!("csv written: {}", csv_path.display());
    }
    ExitCode::SUCCESS
}

/// Round to 2 decimals (CSV cells; the table itself formats in place).
fn round2(x: f64) -> f64 {
    (x * 100.0).round() / 100.0
}

#[cfg(test)]
mod tests {
    use super::*;

    const SYNTHETIC: &str = "\
00400000-00420000 r-xp 00000000 fd:00 123 /system/lib64/libtest.so
7f0000000000-7f0000100000 r-xp 00000000 00:00 0 [anon:jit]
SAMPLE 0 COMM UnityMain TID 100 STATE=R
x R64=[\"0x0\",\"0x0\",\"0x0\",\"0x0\",\"0x0\",\"0x0\",\"0x0\",\"0x0\",\"0x0\",\"0x0\",\"0x0\",\"0x0\",\"0x0\",\"0x0\",\"0x0\",\"0x0\",\"0x410000\"]
SAMPLE 1 COMM UnityMain TID 100 STATE=R
x R64=[\"0x0\",\"0x0\",\"0x0\",\"0x0\",\"0x0\",\"0x0\",\"0x0\",\"0x0\",\"0x0\",\"0x0\",\"0x0\",\"0x0\",\"0x0\",\"0x0\",\"0x0\",\"0x0\",\"0x418000\"]
SAMPLE 2 COMM Other TID 101 STATE=R
x R64=[\"0x0\",\"0x0\",\"0x0\",\"0x0\",\"0x0\",\"0x0\",\"0x0\",\"0x0\",\"0x0\",\"0x0\",\"0x0\",\"0x0\",\"0x0\",\"0x0\",\"0x0\",\"0x0\",\"0x7f0000005000\"]
";

    #[test]
    fn parses_maps_and_samples() {
        let (maps, samples) = parse(SYNTHETIC);
        assert_eq!(maps.len(), 2);
        assert_eq!(maps[0].lo, 0x00400000);
        assert_eq!(maps[0].hi, 0x00420000);
        assert_eq!(maps[0].perm, "r-xp");
        assert_eq!(maps[0].offset, 0);
        assert_eq!(maps[0].name, "123 /system/lib64/libtest.so");
        assert_eq!(maps[1].name, "0 [anon:jit]");
        assert_eq!(samples.len(), 3);
        assert_eq!(samples[0].rip, 0x410000);
        assert_eq!(samples[0].comm, "UnityMain");
        assert_eq!(samples[0].state, "R");
        assert_eq!(samples[2].tid, 101);
    }

    #[test]
    fn map_line_requires_lowercase_hex_range() {
        assert!(parse_map_line("00400000-00420000 r-xp 00000000 fd:00 1 /x.so").is_some());
        assert!(parse_map_line("00400000-00420000 r-xp 00000000").is_none());
        assert!(parse_map_line("0X400000-00420000 r-xp 0 0 1 /x.so").is_none());
        // Empty path (no trailing name field) becomes [anon], like the script.
        let m = parse_map_line("1000-2000 rw-p 00000000 00:00").unwrap();
        assert_eq!(m.name, "[anon]");
    }

    #[test]
    fn first_containing_range_wins_with_overlap() {
        let maps = vec![
            Map {
                lo: 0x1000,
                hi: 0x3000,
                name: "outer".into(),
                perm: "r-xp".into(),
                offset: 0,
            },
            Map {
                lo: 0x1800,
                hi: 0x2000,
                name: "inner".into(),
                perm: "rw-p".into(),
                offset: 0x800,
            },
        ];
        let idx = MapIndex::new(maps);
        assert_eq!(idx.find(0x1900, None).unwrap().name, "outer");
        assert_eq!(idx.find(0x3100, None), None);
        assert_eq!(idx.find(0x1000, None).unwrap().name, "outer");
        assert_eq!(idx.find(0x3000, None), None); // hi is exclusive
    }

    #[test]
    fn module_offset_is_file_offset_plus_delta() {
        let maps = vec![
            Map {
                lo: 0x1000,
                hi: 0x3000,
                name: "/a/libx.so".into(),
                perm: "r-xp".into(),
                offset: 0x500,
            },
            Map {
                lo: 0x4000,
                hi: 0x5000,
                name: "/a/other.so".into(),
                perm: "r-xp".into(),
                offset: 0,
            },
        ];
        let mut idx = MapIndex::new(maps);
        assert_eq!(module_offset(0x1800, &mut idx, "libx.so"), Some(0xD00));
        assert_eq!(module_offset(0x4800, &mut idx, "libx.so"), None);
        assert_eq!(module_offset(0x4800, &mut idx, "other.so"), Some(0x800));
    }

    #[test]
    fn module_offset_does_not_overflow_on_crafted_offsets() {
        // offset + in-mapping delta exceeds u64: dropped, never panics.
        let maps = vec![Map {
            lo: 0x1000,
            hi: 0x2000,
            name: "/a/lib.so".into(),
            perm: "r-xp".into(),
            offset: u64::MAX - 0x100,
        }];
        let mut idx = MapIndex::new(maps);
        assert_eq!(module_offset(0x1800, &mut idx, "lib.so"), None);
        // A near-max offset that still fits is kept.
        let maps = vec![Map {
            lo: 0x1000,
            hi: 0x2000,
            name: "/a/lib.so".into(),
            perm: "r-xp".into(),
            offset: u64::MAX - 0x800,
        }];
        let mut idx = MapIndex::new(maps);
        assert_eq!(module_offset(0x1800, &mut idx, "lib.so"), Some(u64::MAX));
        assert_eq!(comm_filter(Some("")), None);
        assert_eq!(comm_filter(Some("UnityMain")), Some("UnityMain"));
        assert_eq!(comm_filter(None), None);
    }

    #[test]
    fn hist_and_sub_bins_match_python_shape() {
        let offsets = vec![0x10000, 0x10010, 0x10100, 0x18000];
        let (rows, total, h) = hist_table(&offsets, 4096, 15);
        assert_eq!(total, 4);
        assert_eq!(rows[0].0, 0x10000);
        assert_eq!(rows[0].1, 3);
        assert_eq!(rows[0].2, 75.0);
        assert_eq!(rows[0].3, 75.0);
        assert_eq!(rows[1].0, 0x18000);
        assert_eq!(h.most_common()[0], (0x10, 3));
        let page: Vec<u64> = offsets
            .iter()
            .copied()
            .filter(|o| o / 4096 == 0x10)
            .collect();
        let (srows, stot) = sub_bin_rows(&page, 0x10, 4096, 256);
        assert_eq!(stot, 3);
        assert_eq!(srows[0], (0x10000, 2, 100.0 * 2.0 / 3.0));
        assert_eq!(srows[1], (0x10100, 1, 100.0 / 3.0));
    }

    #[test]
    fn counter_ties_keep_first_seen_order() {
        let mut c = Counter::default();
        c.add(5);
        c.add(7);
        c.add(5);
        c.add(7);
        c.add(9);
        assert_eq!(c.most_common(), vec![(5, 2), (7, 2), (9, 1)]);
    }

    #[test]
    fn csv_rows_quote_like_python() {
        assert_eq!(csv_row(&["a".into(), "b".into()]), "a,b\r\n");
        assert_eq!(csv_row(&["a,b".into()]), "\"a,b\"\r\n");
        assert_eq!(csv_row(&["a\"b".into()]), "\"a\"\"b\"\r\n");
        assert_eq!(csv_row(&[String::new(), "x".into()]), ",x\r\n");
    }

    #[test]
    fn args_parse_repeatable_hist_and_defaults() {
        let argv: Vec<String> = [
            "attribute-pcdump",
            "dump.txt",
            "--hist",
            "a.so",
            "--hist",
            "b.so",
            "--top",
            "3",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        let a = parse_args(&argv).unwrap();
        assert_eq!(a.path, PathBuf::from("dump.txt"));
        assert_eq!(a.hist, vec!["a.so", "b.so"]);
        assert_eq!(a.top, 3);
        assert_eq!(a.bin_size, 4096);
        assert_eq!(a.sub_bin, 256);
        assert_eq!(a.min_cum, 0.80);
        assert!(parse_args(&argv[..1]).is_err());
        // --flag=value form, and zero bin sizes are rejected up front.
        let eq: Vec<String> = [
            "attribute-pcdump",
            "dump.txt",
            "--bin=1024",
            "--sub-bin=64",
            "--top=2",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        let a = parse_args(&eq).unwrap();
        assert_eq!((a.bin_size, a.sub_bin, a.top), (1024, 64, 2));
        for bad in ["--bin=0", "--sub-bin=0"] {
            let v: Vec<String> = ["attribute-pcdump", "dump.txt", bad]
                .iter()
                .map(|s| s.to_string())
                .collect();
            assert!(parse_args(&v).is_err(), "{bad}");
        }
    }
}
