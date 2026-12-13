//! Tree manifest and host-path mapping for the guest-image pipeline.
//!
//! A guest ext4 tree cannot be represented faithfully by a Windows host
//! directory: Unix modes/owners do not exist, some on-disk names are
//! illegal on Windows (`:`, `?`, trailing dots, reserved device names),
//! and Android's case-sensitive names can collide on NTFS. Unpack
//! therefore writes a *sidecar manifest* next to the tree
//! (`<tree>.manifest.tsv`) recording the real guest path, the encoded
//! host path, the entry kind, mode, owner and a content digest. Apply
//! reads the manifest back, so a round trip compares guest metadata, not
//! host filesystem quirks.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// What an ext4 directory entry is. `Hardlink` is only produced by
/// callers that choose to materialize links; the extractor records every
/// hardlink as an independent `File` with the shared inode number.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum EntryKind {
    File,
    Dir,
    Symlink,
    Hardlink,
    Char,
    Block,
    Fifo,
    Socket,
}

impl EntryKind {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            EntryKind::File => "file",
            EntryKind::Dir => "dir",
            EntryKind::Symlink => "symlink",
            EntryKind::Hardlink => "hardlink",
            EntryKind::Char => "char",
            EntryKind::Block => "block",
            EntryKind::Fifo => "fifo",
            EntryKind::Socket => "socket",
        }
    }

    pub(crate) fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "file" => EntryKind::File,
            "dir" => EntryKind::Dir,
            "symlink" => EntryKind::Symlink,
            "hardlink" => EntryKind::Hardlink,
            "char" => EntryKind::Char,
            "block" => EntryKind::Block,
            "fifo" => EntryKind::Fifo,
            "socket" => EntryKind::Socket,
            _ => return None,
        })
    }
}

/// One guest-tree entry. `path` is the guest path (no leading `/`,
/// `/` separators, empty for the root inode); `host` is the path inside
/// the extracted host tree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TreeEntry {
    pub path: String,
    pub host: String,
    pub kind: EntryKind,
    pub mode: u32,
    pub uid: u32,
    pub gid: u32,
    pub size: u64,
    pub ino: u32,
    /// file: sha256 hex; symlink: target; hardlink: target path;
    /// char/block: "major,minor"; dir/fifo/socket: "-".
    pub extra: String,
}

const MANIFEST_HEADER: &str = "# zero-sail image manifest v1";
const COLUMNS: &str = "# path\thost\tkind\tmode\tuid\tgid\tsize\tino\textra";

fn escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\t' => out.push_str("\\t"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            // A leading '#' would turn a data line into a comment line.
            '#' => out.push_str("\\#"),
            _ => out.push(c),
        }
    }
    out
}

fn unescape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('\\') => out.push('\\'),
            Some('t') => out.push('\t'),
            Some('n') => out.push('\n'),
            Some('r') => out.push('\r'),
            Some('#') => out.push('#'),
            Some(other) => {
                out.push('\\');
                out.push(other);
            }
            None => out.push('\\'),
        }
    }
    out
}

/// Windows long-path prefix for host I/O (`\\?\C:\...`); a no-op
/// elsewhere. Guest trees routinely exceed MAX_PATH.
pub(crate) fn long_path(p: &Path) -> PathBuf {
    #[cfg(windows)]
    {
        let abs = if p.is_absolute() {
            p.to_path_buf()
        } else {
            std::env::current_dir().unwrap_or_default().join(p)
        };
        let s = abs.as_os_str().to_string_lossy();
        if s.starts_with(r"\\?\") {
            abs
        } else {
            PathBuf::from(format!(r"\\?\{}", s))
        }
    }
    #[cfg(not(windows))]
    {
        p.to_path_buf()
    }
}

/// Render a manifest as TSV text (sorted by guest path).
pub(crate) fn manifest_to_string(entries: &[TreeEntry]) -> String {
    let mut sorted: Vec<&TreeEntry> = entries.iter().collect();
    sorted.sort_by(|a, b| a.path.cmp(&b.path));
    let mut out = String::new();
    out.push_str(MANIFEST_HEADER);
    out.push('\n');
    out.push_str(COLUMNS);
    out.push('\n');
    for e in sorted {
        out.push_str(&format!(
            "{}\t{}\t{}\t{:o}\t{}\t{}\t{}\t{}\t{}\n",
            escape(&e.path),
            escape(&e.host),
            e.kind.as_str(),
            e.mode,
            e.uid,
            e.gid,
            e.size,
            e.ino,
            escape(&e.extra)
        ));
    }
    out
}

/// Validate a manifest `host` value before it is joined onto a tree
/// directory. Writers emit `/`-joined [`encode_component`] outputs, so a
/// legitimate host is a relative path with no literal `\`, no leading
/// `/`, no drive prefix, and no empty/`.`/`..` component; the root entry
/// (`is_root`) is exactly the empty host. Anything else could escape the
/// tree when joined (e.g. `../../etc`, `/abs`, `C:/x`, `a/../b`).
pub(crate) fn validate_host_rel(host: &str, is_root: bool) -> Result<(), String> {
    if is_root {
        if host.is_empty() {
            return Ok(());
        }
        return Err(format!(
            "root manifest entry must have an empty host, got {host:?}"
        ));
    }
    if host.is_empty() {
        return Err("non-root manifest entry has an empty host".to_string());
    }
    if host.contains('\\') {
        return Err(format!("manifest host {host:?} contains a backslash"));
    }
    if host.starts_with('/') {
        return Err(format!("manifest host {host:?} is absolute (leading '/')"));
    }
    if host.chars().any(|c| (c as u32) < 0x20 || c == '\u{7f}') {
        return Err(format!(
            "manifest host {host:?} contains a control character"
        ));
    }
    for comp in host.split('/') {
        if comp.is_empty() || comp == "." || comp == ".." {
            return Err(format!(
                "manifest host {host:?} has an empty or dot component"
            ));
        }
        let b = comp.as_bytes();
        if b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':' {
            return Err(format!(
                "manifest host {host:?} has a drive prefix in component {comp:?}"
            ));
        }
    }
    Ok(())
}

/// Join a validated manifest `host` onto `tree` component by component.
/// The host is used verbatim (never re-encoded): legit hosts are already
/// encoded names, and re-encoding would corrupt them. An empty host
/// (the root entry) joins to `tree` itself.
pub(crate) fn checked_tree_join(tree: &Path, host: &str) -> Result<PathBuf, String> {
    validate_host_rel(host, host.is_empty())?;
    let mut out = tree.to_path_buf();
    if !host.is_empty() {
        for comp in host.split('/') {
            out.push(comp);
        }
    }
    Ok(out)
}

/// Parse a manifest written by [`manifest_to_string`]. Blank lines and
/// `#` comments are skipped; a malformed data line is an error (a
/// silently dropped entry would corrupt the rebuild).
pub(crate) fn parse_manifest(text: &str) -> Result<Vec<TreeEntry>, String> {
    let mut out = Vec::new();
    for (n, line) in text.lines().enumerate() {
        if line.trim().is_empty() || line.starts_with('#') {
            continue;
        }
        let cols: Vec<&str> = line.split('\t').collect();
        if cols.len() != 9 {
            return Err(format!(
                "manifest line {}: expected 9 tab-separated columns, got {}",
                n + 1,
                cols.len()
            ));
        }
        let kind = EntryKind::parse(cols[2])
            .ok_or_else(|| format!("manifest line {}: unknown kind {:?}", n + 1, cols[2]))?;
        let mode = u32::from_str_radix(cols[3], 8)
            .map_err(|e| format!("manifest line {}: bad mode {:?}: {e}", n + 1, cols[3]))?;
        let parse_u32 = |s: &str, what: &str| -> Result<u32, String> {
            s.parse::<u32>()
                .map_err(|e| format!("manifest line {}: bad {what} {s:?}: {e}", n + 1))
        };
        let path = unescape(cols[0]);
        let host = unescape(cols[1]);
        validate_host_rel(&host, path.is_empty())
            .map_err(|e| format!("manifest line {}: {e}", n + 1))?;
        out.push(TreeEntry {
            path,
            host,
            kind,
            mode,
            uid: parse_u32(cols[4], "uid")?,
            gid: parse_u32(cols[5], "gid")?,
            size: cols[6]
                .parse::<u64>()
                .map_err(|e| format!("manifest line {}: bad size {:?}: {e}", n + 1, cols[6]))?,
            ino: parse_u32(cols[7], "ino")?,
            extra: unescape(cols[8]),
        });
    }
    Ok(out)
}

/// Default sidecar manifest for a tree dir: `<tree>.manifest.tsv`
/// (`work/system` -> `work/system.manifest.tsv`).
pub(crate) fn default_manifest_path(tree: &Path) -> PathBuf {
    let mut os = tree.as_os_str().to_owned();
    os.push(".manifest.tsv");
    PathBuf::from(os)
}

/// Load `<tree>.manifest.tsv` when it exists; `None` means "plain host
/// tree, no guest metadata".
pub(crate) fn load_manifest(
    tree: &Path,
    explicit: Option<&Path>,
) -> Result<Option<Vec<TreeEntry>>, String> {
    let path = match explicit {
        Some(p) => p.to_path_buf(),
        None => default_manifest_path(tree),
    };
    match std::fs::read_to_string(long_path(&path)) {
        Ok(text) => Ok(Some(parse_manifest(&text)?)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound && explicit.is_none() => Ok(None),
        Err(e) => Err(format!("cannot read manifest {}: {e}", path.display())),
    }
}

/// Characters NTFS rejects in a file name (plus `/`, control chars and
/// `%`, which is the encoding escape). Non-ASCII stays UTF-8.
fn needs_encoding(c: char) -> bool {
    matches!(
        c,
        '%' | '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|'
    ) || (c as u32) < 0x20
}

/// Encode one guest path component into a Windows-safe host name.
/// `%XX` escapes are reversible and the empty name maps to `_`.
pub(crate) fn encode_component(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    for c in name.chars() {
        if needs_encoding(c) {
            let mut buf = [0u8; 4];
            for b in c.encode_utf8(&mut buf).as_bytes() {
                out.push_str(&format!("%{b:02X}"));
            }
        } else {
            out.push(c);
        }
    }
    // Windows silently strips trailing dots/spaces: encode them.
    while out.ends_with('.') || out.ends_with(' ') {
        let c = out.pop().unwrap();
        out.push_str(&format!("%{:02X}", c as u32));
    }
    // Reserved DOS device names (CON, NUL, COM1, LPT1, ...).
    let stem = out.split('.').next().unwrap_or("").to_ascii_uppercase();
    let reserved = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || (stem.len() == 4
            && (stem.starts_with("COM") || stem.starts_with("LPT"))
            && stem.as_bytes()[3].is_ascii_digit());
    if reserved {
        out.insert(0, '_');
    }
    if out.is_empty() {
        out.push('_');
    }
    out
}

/// Host names for one directory's children: encoded per component, then
/// de-duplicated case-insensitively (NTFS is case-insensitive). The
/// assignment is sorted by lowercase name so it does not depend on
/// directory order; the returned vector keeps the input order.
pub(crate) fn unique_host_names(names: &[String]) -> Vec<String> {
    let mut order: Vec<usize> = (0..names.len()).collect();
    order.sort_by(|&a, &b| {
        names[a]
            .to_lowercase()
            .cmp(&names[b].to_lowercase())
            .then_with(|| names[a].cmp(&names[b]))
    });
    let mut used: BTreeMap<String, usize> = BTreeMap::new();
    let mut assigned: Vec<Option<String>> = vec![None; names.len()];
    for i in order {
        let base = encode_component(&names[i]);
        let mut suffix = 0usize;
        let mut candidate = base.clone();
        while used.contains_key(&candidate.to_lowercase()) {
            suffix += 1;
            candidate = format!("{base}~{suffix}");
        }
        used.insert(candidate.to_lowercase(), 1);
        assigned[i] = Some(candidate);
    }
    assigned
        .into_iter()
        .map(|s| s.unwrap_or_default())
        .collect()
}

/// Diff two manifests by guest path. `ino` is ignored (inode numbers are
/// not stable across a rebuild); every other field is compared. Returns
/// one human-readable line per difference, sorted by path.
pub(crate) fn diff_manifests(a: &[TreeEntry], b: &[TreeEntry]) -> Vec<String> {
    let ma: BTreeMap<&str, &TreeEntry> = a.iter().map(|e| (e.path.as_str(), e)).collect();
    let mb: BTreeMap<&str, &TreeEntry> = b.iter().map(|e| (e.path.as_str(), e)).collect();
    let mut paths: Vec<&str> = ma.keys().chain(mb.keys()).copied().collect();
    paths.sort_unstable();
    paths.dedup();
    let mut out = Vec::new();
    for path in paths {
        let display = if path.is_empty() { "/" } else { path };
        match (ma.get(path), mb.get(path)) {
            (Some(_x), None) => out.push(format!("- only in A: {display}")),
            (None, Some(_y)) => out.push(format!("+ only in B: {display}")),
            (Some(x), Some(y)) => {
                let mut fields = Vec::new();
                if x.kind != y.kind {
                    fields.push(format!("kind {} vs {}", x.kind.as_str(), y.kind.as_str()));
                }
                if x.mode != y.mode {
                    fields.push(format!("mode {:o} vs {:o}", x.mode, y.mode));
                }
                if x.uid != y.uid || x.gid != y.gid {
                    fields.push(format!("owner {}:{} vs {}:{}", x.uid, x.gid, y.uid, y.gid));
                }
                if x.size != y.size {
                    fields.push(format!("size {} vs {}", x.size, y.size));
                }
                if x.extra != y.extra {
                    fields.push(format!("content {:?} vs {:?}", x.extra, y.extra));
                }
                if x.host != y.host {
                    fields.push(format!("host {:?} vs {:?}", x.host, y.host));
                }
                if !fields.is_empty() {
                    out.push(format!("~ differs: {display} ({})", fields.join("; ")));
                }
            }
            (None, None) => {}
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escape_round_trips() {
        for s in ["plain", "a\tb", "back\\slash", "line\nbreak", "cr\rhere"] {
            assert_eq!(unescape(&escape(s)), s);
        }
    }

    #[test]
    fn manifest_round_trips() {
        let entries = vec![
            TreeEntry {
                path: "".into(),
                host: "".into(),
                kind: EntryKind::Dir,
                mode: 0o40755,
                uid: 0,
                gid: 0,
                size: 0,
                ino: 2,
                extra: "-".into(),
            },
            TreeEntry {
                path: "bin/app".into(),
                host: "bin/app".into(),
                kind: EntryKind::File,
                mode: 0o100755,
                uid: 0,
                gid: 2000,
                size: 42,
                ino: 1234,
                extra: "ab".repeat(32),
            },
            TreeEntry {
                path: "lib/odd:name".into(),
                host: "lib/odd%3Aname".into(),
                kind: EntryKind::Symlink,
                mode: 0o120777,
                uid: 1000,
                gid: 1000,
                size: 5,
                ino: 99,
                extra: "lib64".into(),
            },
        ];
        let text = manifest_to_string(&entries);
        let back = parse_manifest(&text).unwrap();
        let mut want = entries.clone();
        want.sort_by(|a, b| a.path.cmp(&b.path));
        assert_eq!(back, want);
    }

    #[test]
    fn hash_prefixed_paths_are_not_treated_as_comments() {
        let entries = vec![
            TreeEntry {
                path: "#hidden".into(),
                host: "#hidden".into(),
                kind: EntryKind::File,
                mode: 0o100644,
                uid: 0,
                gid: 0,
                size: 1,
                ino: 5,
                extra: "aa".into(),
            },
            TreeEntry {
                path: "a/#b".into(),
                host: "a/#b".into(),
                kind: EntryKind::Dir,
                mode: 0o40755,
                uid: 0,
                gid: 0,
                size: 0,
                ino: 6,
                extra: "-".into(),
            },
        ];
        let text = manifest_to_string(&entries);
        let back = parse_manifest(&text).unwrap();
        assert_eq!(back.len(), 2, "a '#' path was dropped:\n{text}");
        assert_eq!(back[0].path, "#hidden");
        assert_eq!(back[1].path, "a/#b");
    }

    #[test]
    fn host_names_encode_windows_hostile_names() {
        assert_eq!(encode_component("ok-name.txt"), "ok-name.txt");
        assert_eq!(encode_component("a:b"), "a%3Ab");
        assert_eq!(encode_component("what?"), "what%3F");
        assert_eq!(encode_component("trail."), "trail%2E");
        assert_eq!(encode_component("NUL"), "_NUL");
        assert_eq!(encode_component("com1.txt"), "_com1.txt");
        assert_eq!(encode_component("100%"), "100%25");
        assert_eq!(encode_component(""), "_");
    }

    #[test]
    fn host_names_dedupe_case_insensitively_and_deterministically() {
        let names = vec!["Foo".to_string(), "foo".to_string(), "bar".to_string()];
        let a = unique_host_names(&names);
        let mut reversed = names.clone();
        reversed.reverse();
        let b = unique_host_names(&reversed);
        // Same mapping per original name regardless of input order.
        let map = |names: &[String], hosts: &[String]| -> BTreeMap<String, String> {
            names.iter().cloned().zip(hosts.iter().cloned()).collect()
        };
        assert_eq!(map(&names, &a), map(&reversed, &b));
        assert_eq!(a.len(), 3);
        assert_ne!(a[0].to_lowercase(), a[1].to_lowercase());
    }

    #[test]
    fn diff_reports_only_real_differences() {
        let mk = |path: &str, size: u64, extra: &str| TreeEntry {
            path: path.into(),
            host: path.into(),
            kind: EntryKind::File,
            mode: 0o100644,
            uid: 0,
            gid: 0,
            size,
            ino: 7,
            extra: extra.into(),
        };
        let a = vec![mk("a", 1, "x"), mk("b", 2, "y")];
        let mut b = vec![mk("a", 1, "x"), mk("b", 3, "y"), mk("c", 4, "z")];
        b[0].ino = 999; // inode numbers are ignored
        let d = diff_manifests(&a, &b);
        assert_eq!(d.len(), 2, "{d:?}");
        assert!(d[0].contains("differs: b"), "{d:?}");
        assert!(d[1].contains("only in B: c"), "{d:?}");
    }

    fn manifest_line(path: &str, host: &str) -> String {
        format!("{path}\t{host}\tfile\t100644\t0\t0\t0\t1\t-\n")
    }

    #[test]
    fn parse_manifest_rejects_escaping_hosts() {
        for host in [
            "../../etc/passwd",
            "../x",
            "/abs",
            "C:/x",
            "C:x",
            r"a\b",
            "a/../b",
            "a//b",
            "a/./b",
            "a/",
            ".",
            "..",
        ] {
            let text = format!("{MANIFEST_HEADER}\n{}", manifest_line("x", &escape(host)));
            let err = parse_manifest(&text).unwrap_err();
            assert!(err.contains("manifest line 2"), "{host:?}: {err}");
        }
        // Raw escape of a backslash in the TSV column decodes to one too.
        let text = manifest_line("x", r"a\\b");
        assert!(parse_manifest(&text).is_err());
    }

    #[test]
    fn parse_manifest_root_host_iff_empty_path() {
        // Root entry: empty path with empty host is accepted.
        let text = manifest_line("", "");
        let entries = parse_manifest(&text).unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].host, "");
        // Root with a host, and non-root with an empty host, are rejected.
        assert!(parse_manifest(&manifest_line("", "bin")).is_err());
        assert!(parse_manifest(&manifest_line("bin", "")).is_err());
        // Legit writer output (encoded components) is accepted verbatim.
        let text = format!(
            "{MANIFEST_HEADER}\n{}{}",
            manifest_line("", ""),
            manifest_line("lib/odd:name", "lib/odd%3Aname")
        );
        let entries = parse_manifest(&text).unwrap();
        assert_eq!(entries[1].host, "lib/odd%3Aname");
    }

    #[test]
    fn checked_tree_join_stays_inside_tree_without_reencoding() {
        let tree = Path::new("tree");
        assert_eq!(checked_tree_join(tree, "").unwrap(), tree);
        assert_eq!(
            checked_tree_join(tree, "a/b").unwrap(),
            tree.join("a").join("b")
        );
        // Encoded names pass through untouched (no double encoding).
        assert_eq!(
            checked_tree_join(tree, "lib/odd%3Aname").unwrap(),
            tree.join("lib").join("odd%3Aname")
        );
        for host in [
            "../x",
            "../../etc",
            "/abs",
            "C:/x",
            "a/../b",
            "a//b",
            r"a\b",
        ] {
            assert!(checked_tree_join(tree, host).is_err(), "{host:?}");
        }
    }
}
