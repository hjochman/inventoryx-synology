// InventoryX for Synology — settings from a `.env` file that the program reads itself at start.
// Docker fixes the environment of a container when it is created, so changes in the file
// would otherwise only count after "recreate". With the file mounted into the container (see
// docker-compose.yml) a plain restart is enough. GPL-3.0-or-later.

/// The `IX_…` settings of a `.env` file: `KEY=value`, `#` comments, an optional `export `,
/// values in single or double quotes, and an unquoted value ends at ` #`. Other keys are ignored.
pub fn parse(text: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        let line = line.strip_prefix("export ").unwrap_or(line).trim_start();
        if line.is_empty() || line.starts_with('#') { continue; }
        let Some((key, value)) = line.split_once('=') else { continue };
        let key = key.trim();
        if !key.starts_with("IX_") || !key.bytes().all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_') { continue; }
        let value = value.trim();
        let value = match value.chars().next() {
            Some(q @ ('"' | '\'')) => match value[1..].find(q) {
                Some(end) => &value[1..1 + end],
                None => &value[1..],
            },
            _ => value.split(" #").next().unwrap_or("").trim_end(),
        };
        out.push((key.to_string(), value.to_string()));
    }
    out
}

/// Reads the file named by `IX_ENV_FILE` (if that is set) and makes its values the settings of
/// this process, over what the container was created with. Returns the path and the names read.
/// A file that is named but missing means no settings (the safe defaults apply); one that exists
/// but cannot be read is an error: the server must not quietly start with other settings than
/// the ones that were written down.
/// Call before any other thread exists.
pub fn load() -> Result<Option<(String, Vec<String>)>, String> {
    let Some(path) = std::env::var("IX_ENV_FILE").ok().filter(|p| !p.is_empty()) else { return Ok(None) };
    let text = match std::fs::read_to_string(&path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("IX_ENV_FILE {path}: {e}")),
    };
    let mut names = Vec::new();
    for (k, v) in parse(&text) {
        std::env::set_var(&k, v);
        names.push(k);
    }
    Ok(Some((path, names)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_settings_like_compose_does() {
        let text = "# comment\n\nIX_USER=alice\nIX_PASSWORD = \"pa ss#word\"  \nexport IX_AUTH=off # no login\n\
                    IX_ALLOWED_HOSTS=\nOTHER=1\nix_lower=2\nIX_QUOTED='a b'\nnot a setting\nIX_BAD KEY=3\nIX_PW=a#b\n";
        let got = parse(text);
        let got: Vec<(&str, &str)> = got.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
        assert_eq!(got, vec![("IX_USER", "alice"), ("IX_PASSWORD", "pa ss#word"), ("IX_AUTH", "off"),
                             ("IX_ALLOWED_HOSTS", ""), ("IX_QUOTED", "a b"), ("IX_PW", "a#b")]);
    }
}
