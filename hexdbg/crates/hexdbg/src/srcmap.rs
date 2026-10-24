//! `sourceFileMap`, the launch and attach setting vsdbg and netcoredbg take: where the
//! sources a program was built from are on this machine, when they are not where its PDB
//! says. A program built in a container (`/src/App/Program.cs`) or on another machine
//! (`C:\agent\_work\1\s\App\Program.cs`) is debugged against the checkout here.
//!
//! `{ "<build prefix>": "<local prefix>" }`. A document path whose leading directories are a
//! build prefix is shown with the local prefix in its place, the rest of it in the local
//! side's separators; a breakpoint the client sets on a local path is sent to the engine
//! under the build path, the reverse way. The longest prefix that matches wins, and a prefix
//! matches only at a directory boundary (`/src/App` is not a prefix of `/src/Apps/x.cs`).
//! A prefix that looks like a Windows path (a drive letter or a backslash) compares without
//! case, as the file system it names does. The PDB's spelling is what the engine knows, so
//! nothing is mapped inside it: the map lives at the protocol edge.

/// The parsed setting; empty when the configuration has none.
#[derive(Default, Debug)]
pub struct SourceMap {
    /// (build prefix, local prefix), longest build prefix first.
    entries: Vec<(String, String)>,
}

/// `\` when the path is spelled the Windows way, `/` otherwise.
fn separator_of(path: &str) -> char {
    if path.contains('\\') && !path.contains('/') {
        '\\'
    } else if path.as_bytes().get(1) == Some(&b':') && !path.contains('/') {
        '\\'
    } else {
        '/'
    }
}

fn windowsy(path: &str) -> bool {
    path.contains('\\') || path.as_bytes().get(1) == Some(&b':')
}

/// The rest of `path` after `prefix`, when `prefix` is its leading directories; separators
/// folded, case folded when `prefix` is a Windows path.
fn after_prefix<'p>(path: &'p str, prefix: &str) -> Option<&'p str> {
    let fold = |s: &str| {
        let s = s.replace('\\', "/");
        if windowsy(prefix) {
            s.to_lowercase()
        } else {
            s
        }
    };
    let p = fold(prefix.trim_end_matches(['/', '\\']));
    let whole = fold(path);
    if p.is_empty() || !whole.starts_with(&p) || !path.is_char_boundary(p.len()) {
        return None;
    }
    let rest = &path[p.len()..];
    if rest.is_empty() {
        return Some(rest);
    }
    rest.starts_with(['/', '\\']).then(|| rest.trim_start_matches(['/', '\\']))
}

/// `prefix` joined with `rest`, in `prefix`'s separators.
fn join(prefix: &str, rest: &str) -> String {
    let sep = separator_of(prefix);
    let base = prefix.trim_end_matches(['/', '\\']);
    if rest.is_empty() {
        return base.to_string();
    }
    let rest: String = rest.chars().map(|c| if c == '/' || c == '\\' { sep } else { c }).collect();
    format!("{base}{sep}{rest}")
}

impl SourceMap {
    /// From the configuration's `sourceFileMap` object; anything else is an error the launch
    /// reports.
    pub fn parse(value: &serde_json::Value) -> Result<SourceMap, String> {
        let mut entries = Vec::new();
        match value {
            serde_json::Value::Null => {}
            serde_json::Value::Object(o) => {
                for (from, to) in o {
                    let to = to.as_str().ok_or_else(|| format!("sourceFileMap entry {from:?} maps to {to}, not a path"))?;
                    if from.trim().is_empty() || to.trim().is_empty() {
                        return Err(format!("sourceFileMap entry {from:?}: {to:?} has an empty side"));
                    }
                    entries.push((from.clone(), to.to_string()));
                }
            }
            other => return Err(format!("sourceFileMap {other} in the launch configuration is not an object of build path to local path")),
        }
        entries.sort_by_key(|(from, _)| std::cmp::Reverse(from.trim_end_matches(['/', '\\']).len()));
        Ok(SourceMap { entries })
    }

    /// A document path as the PDB spells it, as it is on this machine.
    pub fn to_local(&self, built: &str) -> Option<String> {
        self.entries.iter().find_map(|(from, to)| after_prefix(built, from).map(|rest| join(to, rest)))
    }

    /// A path on this machine, as the PDB spells it. The longest local prefix wins.
    pub fn to_built(&self, local: &str) -> Option<String> {
        let mut best: Option<(usize, String)> = None;
        for (from, to) in &self.entries {
            if let Some(rest) = after_prefix(local, to) {
                let len = to.trim_end_matches(['/', '\\']).len();
                if best.as_ref().map_or(true, |(l, _)| len > *l) {
                    best = Some((len, join(from, rest)));
                }
            }
        }
        best.map(|(_, p)| p)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_build_prefix_maps_to_the_local_one_at_a_directory_boundary() {
        let m = SourceMap::parse(&json!({ "/src": "/home/me/app", "/src/lib/": "/opt/lib" })).unwrap();
        assert_eq!(m.to_local("/src/App/Program.cs").as_deref(), Some("/home/me/app/App/Program.cs"));
        // The longer prefix wins.
        assert_eq!(m.to_local("/src/lib/A.cs").as_deref(), Some("/opt/lib/A.cs"));
        // Not at a boundary.
        assert_eq!(m.to_local("/srcs/A.cs"), None);
        assert_eq!(m.to_local("/elsewhere/A.cs"), None);
        // Back.
        assert_eq!(m.to_built("/home/me/app/App/Program.cs").as_deref(), Some("/src/App/Program.cs"));
        assert_eq!(m.to_built("/opt/lib/A.cs").as_deref(), Some("/src/lib/A.cs"));
        assert_eq!(m.to_built("/home/me/apps/A.cs"), None);
    }

    #[test]
    fn a_windows_build_path_maps_with_its_separators_and_without_case() {
        let m = SourceMap::parse(&json!({ "C:\\agent\\_work\\1\\s": "/home/me/repo" })).unwrap();
        assert_eq!(m.to_local("c:\\Agent\\_work\\1\\s\\App\\Program.cs").as_deref(), Some("/home/me/repo/App/Program.cs"));
        assert_eq!(m.to_built("/home/me/repo/App/Program.cs").as_deref(), Some("C:\\agent\\_work\\1\\s\\App\\Program.cs"));
    }

    #[test]
    fn a_setting_that_is_not_a_map_of_paths_is_refused() {
        assert!(SourceMap::parse(&json!(["/src"])).is_err());
        assert!(SourceMap::parse(&json!({ "/src": 3 })).is_err());
        assert!(SourceMap::parse(&json!({ "/src": "" })).is_err());
        assert!(SourceMap::parse(&serde_json::Value::Null).unwrap().to_local("/src/a.cs").is_none());
    }
}
