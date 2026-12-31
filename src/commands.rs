//! The commands and recipes that come with the app, and the values that are
//! filled into them.

use crate::assist::FileKind;
use std::sync::LazyLock;

#[derive(Debug)]
pub struct Command {
    pub group: &'static str,
    pub text: &'static str,
    pub about: &'static str,
    /// It deletes, stops, or overwrites something.
    pub careful: bool,
}

pub static COMMANDS: LazyLock<Vec<Command>> =
    LazyLock::new(|| read(include_str!("../assets/commands.txt")));

fn read(text: &'static str) -> Vec<Command> {
    let mut group = "";
    let mut commands = Vec::new();
    for line in text
        .lines()
        .filter(|line| !line.is_empty() && !line.starts_with("# "))
    {
        if let Some(name) = line.strip_prefix('[') {
            group = name.trim_end_matches(']');
        } else if let Some((text, about)) = line.rsplit_once(" | ") {
            let bare = text.strip_prefix("! ");
            commands.push(Command {
                group,
                text: bare.unwrap_or(text),
                about,
                careful: bare.is_some(),
            });
        }
    }
    commands
}

/// A file, or a part of one.
#[derive(Debug)]
pub struct Recipe {
    pub kind: FileKind,
    /// Not for parts of files.
    pub file: Option<&'static str>,
    pub title: &'static str,
    pub about: &'static str,
    pub text: &'static str,
}

pub static RECIPES: LazyLock<Vec<Recipe>> = LazyLock::new(|| {
    let text = include_str!("../assets/recipes.txt");
    let parts = text.trim_start_matches("=== ").split("\n=== ");
    parts
        .map(|part| {
            let (head, body) = part.split_once('\n').expect("a recipe has a text");
            let mut head = head.split(" | ");
            let mut next = || {
                head.next()
                    .expect("a recipe has four parts in its first line")
            };
            Recipe {
                kind: FileKind::named(next()).expect("the kind of a recipe is known"),
                file: Some(next()).filter(|name| *name != "-"),
                title: next(),
                about: next(),
                text: body.trim_end_matches('\n'),
            }
        })
        .collect()
});

/// Something to fill in: `{{name}}` or `{{name=value}}`.
#[derive(Clone, Debug, PartialEq)]
pub struct Blank {
    pub name: String,
    pub value: String,
}

/// Finds the next one: where it starts and ends, and its inside.
fn next_blank(text: &str, from: usize) -> Option<(usize, usize, &str)> {
    let mut at = from;
    while let Some(found) = text[at..].find("{{") {
        let mut start = at + found;
        // In `${{{name}}}`, the last two are meant.
        while text[start + 2..].starts_with('{') {
            start += 1;
        }
        let rest = &text[start + 2..];
        let end = rest.find("}}")?;
        let inside = &rest[..end];
        // Others use braces, too, as in `{{.Names}}` and `${{ github.actor }}`.
        let name = inside.split('=').next().unwrap_or_default();
        let fits = |c: char| c.is_ascii_lowercase() || c == ' ';
        if name.starts_with(|c: char| c.is_ascii_lowercase()) && name.chars().all(fits) {
            return Some((start, start + 2 + end + 2, inside));
        }
        at = start + 2;
    }
    None
}

/// What has to be filled in, each name once.
pub fn blanks(text: &str) -> Vec<Blank> {
    let mut blanks: Vec<Blank> = Vec::new();
    let mut at = 0;
    while let Some((_, end, inside)) = next_blank(text, at) {
        let (name, value) = inside.split_once('=').unwrap_or((inside, ""));
        match blanks.iter_mut().find(|blank| blank.name == name) {
            Some(blank) if blank.value.is_empty() => blank.value = value.to_owned(),
            Some(_) => {}
            None => blanks.push(Blank {
                name: name.to_owned(),
                value: value.to_owned(),
            }),
        }
        at = end;
    }
    blanks
}

pub fn fill(text: &str, blanks: &[Blank]) -> String {
    let mut out = String::new();
    let mut at = 0;
    while let Some((start, end, inside)) = next_blank(text, at) {
        out.push_str(&text[at..start]);
        let name = inside.split('=').next().unwrap_or_default();
        match blanks.iter().find(|blank| blank.name == name) {
            Some(blank) => out.push_str(&blank.value),
            None => out.push_str(&text[start..end]),
        }
        at = end;
    }
    out.push_str(&text[at..]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::assist::check;

    #[test]
    fn has_commands() {
        assert!(COMMANDS.len() > 150, "{}", COMMANDS.len());
        for command in COMMANDS.iter() {
            assert!(!command.about.is_empty() && !command.group.is_empty());
            assert!(!command.about.contains("{{"), "{command:?}");
        }
        let find = |text: &str| COMMANDS.iter().find(|c| c.text.starts_with(text)).unwrap();
        assert!(find("rm -r").careful && !find("ls").careful);
        assert!(find("sort {{file}}").text.ends_with("sort -rn"));
    }

    #[test]
    fn fills_in_values() {
        let text = "cp {{from}} {{to=.}} && ls {{from}} --format '{{.Names}}' ${{ x }}";
        let mut found = blanks(text);
        assert_eq!(found.len(), 2);
        assert_eq!(
            (found[0].name.as_str(), found[1].value.as_str()),
            ("from", ".")
        );
        found[0].value = "a b".into();
        assert_eq!(
            fill(text, &found),
            "cp a b . && ls a b --format '{{.Names}}' ${{ x }}"
        );
        assert_eq!(fill("${{{name=x}}}", &blanks("${{{name=x}}}")), "${x}");
    }

    #[test]
    fn has_recipes_without_mistakes() {
        assert!(RECIPES.len() > 30);
        for recipe in RECIPES.iter() {
            let text = fill(recipe.text, &blanks(recipe.text));
            assert_eq!(check_part(recipe, &text), [], "{}", recipe.title);
            if let (Some(file), Ok(folder)) = (recipe.file, std::env::var("RECIPES")) {
                let title = recipe.title.replace(' ', "-");
                let file = file.rsplit('/').next().unwrap();
                std::fs::write(format!("{folder}/{title}.{file}"), text + "\n").unwrap();
            }
        }
    }

    fn check_part(recipe: &Recipe, text: &str) -> Vec<crate::assist::Problem> {
        // Parts of files lack what is around them.
        match recipe.file {
            Some(_) => check(recipe.kind, text),
            None if recipe.kind.is_yaml() => check(FileKind::Yaml, text),
            None if recipe.kind == FileKind::Dockerfile => Vec::new(),
            None => check(recipe.kind, text),
        }
    }
}
