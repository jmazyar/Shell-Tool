//! Writes YAML, for the recipes.

/// Text that is read as exactly this text again.
pub fn text(value: &str) -> String {
    if is_plain(value) {
        value.to_owned()
    } else {
        quoted(value)
    }
}

pub fn quoted(value: &str) -> String {
    // The strings of JSON are also strings in YAML.
    serde_json::to_string(value).unwrap_or_default()
}

fn is_plain(value: &str) -> bool {
    let starts = |c: char| c.is_ascii_alphabetic() || matches!(c, '/' | '.' | '_' | '$');
    let inside = |c: char| c.is_ascii_alphanumeric() || " /._-:$@+,=()".contains(c);
    let word = value.to_ascii_lowercase();
    value.starts_with(starts)
        && value.chars().all(inside)
        && !value.ends_with([' ', ':'])
        && !value.contains(": ")
        // These would be something else than text.
        && !matches!(word.as_str(), "true" | "false" | "yes" | "no" | "on" | "off" | "null" | "y" | "n")
        && value.parse::<f64>().is_err()
        && !word.starts_with(".inf")
        && !word.starts_with(".nan")
}

/// Lines that belong to others, with their indentation.
#[derive(Default)]
pub struct Writer {
    text: String,
}

impl Writer {
    pub fn line(&mut self, depth: usize, line: impl AsRef<str>) {
        self.text.push_str(&"  ".repeat(depth));
        self.text.push_str(line.as_ref());
        self.text.push('\n');
    }

    pub fn blank(&mut self) {
        self.text.push('\n');
    }

    /// A key with a text, unless the text is empty.
    pub fn value(&mut self, depth: usize, key: &str, value: &str) {
        if !value.is_empty() {
            self.line(depth, format!("{key}: {}", text(value)));
        }
    }

    pub fn finish(self) -> String {
        self.text
    }
}

/// The lines of a field, without empty ones.
pub fn lines(text: &str) -> impl Iterator<Item = &str> {
    text.lines().map(str::trim).filter(|line| !line.is_empty())
}

/// Lines such as `NAME=value`.
pub fn pairs(text: &str) -> impl Iterator<Item = (&str, &str)> {
    lines(text).map(|line| {
        let (name, value) = line.split_once('=').unwrap_or((line, ""));
        (name.trim(), value.trim())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use yaml_rust2::YamlLoader;

    #[test]
    fn quotes_what_needs_it() {
        let values = [
            "nginx:alpine",
            "./data:/data",
            "8080:80",
            "yes",
            "1.0",
            "1e3",
            "",
            " a",
            "a: b",
            "a #b",
            "*x",
            "${DB}",
            "it's \"x\"\n",
            "- a",
            "ünï",
            ".5",
            "0x1F",
            "null",
            "@x",
            "12:30:45",
            "~",
        ];
        for value in values {
            let read = YamlLoader::load_from_str(&format!("a: {}", text(value))).unwrap();
            assert_eq!(read[0]["a"].as_str(), Some(value));
        }
        assert_eq!(text("nginx:alpine"), "nginx:alpine");
    }
}
