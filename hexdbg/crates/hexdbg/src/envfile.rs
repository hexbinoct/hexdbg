//! `envFile`, the launch setting the C# extension takes: environment variables for the
//! program from a dotenv-style file, under the configuration's own `env`, which wins where
//! both name a variable.
//!
//! One `KEY=VALUE` per line; blank lines and `#` comments skipped; an `export ` prefix
//! allowed; a value in double quotes has `\n`, `\"` and `\\` read as escapes, one in single
//! quotes is taken as it stands, and an unquoted one is trimmed. A line with no `=` or an
//! empty name is an error naming the line, so a typo does not silently drop a variable.

/// The variables `text` sets, in file order.
pub fn parse(text: &str) -> Result<Vec<(String, String)>, String> {
    let mut out = Vec::new();
    for (n, raw) in text.lines().enumerate() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let line = line.strip_prefix("export ").map(str::trim_start).unwrap_or(line);
        let (key, value) = line.split_once('=').ok_or_else(|| format!("line {}: {raw:?} is not KEY=VALUE", n + 1))?;
        let key = key.trim();
        if key.is_empty() {
            return Err(format!("line {}: {raw:?} has no name before '='", n + 1));
        }
        let value = value.trim();
        let value = if value.len() >= 2 && value.starts_with('"') && value.ends_with('"') {
            let mut s = String::new();
            let mut chars = value[1..value.len() - 1].chars();
            while let Some(c) = chars.next() {
                match (c, chars.clone().next()) {
                    ('\\', Some('n')) => {
                        s.push('\n');
                        chars.next();
                    }
                    ('\\', Some(e @ ('"' | '\\'))) => {
                        s.push(e);
                        chars.next();
                    }
                    (c, _) => s.push(c),
                }
            }
            s
        } else if value.len() >= 2 && value.starts_with('\'') && value.ends_with('\'') {
            value[1..value.len() - 1].to_string()
        } else {
            value.to_string()
        };
        out.push((key.to_string(), value));
    }
    Ok(out)
}

/// The program's environment overrides: the file's, then `env`'s over them.
pub fn merge(file: Vec<(String, String)>, env: Vec<(String, String)>) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = file.into_iter().filter(|(k, _)| !env.iter().any(|(e, _)| e == k)).collect();
    // A name the file sets twice: the later line wins, as a shell's would.
    let mut seen = std::collections::HashSet::new();
    out.reverse();
    out.retain(|(k, _)| seen.insert(k.clone()));
    out.reverse();
    out.extend(env);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_dotenv_file_reads_as_its_variables() {
        let text = "# comment\n\nA=1\nexport B = two words \nC=\"x\\ny \\\"q\\\"\"\nD='$NOT ${EXPANDED}'\nE=\nA=again\n";
        let vars = parse(text).unwrap();
        assert_eq!(
            vars,
            [("A", "1"), ("B", "two words"), ("C", "x\ny \"q\""), ("D", "$NOT ${EXPANDED}"), ("E", ""), ("A", "again")]
                .map(|(k, v)| (k.to_string(), v.to_string()))
        );
        let merged = merge(vars, vec![("B".into(), "from env".into())]);
        assert_eq!(merged.iter().find(|(k, _)| k == "A").unwrap().1, "again");
        assert_eq!(merged.iter().find(|(k, _)| k == "B").unwrap().1, "from env");
        assert_eq!(merged.iter().filter(|(k, _)| k == "A").count(), 1);
    }

    #[test]
    fn a_line_that_sets_nothing_is_an_error() {
        assert_eq!(parse("A=1\nnonsense\n").unwrap_err(), "line 2: \"nonsense\" is not KEY=VALUE");
        assert!(parse("=1").is_err());
    }
}
