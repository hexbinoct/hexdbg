//! A PDB's **SourceLink** map (`SourceLink` custom debug information on the module row,
//! GUID CC110556-A091-4D38-9FEC-25AB9A351A6A): JSON that maps the document paths a build
//! recorded to URLs their text can be downloaded from, so a debugger can show the source of
//! a package built on someone else's machine.
//!
//! ```json
//! { "documents": { "/_/*": "https://raw.githubusercontent.com/org/repo/<commit>/*" } }
//! ```
//!
//! The rules are the spec's (dotnet/designs `accepted/2020/diagnostics/source-link.md`)
//! as Roslyn's own reader applies them (`Microsoft.SourceLink.Tools.SourceLinkMap`):
//!
//! * a key that ends in `*` is a prefix and its value must carry exactly one `*`; a key
//!   with no `*` names one document and its value carries none; a `*` anywhere else in a
//!   key, or a second one in a value, makes the map invalid;
//! * a path is compared without case;
//! * of the keys that match, the **longest prefix** wins (an exact key counts as its whole
//!   length, and is preferred to a prefix of the same length);
//! * what the `*` matched is put in place of the value's `*` with each path segment
//!   URL-escaped and `\` folded to `/`.

use serde_json::Value;

/// A parsed SourceLink map.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceLink {
    /// Longest key first, so the first match is the one the spec picks.
    entries: Vec<Entry>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Entry {
    /// The key without its `*`.
    path: String,
    prefix: bool,
    /// The value split at its `*` (all of it in `before` for an exact key).
    before: String,
    after: String,
}

impl SourceLink {
    /// Parse the JSON a PDB carries. An entry that breaks the rules makes the whole map
    /// invalid, as Roslyn's reader has it: a map that is half right sends some documents to
    /// the wrong URL, and the text that comes back would look right.
    pub fn parse(json: &str) -> Result<Self, String> {
        let root: Value = serde_json::from_str(json).map_err(|e| format!("the SourceLink map is not JSON: {e}"))?;
        let documents = root
            .get("documents")
            .and_then(Value::as_object)
            .ok_or("the SourceLink map has no \"documents\" object")?;
        let mut entries = Vec::with_capacity(documents.len());
        for (key, value) in documents {
            let value = value.as_str().ok_or_else(|| format!("the SourceLink entry for '{key}' is not a string"))?;
            let prefix = key.ends_with('*');
            let path = if prefix { &key[..key.len() - 1] } else { key.as_str() };
            if path.contains('*') {
                return Err(format!("the SourceLink key '{key}' has a '*' that is not its last character"));
            }
            let stars = value.matches('*').count();
            let (before, after) = match (prefix, stars) {
                (true, 1) => {
                    let (b, a) = value.split_once('*').unwrap();
                    (b.to_string(), a.to_string())
                }
                (false, 0) => (value.to_string(), String::new()),
                (true, _) => return Err(format!("the SourceLink key '{key}' ends in '*' and its URL '{value}' must have exactly one")),
                (false, _) => return Err(format!("the SourceLink URL '{value}' has a '*' and its key '{key}' does not end in one")),
            };
            entries.push(Entry { path: path.to_string(), prefix, before, after });
        }
        // Longest key first; at one length an exact key before a prefix.
        entries.sort_by(|a, b| b.path.len().cmp(&a.path.len()).then(a.prefix.cmp(&b.prefix)));
        Ok(Self { entries })
    }

    /// The URL a document's text is at, `None` when no key matches it.
    pub fn resolve(&self, document: &str) -> Option<String> {
        for e in &self.entries {
            if e.prefix {
                let Some(head) = document.get(..e.path.len()) else { continue };
                if !same_path(head, &e.path) {
                    continue;
                }
                let rest = &document[e.path.len()..];
                let escaped: Vec<String> = rest.split(['/', '\\']).map(escape_segment).collect();
                return Some(format!("{}{}{}", e.before, escaped.join("/"), e.after));
            } else if same_path(document, &e.path) {
                return Some(e.before.clone());
            }
        }
        None
    }

    /// Whether the map has no entries.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

/// Case-insensitive beyond ASCII, as .NET's `OrdinalIgnoreCase` is.
fn same_path(a: &str, b: &str) -> bool {
    a.chars().flat_map(char::to_uppercase).eq(b.chars().flat_map(char::to_uppercase))
}

/// `Uri.EscapeDataString`: everything but RFC 3986's unreserved characters, by UTF-8 byte.
fn escape_segment(segment: &str) -> String {
    let mut out = String::with_capacity(segment.len());
    for b in segment.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn map(json: &str) -> SourceLink {
        SourceLink::parse(json).unwrap()
    }

    #[test]
    fn a_prefix_key_puts_the_rest_of_the_path_in_place_of_the_star() {
        let m = map(r#"{"documents": {"/_/*": "https://raw.githubusercontent.com/org/repo/abc123/*"}}"#);
        assert_eq!(m.resolve("/_/src/Program.cs").as_deref(), Some("https://raw.githubusercontent.com/org/repo/abc123/src/Program.cs"));
        assert_eq!(m.resolve("/elsewhere/Program.cs"), None);
        // The URL's `*` need not be at its end.
        let m = map(r#"{"documents": {"C:\\src\\*": "https://host/raw/*?ref=abc"}}"#);
        assert_eq!(m.resolve("C:\\src\\a\\b.cs").as_deref(), Some("https://host/raw/a/b.cs?ref=abc"));
    }

    #[test]
    fn the_longest_matching_prefix_wins_whatever_the_order_in_the_file() {
        let m = map(
            r#"{"documents": {
                "/_/*": "https://host/outer/*",
                "/_/external/lib/*": "https://other/lib/*",
                "/_/external/*": "https://host/external/*"
            }}"#,
        );
        assert_eq!(m.resolve("/_/external/lib/x.cs").as_deref(), Some("https://other/lib/x.cs"));
        assert_eq!(m.resolve("/_/external/y.cs").as_deref(), Some("https://host/external/y.cs"));
        assert_eq!(m.resolve("/_/z.cs").as_deref(), Some("https://host/outer/z.cs"));
    }

    #[test]
    fn an_exact_key_names_one_document() {
        let m = map(r#"{"documents": {"/_/generated.cs": "https://host/gen.cs", "/_/*": "https://host/all/*"}}"#);
        assert_eq!(m.resolve("/_/generated.cs").as_deref(), Some("https://host/gen.cs"));
        assert_eq!(m.resolve("/_/other.cs").as_deref(), Some("https://host/all/other.cs"));
    }

    #[test]
    fn paths_compare_without_case_and_separators_fold_in_the_url() {
        let m = map(r#"{"documents": {"C:\\Repo\\*": "https://host/r/*"}}"#);
        assert_eq!(m.resolve("c:\\repo\\Dir\\File.cs").as_deref(), Some("https://host/r/Dir/File.cs"));
        assert_eq!(m.resolve("C:\\REPO\\a/b\\c.cs").as_deref(), Some("https://host/r/a/b/c.cs"));
    }

    #[test]
    fn a_segment_is_escaped_as_uri_escape_data_string_escapes_it() {
        let m = map(r#"{"documents": {"/_/*": "https://host/*"}}"#);
        assert_eq!(m.resolve("/_/My Dir/C#/naïve.cs").as_deref(), Some("https://host/My%20Dir/C%23/na%C3%AFve.cs"));
    }

    #[test]
    fn a_map_that_breaks_the_star_rules_is_refused_whole() {
        for bad in [
            r#"{"documents": {"/_/*/x": "https://host/*"}}"#,
            r#"{"documents": {"/_/*": "https://host/"}}"#,
            r#"{"documents": {"/_/*": "https://host/*/*"}}"#,
            r#"{"documents": {"/_/a.cs": "https://host/*"}}"#,
            r#"{"documents": {"/_/*": 7}}"#,
            r#"{"files": {}}"#,
            r#"not json"#,
        ] {
            assert!(SourceLink::parse(bad).is_err(), "{bad}");
        }
        assert!(map(r#"{"documents": {}}"#).is_empty());
    }
}
