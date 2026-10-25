//! Sources and symbols from the network (ROADMAP §4D): the SourceLink download of a document
//! that is neither on disk nor embedded in its PDB, a symbol-server client for a module with
//! no PDB beside it ([`find_symbols`], `symbolOptions`), and the on-disk cache both land in.
//!
//! **Off unless the configuration turns it on.** A debugger that fetches URLs a PDB names
//! is making requests the user did not see, to hosts a package author chose; whether that
//! happens by default is the user's decision (Visual Studio and vsdbg do it by default,
//! netcoredbg and sharpdbg not at all), so until it is made nothing is fetched unless a rule
//! says so. The configuration is the C# extension's (vsdbg's) own attribute:
//!
//! ```json
//! "sourceLinkOptions": {
//!     "https://raw.githubusercontent.com/*": { "enabled": true },
//!     "*": { "enabled": false }
//! }
//! ```
//!
//! A key ending in `*` is a URL prefix (`*` alone is every URL), any other key one URL, the
//! longest matching key decides, and a URL no key matches is not fetched.
//!
//! **The fetch is lazy**: a document gets a `sourceReference` when its module loads, and
//! the network is touched only by the `source` request for it. **The cache** is keyed by
//! URL under `<cache>/sources/<scheme>/<host>/<path>`, never revalidated -- a SourceLink URL
//! names a commit, so its text does not change -- where `<cache>` is the configuration's
//! `symbolOptions.cachePath`, else `%LOCALAPPDATA%\hexdbg\cache` on Windows and
//! `$XDG_CACHE_HOME/hexdbg` or `~/.cache/hexdbg` on every Unix (the one-rule-for-both-Unix
//! choice `settings.rs` made for the settings file).
//!
//! **HTTPS** is `ureq` over rustls with the platform's certificate verifier (the OS store
//! on Windows and macOS, the system bundle or `SSL_CERT_FILE` on Linux), so a proxy that
//! re-terminates TLS with its own CA works when that CA is trusted by the machine, and
//! verification is never turned off. The proxy is `HTTPS_PROXY` / `ALL_PROXY` with
//! `NO_PROXY`; a loopback URL never goes through one.

use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::Value;

/// What the configuration says about fetching sources and symbols.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SymbolSettings {
    /// `sourceLinkOptions`: (URL pattern, enabled), as given.
    pub source_link: Vec<(String, bool)>,
    /// `symbolOptions.cachePath`.
    pub cache_path: Option<PathBuf>,
    /// `symbolOptions.searchPaths`: symbol server URLs and directories, searched in order.
    pub search_paths: Vec<String>,
    /// `symbolOptions.searchMicrosoftSymbolServer`: [`MICROSOFT_SYMBOL_SERVER`] after them.
    pub microsoft_server: bool,
    /// `symbolOptions.searchNuGetOrgSymbolServer`: [`NUGET_SYMBOL_SERVER`] after that.
    pub nuget_server: bool,
    /// `suppressJITOptimizations` (vsdbg's attribute): a module whose symbols a search
    /// found is compiled for debugging, which is what lets a step enter it
    /// (`Module::apply_jmc`). Modules with symbols beside them always are.
    pub suppress_jit_optimizations: bool,
}

/// The servers the C# extension's two switches name.
pub const MICROSOFT_SYMBOL_SERVER: &str = "https://msdl.microsoft.com/download/symbols";
pub const NUGET_SYMBOL_SERVER: &str = "https://symbols.nuget.org/download/symbols";

/// The largest PDB a symbol server download reads (CoreLib's is tens of megabytes), and
/// how long it may take.
const PDB_LIMIT: u64 = 512 * 1024 * 1024;
const PDB_TIMEOUT: Duration = Duration::from_secs(300);

impl SymbolSettings {
    /// Read `sourceLinkOptions` and `symbolOptions` from a launch or attach configuration.
    /// A shape this version does not understand is the launch's error, as a bad `funcEval`
    /// is: a setting that is silently ignored is one the user believes in and does not have.
    pub fn from_configuration(config: &Value) -> Result<Self, String> {
        let mut out = SymbolSettings::default();
        match &config["sourceLinkOptions"] {
            Value::Null => {}
            Value::Object(rules) => {
                for (pattern, rule) in rules {
                    let enabled = rule.get("enabled").and_then(Value::as_bool).ok_or_else(|| {
                        format!("sourceLinkOptions[\"{pattern}\"] in the launch configuration must be {{ \"enabled\": true }} or {{ \"enabled\": false }}")
                    })?;
                    if let Some(other) = rule.as_object().and_then(|o| o.keys().find(|k| *k != "enabled")) {
                        return Err(format!("sourceLinkOptions[\"{pattern}\"].{other} in the launch configuration is not a setting hexdbg knows; the one it reads is 'enabled'"));
                    }
                    out.source_link.push((pattern.clone(), enabled));
                }
            }
            other => return Err(format!("sourceLinkOptions {other} in the launch configuration is not an object of URL patterns")),
        }
        match &config["suppressJITOptimizations"] {
            Value::Null => {}
            Value::Bool(b) => out.suppress_jit_optimizations = *b,
            other => return Err(format!("suppressJITOptimizations {other} in the launch configuration is not true or false")),
        }
        match &config["symbolOptions"] {
            Value::Null => {}
            Value::Object(options) => {
                for (key, value) in options {
                    match key.as_str() {
                        "cachePath" => match value {
                            Value::String(s) if s.trim().is_empty() => {}
                            Value::String(s) => out.cache_path = Some(PathBuf::from(s)),
                            other => return Err(format!("symbolOptions.cachePath {other} in the launch configuration is not a path")),
                        },
                        "searchPaths" => {
                            let paths = value.as_array().ok_or_else(|| format!("symbolOptions.searchPaths {value} in the launch configuration is not an array"))?;
                            for p in paths {
                                let p = p.as_str().ok_or_else(|| format!("symbolOptions.searchPaths entry {p} in the launch configuration is not a string"))?;
                                if !p.trim().is_empty() {
                                    out.search_paths.push(p.trim().to_string());
                                }
                            }
                        }
                        "searchMicrosoftSymbolServer" | "searchNuGetOrgSymbolServer" => {
                            let on = value.as_bool().ok_or_else(|| format!("symbolOptions.{key} {value} in the launch configuration is not true or false"))?;
                            if key == "searchMicrosoftSymbolServer" {
                                out.microsoft_server = on;
                            } else {
                                out.nuget_server = on;
                            }
                        }
                        other => {
                            return Err(format!(
                                "symbolOptions.{other} in the launch configuration is not a setting this version of hexdbg reads (it reads searchPaths, searchMicrosoftSymbolServer, searchNuGetOrgSymbolServer and cachePath)"
                            ))
                        }
                    }
                }
            }
            other => return Err(format!("symbolOptions {other} in the launch configuration is not an object")),
        }
        Ok(out)
    }

    /// Whether SourceLink may fetch `url`: the longest matching pattern decides, and with
    /// none it may not (the default, until the user decides otherwise).
    pub fn source_link_allows(&self, url: &str) -> bool {
        let mut best: Option<(usize, bool, bool)> = None; // (length, exact, enabled)
        for (pattern, enabled) in &self.source_link {
            let (len, exact) = match pattern.strip_suffix('*') {
                Some(prefix) if starts_with_ignore_case(url, prefix) => (prefix.len(), false),
                None if url.eq_ignore_ascii_case(pattern) => (pattern.len(), true),
                _ => continue,
            };
            if best.map_or(true, |(l, e, _)| len > l || (len == l && exact && !e)) {
                best = Some((len, exact, *enabled));
            }
        }
        best.is_some_and(|(_, _, enabled)| enabled)
    }

    /// Where a module with no symbols beside it may have its PDB looked up, in order: the
    /// configured search paths, then the Microsoft and NuGet.org servers when switched on.
    pub fn symbol_locations(&self) -> Vec<String> {
        let mut out = self.search_paths.clone();
        if self.microsoft_server {
            out.push(MICROSOFT_SYMBOL_SERVER.to_string());
        }
        if self.nuget_server {
            out.push(NUGET_SYMBOL_SERVER.to_string());
        }
        out
    }

    /// The cache root: the configured path, else the per-user default.
    pub fn cache_root(&self) -> Option<PathBuf> {
        self.cache_path.clone().or_else(default_cache_root)
    }
}

fn starts_with_ignore_case(text: &str, prefix: &str) -> bool {
    text.len() >= prefix.len() && text.is_char_boundary(prefix.len()) && text[..prefix.len()].eq_ignore_ascii_case(prefix)
}

/// `%LOCALAPPDATA%\hexdbg\cache` on Windows; `$XDG_CACHE_HOME/hexdbg` or `~/.cache/hexdbg`
/// elsewhere.
fn default_cache_root() -> Option<PathBuf> {
    let env = |k: &str| std::env::var_os(k).filter(|v| !v.is_empty()).map(PathBuf::from);
    if cfg!(windows) {
        env("LOCALAPPDATA").map(|p| p.join("hexdbg").join("cache"))
    } else {
        env("XDG_CACHE_HOME").map(|p| p.join("hexdbg")).or_else(|| env("HOME").map(|h| h.join(".cache").join("hexdbg")))
    }
}

/// Where a downloaded source is cached: `<root>/sources/<scheme>/<host[_port]>/<path>`, each
/// part escaped so that it is one file name on every file system (`..` and `.` included)
/// and the query, if any, folded into the last name.
pub fn source_cache_file(root: &Path, url: &str) -> Option<PathBuf> {
    let (scheme, rest) = url.split_once("://")?;
    let (authority, path) = rest.split_once('/').unwrap_or((rest, ""));
    let mut out = root.join("sources").join(escape_name(scheme)).join(escape_name(&authority.replace(':', "_")));
    let segments: Vec<&str> = path.split('/').collect();
    for s in &segments {
        out.push(escape_name(s));
    }
    Some(out)
}

/// One path component, safe on Windows, macOS and Linux: unreserved characters kept,
/// everything else `%XX`; empty, `.` and `..` spelled out so they are names.
fn escape_name(part: &str) -> String {
    match part {
        "" => return "%".to_string(),
        "." => return "%2E".to_string(),
        ".." => return "%2E%2E".to_string(),
        _ => {}
    }
    let mut out = String::with_capacity(part.len());
    for b in part.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~' | b'+' | b'@' | b'=' | b',') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// Fetch `url`, from `cache` when it is there, else over the network into it.
pub fn fetch_cached(url: &str, cache: Option<&Path>, limit: u64, timeout: Duration) -> Result<Vec<u8>, String> {
    if let Some(file) = cache {
        if let Ok(bytes) = std::fs::read(file) {
            return Ok(bytes);
        }
    }
    let bytes = http_get(url, limit, timeout)?;
    if let Some(file) = cache {
        // A cache that cannot be written is a slower session, not a failed one.
        if let Err(e) = write_atomically(file, &bytes) {
            eprintln!("hexdbg: could not cache {url} at {}: {e}", file.display());
        }
    }
    Ok(bytes)
}

/// Written beside its final name and renamed into place, so a reader -- another session
/// sharing the cache -- never sees half a file.
fn write_atomically(file: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let dir = file.parent().ok_or_else(|| std::io::Error::other("no parent directory"))?;
    std::fs::create_dir_all(dir)?;
    let partial = dir.join(format!(".{}.{}.partial", file.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(), std::process::id()));
    std::fs::write(&partial, bytes)?;
    std::fs::rename(&partial, file).inspect_err(|_| {
        let _ = std::fs::remove_file(&partial);
    })
}

/// The text of a fetched source, when its bytes are the file the PDB's checksum describes.
///
/// A copy whose checksum differs is refused, not shown: the sequence points name lines of
/// the file that was compiled, and another revision's text would put the current line on
/// the wrong statement while looking right -- the stale-PDB failure `ppdb` refuses for the
/// same reason. The one difference forgiven is line endings, because it moves no line: a
/// Windows build compiles the CRLF checkout of a repository whose host serves LF, so the
/// copy is hashed again with its line endings turned the other way, and the spelling that
/// matches is the one returned. With no checksum in the PDB there is nothing to check.
pub fn matching_text(bytes: &[u8], checksum: Option<&ppdb::Checksum>) -> Result<String, String> {
    let Some(checksum) = checksum else { return Ok(ppdb::decode_source(bytes)) };
    let algorithm = match checksum.algorithm {
        ppdb::HashAlgorithm::Sha1 => &ring::digest::SHA1_FOR_LEGACY_USE_ONLY,
        ppdb::HashAlgorithm::Sha256 => &ring::digest::SHA256,
    };
    let matches = |b: &[u8]| ring::digest::digest(algorithm, b).as_ref() == checksum.hash.as_slice();
    if matches(bytes) {
        return Ok(ppdb::decode_source(bytes));
    }
    let to_crlf = || {
        let mut out = Vec::with_capacity(bytes.len() + bytes.len() / 32);
        for (i, &b) in bytes.iter().enumerate() {
            if b == b'\n' && (i == 0 || bytes[i - 1] != b'\r') {
                out.push(b'\r');
            }
            out.push(b);
        }
        out
    };
    let to_lf = || {
        let mut out = Vec::with_capacity(bytes.len());
        for (i, &b) in bytes.iter().enumerate() {
            if !(b == b'\r' && bytes.get(i + 1) == Some(&b'\n')) {
                out.push(b);
            }
        }
        out
    };
    for other in [to_crlf(), to_lf()] {
        if other != bytes && matches(&other) {
            return Ok(ppdb::decode_source(&other));
        }
    }
    let name = match checksum.algorithm {
        ppdb::HashAlgorithm::Sha1 => "SHA-1",
        ppdb::HashAlgorithm::Sha256 => "SHA-256",
    };
    let hex = |b: &[u8]| b.iter().map(|x| format!("{x:02x}")).collect::<String>();
    Err(format!("its {name} is {}, and the symbols record {} (another revision of the file?)", hex(ring::digest::digest(algorithm, bytes).as_ref()), hex(&checksum.hash)))
}

/// A portable PDB's key on a symbol server (SSQP, `dotnet/symstore`'s
/// `PortablePDBFileKeyGenerator`): `<name>/<guid as 32 hex digits>FFFFFFFF/<name>`, the name
/// lowercased. The `FFFFFFFF` stands where a Windows PDB's age goes: a portable PDB is
/// indexed by its id alone.
pub fn portable_pdb_key(pdb_name: &str, guid: &[u8; 16]) -> String {
    let name = pdb_name.to_lowercase();
    let d1 = u32::from_le_bytes(guid[0..4].try_into().unwrap());
    let d2 = u16::from_le_bytes(guid[4..6].try_into().unwrap());
    let d3 = u16::from_le_bytes(guid[6..8].try_into().unwrap());
    let rest: String = guid[8..].iter().map(|b| format!("{b:02x}")).collect();
    format!("{name}/{d1:08x}{d2:04x}{d3:04x}{rest}FFFFFFFF/{name}")
}

/// Symbols for an assembly that has none beside it, from the configured search paths and
/// servers (`symbol_locations`): its portable PDB by the CodeView entry's id, from the
/// cache when it is there (`<cache>/symbols/<key>`), checked against the id like a PDB
/// found beside it, and where it was read from (the cached file, or the directory's). With
/// it, what the user should hear about: a location that answered something other than the
/// PDB or "not here" (a 404). A Windows PDB is not looked for: `ppdb` cannot read one.
pub fn find_symbols(assembly: &Path, settings: &SymbolSettings) -> (Option<(PathBuf, ppdb::PortablePdb)>, Vec<String>) {
    let mut problems = Vec::new();
    let locations = settings.symbol_locations();
    if locations.is_empty() {
        return (None, problems);
    }
    let Ok(image) = std::fs::read(assembly) else { return (None, problems) };
    let Ok(pe) = ppdb::pe::PeFile::parse(&image) else { return (None, problems) };
    let Some(cv) = pe.codeview().filter(|cv| cv.portable) else { return (None, problems) };
    let name = cv.path.rsplit(['/', '\\']).next().unwrap_or("").to_string();
    if name.is_empty() {
        return (None, problems);
    }
    let key = portable_pdb_key(&name, &cv.guid);
    let cache = settings.cache_root().map(|root| root.join("symbols").join(&key));
    let accept = |bytes: Vec<u8>, from: &str, problems: &mut Vec<String>| match ppdb::PortablePdb::parse(bytes) {
        Ok(pdb) if pdb.id()[..16] == cv.guid => Some(pdb),
        Ok(_) => {
            problems.push(format!("{from} is not the PDB of {} (its id differs)", assembly.display()));
            None
        }
        Err(e) => {
            problems.push(format!("{from}: {e}"));
            None
        }
    };
    if let Some(file) = &cache {
        if let Ok(bytes) = std::fs::read(file) {
            if let Some(pdb) = accept(bytes, &file.display().to_string(), &mut problems) {
                return (Some((file.clone(), pdb)), problems);
            }
            let _ = std::fs::remove_file(file);
        }
    }
    // A miss every server answered with 404, remembered for a day (`MISS_TTL`) under the
    // servers asked: the PDB's identity is fixed, but a server can publish it later.
    let servers: Vec<&String> = locations.iter().filter(|l| l.starts_with("http://") || l.starts_with("https://")).collect();
    let asked = servers.iter().map(|s| s.as_str()).collect::<Vec<_>>().join("\n");
    let miss = cache.as_ref().map(|file| file.with_file_name(format!("{}.missing", file.file_name().and_then(|n| n.to_str()).unwrap_or("pdb"))));
    let missed_lately = miss.as_ref().is_some_and(|m| {
        let fresh = std::fs::metadata(m).and_then(|md| md.modified()).ok().and_then(|t| t.elapsed().ok()).is_some_and(|age| age < MISS_TTL);
        fresh && std::fs::read_to_string(m).is_ok_and(|text| text == asked)
    });
    let mut every_server_missed = !servers.is_empty();
    for location in &locations {
        if location.starts_with("http://") || location.starts_with("https://") {
            if missed_lately {
                continue;
            }
            let url = format!("{}/{key}", location.trim_end_matches('/'));
            match http_get(&url, PDB_LIMIT, PDB_TIMEOUT) {
                Ok(bytes) => {
                    if let Some(pdb) = accept(bytes.clone(), &url, &mut problems) {
                        let saved = cache.as_ref().filter(|file| write_atomically(file, &bytes).is_ok());
                        return (Some((saved.cloned().unwrap_or_else(|| PathBuf::from(&url)), pdb)), problems);
                    }
                    // An answer that is not the PDB is not "not here".
                    every_server_missed = false;
                }
                // Not there is the ordinary answer of every server but the one that has it.
                Err(e) if e.ends_with("HTTP 404 Not Found") => {}
                Err(e) => {
                    every_server_missed = false;
                    problems.push(e);
                }
            }
        } else {
            // A directory: the PDB by name, or a symbol-store layout under it.
            let dir = Path::new(location.as_str());
            for file in [dir.join(&name), dir.join(&key)] {
                if let Ok(bytes) = std::fs::read(&file) {
                    if let Some(pdb) = accept(bytes, &file.display().to_string(), &mut problems) {
                        return (Some((file, pdb)), problems);
                    }
                }
            }
        }
    }
    if every_server_missed && !missed_lately {
        if let Some(m) = &miss {
            let _ = write_atomically(m, asked.as_bytes());
        }
    }
    (None, problems)
}

/// How long a PDB every configured server answered 404 for is not asked for again.
const MISS_TTL: Duration = Duration::from_secs(24 * 60 * 60);

fn is_loopback(url: &str) -> bool {
    let Some((_, rest)) = url.split_once("://") else { return false };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    let host = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
    let host = if host.starts_with('[') { host.split(']').next().unwrap_or("").trim_start_matches('[') } else { host.split(':').next().unwrap_or("") };
    host.eq_ignore_ascii_case("localhost") || host == "::1" || host.starts_with("127.")
}

/// One GET: the body of a 200, everything else an error that says what happened.
pub fn http_get(url: &str, limit: u64, timeout: Duration) -> Result<Vec<u8>, String> {
    use ureq::tls::{RootCerts, TlsConfig};
    let mut config = ureq::Agent::config_builder()
        .tls_config(TlsConfig::builder().root_certs(RootCerts::PlatformVerifier).build())
        .timeout_global(Some(timeout))
        .http_status_as_error(false)
        .user_agent(concat!("hexdbg/", env!("CARGO_PKG_VERSION")));
    if is_loopback(url) {
        config = config.proxy(None);
    }
    let agent: ureq::Agent = config.build().into();
    let mut response = agent.get(url).call().map_err(|e| format!("could not fetch {url}: {e}"))?;
    let status = response.status();
    if status != 200 {
        let reason = status.canonical_reason().unwrap_or("");
        return Err(format!("{url} answered HTTP {} {reason}", status.as_u16()));
    }
    response.body_mut().with_config().limit(limit).read_to_vec().map_err(|e| format!("could not read {url}: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn source_link_is_off_unless_a_rule_turns_it_on() {
        let none = SymbolSettings::default();
        assert!(!none.source_link_allows("https://raw.githubusercontent.com/dotnet/runtime/abc/src/a.cs"));
        let all = SymbolSettings::from_configuration(&json!({ "sourceLinkOptions": { "*": { "enabled": true } } })).unwrap();
        assert!(all.source_link_allows("https://anything/at/all"));
    }

    #[test]
    fn the_longest_pattern_decides() {
        let s = SymbolSettings::from_configuration(&json!({ "sourceLinkOptions": {
            "*": { "enabled": false },
            "https://raw.githubusercontent.com/*": { "enabled": true },
            "https://raw.githubusercontent.com/private/*": { "enabled": false },
            "https://host/one.cs": { "enabled": true },
        } }))
        .unwrap();
        assert!(s.source_link_allows("https://raw.githubusercontent.com/dotnet/runtime/x.cs"));
        assert!(s.source_link_allows("HTTPS://RAW.githubusercontent.com/dotnet/runtime/x.cs"));
        assert!(!s.source_link_allows("https://raw.githubusercontent.com/private/repo/x.cs"));
        assert!(!s.source_link_allows("https://example.com/x.cs"));
        assert!(s.source_link_allows("https://host/one.cs"));
        assert!(!s.source_link_allows("https://host/one.cs.bak"));
    }

    #[test]
    fn a_shape_this_version_does_not_read_is_refused() {
        for bad in [
            json!({ "sourceLinkOptions": true }),
            json!({ "sourceLinkOptions": { "*": true } }),
            json!({ "sourceLinkOptions": { "*": { "enabled": true, "user": "me" } } }),
            json!({ "symbolOptions": { "cachePath": 3 } }),
            json!({ "symbolOptions": { "searchPathz": [] } }),
            json!({ "symbolOptions": [] }),
        ] {
            assert!(SymbolSettings::from_configuration(&bad).is_err(), "{bad}");
        }
        let s = SymbolSettings::from_configuration(&json!({ "symbolOptions": { "cachePath": "/tmp/c" } })).unwrap();
        assert_eq!(s.cache_root(), Some(PathBuf::from("/tmp/c")));
        assert_eq!(SymbolSettings::from_configuration(&json!({ "symbolOptions": { "cachePath": "" } })).unwrap().cache_path, None);
    }

    #[test]
    fn a_cached_source_is_one_file_name_per_url_part() {
        let root = Path::new("/c");
        assert_eq!(
            source_cache_file(root, "https://raw.githubusercontent.com/org/repo/abc/src/A%20B.cs").unwrap(),
            Path::new("/c/sources/https/raw.githubusercontent.com/org/repo/abc/src/A%2520B.cs")
        );
        assert_eq!(source_cache_file(root, "http://127.0.0.1:8080/../x?y=1").unwrap(), Path::new("/c/sources/http/127.0.0.1_8080/%2E%2E/x%3Fy=1"));
        assert_eq!(source_cache_file(root, "not a url"), None);
    }

    #[test]
    fn a_copy_is_checked_against_the_checksum_line_endings_forgiven() {
        let sha256 = |b: &[u8]| ppdb::Checksum { algorithm: ppdb::HashAlgorithm::Sha256, hash: ring::digest::digest(&ring::digest::SHA256, b).as_ref().to_vec() };
        let sha1 = |b: &[u8]| ppdb::Checksum { algorithm: ppdb::HashAlgorithm::Sha1, hash: ring::digest::digest(&ring::digest::SHA1_FOR_LEGACY_USE_ONLY, b).as_ref().to_vec() };
        let lf = b"\xEF\xBB\xBFclass A\n{\n}\n";
        let crlf = b"\xEF\xBB\xBFclass A\r\n{\r\n}\r\n";
        assert_eq!(matching_text(lf, Some(&sha256(lf))).unwrap(), "class A\n{\n}\n");
        assert_eq!(matching_text(lf, Some(&sha1(lf))).unwrap(), "class A\n{\n}\n");
        // Compiled from a CRLF checkout, served LF: the compiled spelling comes back.
        assert_eq!(matching_text(lf, Some(&sha256(crlf))).unwrap(), "class A\r\n{\r\n}\r\n");
        assert_eq!(matching_text(crlf, Some(&sha1(lf))).unwrap(), "class A\n{\n}\n");
        assert_eq!(matching_text(b"x", None).unwrap(), "x");
        let refused = matching_text(b"class B\n", Some(&sha256(lf))).unwrap_err();
        assert!(refused.starts_with("its SHA-256 is ") && refused.contains("the symbols record"), "{refused}");
    }

    #[test]
    fn a_portable_pdb_is_keyed_by_its_guid_and_ffffffff() {
        // System.Private.CoreLib's shape: Data1..3 little-endian, the rest as stored.
        let guid = [0x3e, 0xcf, 0xcc, 0x26, 0x5d, 0x4a, 0x76, 0x43, 0xaf, 0x81, 0xba, 0x37, 0x61, 0x0e, 0x81, 0xde];
        assert_eq!(portable_pdb_key("SourceLinked.pdb", &guid), "sourcelinked.pdb/26cccf3e4a5d4376af81ba37610e81deFFFFFFFF/sourcelinked.pdb");
    }

    /// A PDB every server answered 404 for is not asked for again within `MISS_TTL`, and is
    /// asked again when the servers named change.
    #[test]
    fn a_miss_on_every_server_is_remembered() {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let asked = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counter = asked.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let mut stream = stream;
                counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                let mut buf = [0u8; 4096];
                let _ = stream.read(&mut buf);
                let _ = stream.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
            }
        });
        // Any portable-PDB assembly will do; the corpus's are built by the engine tests.
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../difftest/corpus");
        let Some(assembly) = ["Goto", "Basics", "Terminal"].iter().map(|n| root.join(n).join("bin/Debug/net10.0").join(format!("{n}.dll"))).find(|p| p.exists()) else {
            eprintln!("no corpus assembly built; skipped");
            return;
        };
        let cache = std::env::temp_dir().join(format!("hexdbg-miss-{}", std::process::id()));
        let settings = |server: &str| SymbolSettings::from_configuration(&json!({ "symbolOptions": { "searchPaths": [server], "cachePath": cache.to_string_lossy() } })).unwrap();
        let server = format!("http://127.0.0.1:{port}/symbols");
        assert!(find_symbols(&assembly, &settings(&server)).0.is_none());
        assert_eq!(asked.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert!(find_symbols(&assembly, &settings(&server)).0.is_none());
        assert_eq!(asked.load(std::sync::atomic::Ordering::SeqCst), 1, "the miss is remembered");
        assert!(find_symbols(&assembly, &settings(&format!("{server}/other"))).0.is_none());
        assert_eq!(asked.load(std::sync::atomic::Ordering::SeqCst), 2, "other servers are asked");
        let _ = std::fs::remove_dir_all(&cache);
    }

    #[test]
    fn symbol_servers_are_searched_only_when_named() {
        assert!(SymbolSettings::default().symbol_locations().is_empty());
        let s = SymbolSettings::from_configuration(&json!({ "symbolOptions": {
            "searchPaths": ["/build/symbols", "http://symbols.example/x/"],
            "searchMicrosoftSymbolServer": true,
            "searchNuGetOrgSymbolServer": true,
        } }))
        .unwrap();
        assert_eq!(s.symbol_locations(), ["/build/symbols", "http://symbols.example/x/", MICROSOFT_SYMBOL_SERVER, NUGET_SYMBOL_SERVER]);
        for bad in [
            json!({ "symbolOptions": { "searchPaths": "/x" } }),
            json!({ "symbolOptions": { "searchPaths": [3] } }),
            json!({ "symbolOptions": { "searchMicrosoftSymbolServer": "yes" } }),
            json!({ "symbolOptions": { "moduleFilter": { "mode": "loadAllButExcluded" } } }),
            json!({ "suppressJITOptimizations": "true" }),
        ] {
            assert!(SymbolSettings::from_configuration(&bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn loopback_is_recognised() {
        assert!(is_loopback("http://127.0.0.1:28461/x"));
        assert!(is_loopback("http://localhost/x"));
        assert!(is_loopback("http://[::1]:80/x"));
        assert!(!is_loopback("https://raw.githubusercontent.com/x"));
    }
}
