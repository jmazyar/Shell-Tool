//! Help in the editor: what kind of file it is, what could be written next,
//! what is wrong, and which commands fit.

use crate::files::quoted;
use std::collections::BTreeSet;
use std::ops::Range;
use std::sync::LazyLock;
use yaml_rust2::{Yaml, YamlLoader};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum FileKind {
    #[default]
    Text,
    Compose,
    Kubernetes,
    Terraform,
    Dockerfile,
    Ansible,
    CloudInit,
    GitHub,
    Nginx,
    Systemd,
    Shell,
    Yaml,
    Json,
}

impl FileKind {
    pub const ALL: [Self; 13] = [
        Self::Text,
        Self::Compose,
        Self::Kubernetes,
        Self::Terraform,
        Self::Dockerfile,
        Self::Ansible,
        Self::CloudInit,
        Self::GitHub,
        Self::Nginx,
        Self::Systemd,
        Self::Shell,
        Self::Yaml,
        Self::Json,
    ];

    pub fn title(self) -> &'static str {
        match self {
            Self::Text => "Text",
            Self::Compose => "Docker Compose",
            Self::Kubernetes => "Kubernetes",
            Self::Terraform => "Terraform",
            Self::Dockerfile => "Dockerfile",
            Self::Ansible => "Ansible",
            Self::CloudInit => "cloud-init",
            Self::GitHub => "GitHub Actions",
            Self::Nginx => "nginx",
            Self::Systemd => "systemd",
            Self::Shell => "Shell script",
            Self::Yaml => "YAML",
            Self::Json => "JSON",
        }
    }

    /// The name in the files with words and recipes.
    pub fn named(name: &str) -> Option<Self> {
        Some(match name {
            "compose" => Self::Compose,
            "kubernetes" => Self::Kubernetes,
            "terraform" => Self::Terraform,
            "dockerfile" => Self::Dockerfile,
            "ansible" => Self::Ansible,
            "cloud-init" => Self::CloudInit,
            "github" => Self::GitHub,
            "nginx" => Self::Nginx,
            "systemd" => Self::Systemd,
            "shell" => Self::Shell,
            _ => return None,
        })
    }

    pub fn is_yaml(self) -> bool {
        matches!(
            self,
            Self::Compose
                | Self::Kubernetes
                | Self::Ansible
                | Self::CloudInit
                | Self::GitHub
                | Self::Yaml
        )
    }

    /// Tells it from the path, and where that is not enough, from the text.
    pub fn of(path: &str, text: &str) -> Self {
        let path = path.to_lowercase();
        let name = path.rsplit('/').next().unwrap_or_default();
        let (stem, extension) = name.rsplit_once('.').unwrap_or((name, ""));
        if name.starts_with("dockerfile")
            || name.starts_with("containerfile")
            || extension == "dockerfile"
        {
            return Self::Dockerfile;
        }
        match extension {
            "tf" | "tfvars" | "hcl" | "tofu" => return Self::Terraform,
            "service" | "timer" | "socket" | "mount" | "target" => return Self::Systemd,
            "sh" | "bash" | "zsh" => return Self::Shell,
            "json" | "tfstate" => return Self::Json,
            "conf" if path.contains("nginx") => return Self::Nginx,
            "yml" | "yaml" => {
                let has = |start: &str| text.lines().any(|line| line.starts_with(start));
                return if stem.starts_with("docker-compose") || stem.starts_with("compose") {
                    Self::Compose
                } else if text.starts_with("#cloud-config") {
                    Self::CloudInit
                } else if path.contains(".github/workflows/") {
                    Self::GitHub
                } else if has("apiVersion:") {
                    Self::Kubernetes
                } else if has("services:") {
                    Self::Compose
                } else if has("- hosts:")
                    || has("  hosts:")
                    || path.contains("/tasks/")
                    || stem.starts_with("playbook")
                {
                    Self::Ansible
                } else {
                    Self::Yaml
                };
            }
            _ => {}
        }
        if text.starts_with("#!") && text.lines().next().is_some_and(|line| line.ends_with("sh")) {
            Self::Shell
        } else if path.contains("nginx") && text.contains("server") {
            Self::Nginx
        } else {
            Self::Text
        }
    }

    /// What one step of indentation is.
    pub fn indent(self) -> &'static str {
        match self {
            Self::Nginx => "    ",
            Self::Text => "\t",
            _ => "  ",
        }
    }

    /// What starts a comment.
    pub fn comment(self) -> Option<&'static str> {
        match self {
            Self::Json | Self::Text => None,
            _ => Some("#"),
        }
    }
}

pub struct Word {
    kind: FileKind,
    place: &'static str,
    pub text: &'static str,
    pub about: &'static str,
}

static WORDS: LazyLock<Vec<Word>> = LazyLock::new(|| {
    let mut words = Vec::new();
    let (mut kind, mut place) = (FileKind::Text, "");
    for line in include_str!("../assets/words.txt").lines() {
        let head = line
            .strip_prefix('[')
            .and_then(|rest| rest.strip_suffix(']'));
        if let Some((name, rest)) = head.and_then(|head| head.split_once(' ')) {
            kind = FileKind::named(name).expect("the kind of the words is known");
            place = rest;
        } else if let Some((text, about)) = line.rsplit_once(" | ") {
            words.push(Word {
                kind,
                place,
                text,
                about,
            });
        }
    }
    words
});

/// What is before the cursor on its line. `cursor` is in bytes.
fn line_before(text: &str, cursor: usize) -> &str {
    let start = text[..cursor].rfind('\n').map_or(0, |at| at + 1);
    &text[start..cursor]
}

/// The keys that the line at the cursor is in, from the outside.
fn yaml_path(text: &str, cursor: usize) -> Vec<String> {
    let own = line_before(text, cursor);
    // In `- name`, the key starts after the dash.
    let depth_of = |line: &str| {
        let bare = line.trim_start_matches([' ', '-']);
        (line.len() - bare.len(), bare.to_owned())
    };
    let mut depth = depth_of(own).0;
    let start = cursor - own.len();
    let mut path = Vec::new();
    for line in text[..start].lines().rev() {
        if line.starts_with("---") {
            break;
        }
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let (key_depth, bare) = depth_of(line);
        let dash = line.len() - line.trim_start().len();
        // The key is above when it is further left. A list can be right below
        // its key, at the same depth, so for a list the dash counts.
        if key_depth < depth
            && let Some((key, _)) = bare.split_once(':')
        {
            path.push(key.trim_matches('"').to_owned());
            depth = if key_depth > dash { dash + 1 } else { dash };
        }
        if depth == 0 {
            break;
        }
    }
    path.reverse();
    path
}

/// The blocks that the cursor is in, such as `resource` and `lifecycle`.
fn block_path(text: &str, cursor: usize) -> Vec<String> {
    let mut path = Vec::new();
    for line in text[..cursor].lines() {
        let line = without_strings(line, true);
        for (at, c) in line.char_indices() {
            match c {
                '{' => {
                    let word = line[..at].split_whitespace().next().unwrap_or_default();
                    path.push(word.to_owned());
                }
                '}' => {
                    path.pop();
                }
                _ => {}
            }
        }
    }
    path
}

/// The line with everything in quotes blanked out, and without its comment.
fn without_strings(line: &str, slashes: bool) -> String {
    let mut out = String::new();
    let mut quote = false;
    let mut letters = line.chars().peekable();
    while let Some(c) = letters.next() {
        match c {
            '\\' if quote => {
                letters.next();
            }
            '"' => quote = !quote,
            '#' if !quote => break,
            '/' if slashes && !quote && letters.peek() == Some(&'/') => break,
            c if !quote => out.push(c),
            _ => {}
        }
    }
    out
}

/// What could be written at the cursor, and the part of the text that it
/// replaces. `cursor` is in bytes.
pub fn suggest(kind: FileKind, text: &str, cursor: usize) -> (Range<usize>, Vec<&'static Word>) {
    let before = line_before(text, cursor);
    let typed = match kind {
        // Where a line has one instruction, all of it is looked at.
        FileKind::Shell | FileKind::Nginx | FileKind::Dockerfile | FileKind::Systemd => {
            before.trim_start()
        }
        _ => before.trim_start_matches([' ', '\t', '-']),
    };
    let range = cursor - typed.len()..cursor;
    let nothing = (range.clone(), Vec::new());
    if typed.starts_with('#') && kind != FileKind::Shell {
        return nothing;
    }
    let path = if kind.is_yaml() {
        yaml_path(text, cursor)
    } else if kind == FileKind::Terraform {
        block_path(text, cursor)
    } else {
        Vec::new()
    };
    let fits = |place: &str| match place {
        "any" => true,
        "top" => path.is_empty(),
        place => match place.strip_suffix(".*") {
            Some(outer) => path.len() >= 2 && path[path.len() - 2] == outer,
            None => path.last().is_some_and(|last| last == place),
        },
    };
    let lower = typed.to_lowercase();
    let mut words: Vec<_> = WORDS
        .iter()
        .filter(|word| word.kind == kind && fits(word.place))
        .filter(|word| word.text.to_lowercase().starts_with(&lower) && word.text != typed)
        .collect();
    // Those that are in the same place already are not wanted again.
    if typed.is_empty() && kind.is_yaml() {
        let indent = before.len();
        let near = text[..cursor].lines().rev().skip(1);
        let used: BTreeSet<_> = near
            .take_while(|line| {
                line.trim().is_empty() || line.len() - line.trim_start().len() >= indent
            })
            .filter(|line| line.len() - line.trim_start_matches([' ', '-']).len() == indent)
            .filter_map(|line| line.trim_start_matches([' ', '-']).split(':').next())
            .collect();
        words.retain(|word| !used.contains(word.text.split(':').next().unwrap_or_default()));
    }
    (range, words)
}

/// Where the cursor goes in a text that was inserted: between the first
/// quotes or braces, or at the end.
pub fn cursor_in(text: &str) -> usize {
    let empty = ["\"\"", "{}", "[]", "[[ ]]"];
    empty
        .iter()
        .filter_map(|pair| text.find(pair).map(|at| at + pair.len() / 2))
        .min()
        .unwrap_or(text.len())
}

/// Puts a recipe at the cursor, with the indentation of its place. Returns the
/// text and the new cursor, both in bytes.
pub fn insert(text: &str, cursor: usize, part: &str) -> (String, usize) {
    let before = line_before(text, cursor);
    let end = text[cursor..]
        .find('\n')
        .map_or(text.len(), |at| cursor + at);
    let line = &text[cursor - before.len()..end];
    let indent: String = line
        .chars()
        .take_while(|c| matches!(c, ' ' | '\t'))
        .collect();
    let part: Vec<_> = part
        .lines()
        .map(|line| {
            if line.is_empty() {
                String::new()
            } else {
                format!("{indent}{line}")
            }
        })
        .collect();
    let part = part.join("\n");
    // On a line with text, it goes below.
    let (start, part) = if line.trim().is_empty() {
        (cursor - before.len(), part)
    } else {
        (end, format!("\n{part}"))
    };
    let cursor = start + part.len();
    (format!("{}{part}{}", &text[..start], &text[end..]), cursor)
}

#[derive(Clone, Debug, PartialEq)]
pub struct Problem {
    /// From 1, if it is known.
    pub line: Option<usize>,
    pub text: String,
}

/// Looks for mistakes. The program itself finds more. See `commands`.
pub fn check(kind: FileKind, text: &str) -> Vec<Problem> {
    let mut problems = Vec::new();
    match kind {
        _ if kind.is_yaml() => check_yaml(kind, text, &mut problems),
        FileKind::Json if !text.trim().is_empty() => {
            if let Err(error) = serde_json::from_str::<serde::de::IgnoredAny>(text) {
                problems.push(Problem {
                    line: Some(error.line()),
                    text: format!("This is not valid JSON: {error}"),
                });
            }
        }
        FileKind::Terraform | FileKind::Nginx => check_braces(kind, text, &mut problems),
        FileKind::Dockerfile => check_dockerfile(text, &mut problems),
        FileKind::Systemd => {
            for (number, line) in text.lines().enumerate() {
                let line = line.trim();
                let fine =
                    line.is_empty() || line.starts_with(['#', ';', '[']) || line.contains('=');
                let goes_on = number > 0
                    && text
                        .lines()
                        .nth(number - 1)
                        .is_some_and(|line| line.ends_with('\\'));
                if !fine && !goes_on {
                    problems.push(Problem {
                        line: Some(number + 1),
                        text: "Such a line looks like Name=value.".to_owned(),
                    });
                }
            }
        }
        FileKind::Shell if text.contains('\r') => problems.push(Problem {
            line: Some(1),
            text: "The line breaks are those of Windows. Shells do not run this.".to_owned(),
        }),
        _ => {}
    }
    problems
}

/// The first line that starts with a key, for a problem with it.
fn line_of(text: &str, key: &str) -> Option<usize> {
    let starts = |line: &str| {
        let line = line.trim_start_matches([' ', '-', '"']);
        line.strip_prefix(key)
            .is_some_and(|rest| rest.trim_start_matches('"').starts_with(':'))
    };
    text.lines().position(starts).map(|index| index + 1)
}

fn check_yaml(kind: FileKind, text: &str, problems: &mut Vec<Problem>) {
    for (number, line) in text.lines().enumerate() {
        let indent = &line[..line.len() - line.trim_start().len()];
        if indent.contains('\t') {
            problems.push(Problem {
                line: Some(number + 1),
                text: "YAML does not allow tabs before the text. Use spaces.".to_owned(),
            });
            return;
        }
    }
    let files = match YamlLoader::load_from_str(text) {
        Ok(files) => files,
        Err(error) => {
            problems.push(Problem {
                line: Some(error.marker().line()),
                text: yaml_error(error.info()),
            });
            return;
        }
    };
    let mut say = |key: &str, message: String| {
        problems.push(Problem {
            line: line_of(text, key),
            text: message,
        });
    };
    match kind {
        FileKind::Compose => {
            if let Some(file) = files.first() {
                check_compose(file, &mut say);
            }
        }
        FileKind::Kubernetes => {
            for file in files.iter().filter(|file| !file.is_null()) {
                check_kubernetes(file, &mut say);
            }
        }
        _ => {}
    }
}

/// The names of the words for a place.
fn known(kind: FileKind, place: &str) -> BTreeSet<&'static str> {
    let words = WORDS.iter().filter(|w| w.kind == kind && w.place == place);
    words.filter_map(|w| w.text.split(':').next()).collect()
}

fn keys(yaml: &Yaml) -> Vec<&str> {
    let keys = yaml.as_hash().into_iter().flat_map(|hash| hash.keys());
    keys.filter_map(Yaml::as_str).collect()
}

/// The word that was probably meant.
fn meant(word: &str, known: &BTreeSet<&'static str>) -> Option<&'static str> {
    let close = known.iter().map(|other| (distance(word, other), *other));
    let (distance, other) = close.min()?;
    (distance > 0 && distance <= 2 && word.len() > 3).then_some(other)
}

/// How many letters differ.
fn distance(a: &str, b: &str) -> usize {
    let b: Vec<char> = b.chars().collect();
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, x) in a.chars().enumerate() {
        let mut corner = row[0];
        row[0] = i + 1;
        for (j, y) in b.iter().enumerate() {
            let cost = corner + usize::from(x != *y);
            corner = row[j + 1];
            row[j + 1] = cost.min(row[j] + 1).min(corner + 1);
        }
    }
    row[b.len()]
}

fn check_compose(file: &Yaml, say: &mut dyn FnMut(&str, String)) {
    let services = &file["services"];
    if services.as_hash().is_none() {
        say("services", "There are no services.".to_owned());
        return;
    }
    let options = known(FileKind::Compose, "services.*");
    let names = keys(services);
    let volumes = keys(&file["volumes"]);
    let networks = keys(&file["networks"]);
    for name in &names {
        let service = &services[*name];
        if service.as_hash().is_none() {
            say(name, format!("The service {name} is empty."));
            continue;
        }
        let has = |key: &str| !service[key].is_badvalue();
        if !has("image") && !has("build") && !has("extends") {
            say(
                name,
                format!("The service {name} needs an image or a build."),
            );
        }
        for key in keys(service) {
            if let Some(other) = meant(key, &options) {
                say(key, format!("{key} is not known. Is {other} meant?"));
            }
        }
        // Lists of texts, or with a key for each.
        let entries = |key: &str| -> Vec<String> {
            let list = service[key].as_vec().into_iter().flatten();
            let list = list.filter_map(|entry| entry.as_str().or(entry["source"].as_str()));
            list.chain(keys(&service[key])).map(str::to_owned).collect()
        };
        for need in entries("depends_on") {
            if !names.contains(&need.as_str()) {
                say(
                    "depends_on",
                    format!("{name} waits for {need}, which is not there."),
                );
            }
        }
        for volume in entries("volumes") {
            let (from, inside) = volume.split_once(':').unwrap_or((&volume, ""));
            let named = !inside.is_empty()
                && !from.starts_with(['/', '.', '~', '$', '\\'])
                && from.len() > 1;
            if named && !volumes.contains(&from) {
                say(
                    "volumes",
                    format!("The volume {from} is missing under volumes at the end."),
                );
            }
        }
        for network in entries("networks") {
            if network != "default" && !networks.contains(&network.as_str()) {
                say(
                    "networks",
                    format!("The network {network} is missing under networks at the end."),
                );
            }
        }
        for port in service["ports"].as_vec().into_iter().flatten() {
            if port.as_i64().is_none() && port.as_str().is_none() && port.as_hash().is_none() {
                say("ports", format!("Write the ports of {name} in quotes."));
            }
        }
    }
}

fn check_kubernetes(file: &Yaml, say: &mut dyn FnMut(&str, String)) {
    let kind = file["kind"].as_str().unwrap_or("");
    if kind.is_empty() {
        say("apiVersion", "The kind is missing.".to_owned());
        return;
    }
    if kind == "List" || kind == "Kustomization" {
        return;
    }
    let Some(version) = file["apiVersion"].as_str() else {
        say("kind", format!("The apiVersion of the {kind} is missing."));
        return;
    };
    let right = match kind {
        "Deployment" | "StatefulSet" | "DaemonSet" | "ReplicaSet" => "apps/v1",
        "Service"
        | "ConfigMap"
        | "Secret"
        | "Pod"
        | "Namespace"
        | "PersistentVolumeClaim"
        | "ServiceAccount" => "v1",
        "Job" | "CronJob" => "batch/v1",
        "Ingress" | "NetworkPolicy" => "networking.k8s.io/v1",
        _ => version,
    };
    // Others may use the same names for their own kinds.
    let of_kubernetes = !version.contains('.') || version.contains(".k8s.io/");
    if version != right && of_kubernetes {
        say(
            "apiVersion",
            format!("The apiVersion of a {kind} is {right}."),
        );
    }
    let about = &file["metadata"];
    if about["name"].is_badvalue() && about["generateName"].is_badvalue() {
        say("metadata", format!("The {kind} has no name."));
    }
    let spec = &file["spec"];
    let pod = match kind {
        "Pod" => spec,
        "CronJob" => &spec["jobTemplate"]["spec"]["template"]["spec"],
        "Deployment" | "StatefulSet" | "DaemonSet" | "Job" => &spec["template"]["spec"],
        _ => return,
    };
    if matches!(kind, "Deployment" | "StatefulSet" | "DaemonSet") {
        let labels = &spec["template"]["metadata"]["labels"];
        let wanted = &spec["selector"]["matchLabels"];
        if keys(wanted).is_empty() && spec["selector"]["matchExpressions"].is_badvalue() {
            say(
                "spec",
                format!("The {kind} has no selector with matchLabels."),
            );
        }
        for key in keys(wanted) {
            if labels[key] != wanted[key] {
                say(
                    "matchLabels",
                    format!("The pods of the {kind} do not have the label {key} of its selector."),
                );
            }
        }
    }
    let containers = pod["containers"]
        .as_vec()
        .map(Vec::as_slice)
        .unwrap_or_default();
    if containers.is_empty() {
        say("template", format!("The {kind} has no containers."));
    }
    let options = known(FileKind::Kubernetes, "containers");
    let volumes = pod["volumes"].as_vec().into_iter().flatten();
    let mut volumes: Vec<_> = volumes.filter_map(|v| v["name"].as_str()).collect();
    let claims = spec["volumeClaimTemplates"].as_vec().into_iter().flatten();
    volumes.extend(claims.filter_map(|claim| claim["metadata"]["name"].as_str()));
    for container in containers {
        let name = container["name"].as_str().unwrap_or("without a name");
        for key in ["name", "image"] {
            if container[key].is_badvalue() {
                say("containers", format!("The container {name} has no {key}."));
            }
        }
        for key in keys(container) {
            if let Some(other) = meant(key, &options) {
                say(key, format!("{key} is not known. Is {other} meant?"));
            }
        }
        for mount in container["volumeMounts"].as_vec().into_iter().flatten() {
            let volume = mount["name"].as_str().unwrap_or_default();
            if !volumes.contains(&volume) {
                say(
                    "volumeMounts",
                    format!("The volume {volume} is missing under volumes of the pod."),
                );
            }
        }
    }
}

fn check_braces(kind: FileKind, text: &str, problems: &mut Vec<Problem>) {
    let mut open: Vec<(char, usize)> = Vec::new();
    // The word that ends a text of several lines.
    let mut until: Option<String> = None;
    let mut say = |line: usize, text: String| {
        problems.push(Problem {
            line: Some(line),
            text,
        });
    };
    for (index, line) in text.lines().enumerate() {
        let number = index + 1;
        if let Some(end) = &until {
            if line.trim() == end {
                until = None;
            }
            continue;
        }
        if kind == FileKind::Terraform {
            let plain = line.replace("\\\\", "").replace("\\\"", "");
            // Values inside of a text can have quotes of their own.
            if !plain.contains("${")
                && !plain.trim_start().starts_with(['#', '/', '*'])
                && plain.matches('"').count() % 2 == 1
            {
                say(number, "A quotation mark is missing.".to_owned());
                return;
            }
        }
        let bare = without_strings(line, kind == FileKind::Terraform);
        if kind == FileKind::Terraform
            && let Some((_, end)) = bare.split_once("<<")
        {
            until = Some(end.trim_start_matches('-').trim().to_owned());
            continue;
        }
        for c in bare.chars() {
            match c {
                '{' | '[' | '(' => open.push((c, number)),
                '}' | ']' | ')' => {
                    let wanted = match c {
                        '}' => '{',
                        ']' => '[',
                        _ => '(',
                    };
                    match open.pop() {
                        Some((opened, _)) if opened == wanted => {}
                        Some((opened, at)) => {
                            say(
                                number,
                                format!("{c} does not fit the {opened} of line {at}."),
                            );
                            return;
                        }
                        None => {
                            say(number, format!("Nothing was opened for this {c}."));
                            return;
                        }
                    }
                }
                _ => {}
            }
        }
        if kind == FileKind::Nginx {
            let bare = bare.trim();
            let inside = text
                .lines()
                .nth(index + 1)
                .map(str::trim)
                .unwrap_or_default();
            // A long line may go on in the next one.
            let ends = bare.is_empty() || bare.ends_with([';', '{', '}']);
            if !ends
                && (inside.is_empty()
                    || inside.ends_with(['{', '}'])
                    || inside.ends_with(';') && !bare.contains("log_format"))
                && !line.contains(['"', '\''])
            {
                say(number, "There is no ; at the end of the line.".to_owned());
            }
        }
    }
    if let Some((c, at)) = open.pop() {
        say(at, format!("This {c} is never closed."));
    } else if let Some(end) = until {
        say(
            text.lines().count(),
            format!("The text until {end} never ends."),
        );
    }
}

fn check_dockerfile(text: &str, problems: &mut Vec<Problem>) {
    let instructions = known(FileKind::Dockerfile, "any");
    let instructions: BTreeSet<_> = instructions
        .iter()
        .filter_map(|text| text.split_whitespace().next())
        .chain(["ONBUILD", "MAINTAINER"])
        .collect();
    let (mut goes_on, mut until, mut first) = (false, None::<String>, true);
    for (index, line) in text.lines().enumerate() {
        let trimmed = line.trim();
        if let Some(end) = &until {
            if trimmed == end {
                until = None;
            }
            continue;
        }
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let start = !goes_on;
        goes_on = trimmed.ends_with('\\') || trimmed.ends_with('`');
        if !start {
            continue;
        }
        let word = trimmed
            .split_whitespace()
            .next()
            .unwrap_or_default()
            .to_uppercase();
        if !instructions.contains(word.as_str()) {
            problems.push(Problem {
                line: Some(index + 1),
                text: format!("{word} is not an instruction of a Dockerfile."),
            });
        } else if first && word != "ARG" {
            first = false;
            if word != "FROM" {
                problems.push(Problem {
                    line: Some(index + 1),
                    text: "A Dockerfile starts with FROM.".to_owned(),
                });
            }
        }
        if matches!(word.as_str(), "RUN" | "COPY" | "ADD")
            && let Some((_, end)) = trimmed.split_once("<<")
        {
            let end = end.trim_start_matches('-').split_whitespace().next();
            until = end.map(|end| end.trim_matches(['"', '\'']).to_owned());
        }
    }
}

/// A command for the terminal that works with a file.
pub struct Suggested {
    pub text: String,
    pub about: &'static str,
    pub careful: bool,
}

/// What to do with the file at `path`.
pub fn commands(kind: FileKind, path: &str) -> Vec<Suggested> {
    let file = quoted(path);
    let folder = quoted(&crate::files::parent(path));
    let name = crate::files::name_of(path);
    let unit = quoted(name);
    // A `!` marks what changes something.
    let list: Vec<(String, &'static str)> = match kind {
        FileKind::Compose => vec![
            (
                format!("docker compose -f {file} config -q"),
                "Check the file",
            ),
            (
                format!("docker compose -f {file} up -d"),
                "Start everything",
            ),
            (format!("docker compose -f {file} ps"), "Show the services"),
            (
                format!("docker compose -f {file} logs -f --tail 100"),
                "Follow the logs",
            ),
            (
                format!("! docker compose -f {file} down"),
                "Stop everything. Volumes stay.",
            ),
        ],
        FileKind::Kubernetes => vec![
            (
                format!("kubectl apply --dry-run=server -f {file}"),
                "Let the cluster check the file",
            ),
            (format!("kubectl diff -f {file}"), "Show what would change"),
            (
                format!("! kubectl apply -f {file}"),
                "Make the cluster match the file",
            ),
            (format!("kubectl get -f {file}"), "Show what is there"),
            (
                format!("! kubectl delete -f {file}"),
                "Delete what is in the file",
            ),
        ],
        FileKind::Terraform => vec![
            (
                format!("terraform -chdir={folder} init"),
                "Get the providers. Needed first.",
            ),
            (format!("terraform -chdir={folder} fmt"), "Format the files"),
            (
                format!("terraform -chdir={folder} validate"),
                "Check the files",
            ),
            (
                format!("terraform -chdir={folder} plan"),
                "Show what would change",
            ),
            (
                format!("! terraform -chdir={folder} apply"),
                "Make the changes",
            ),
        ],
        FileKind::Dockerfile => vec![
            (
                format!("docker build --check -f {file} {folder}"),
                "Check the file",
            ),
            (
                format!("docker build -t app -f {file} {folder}"),
                "Build the image",
            ),
            ("docker run --rm -it app".to_owned(), "Try the image"),
        ],
        FileKind::Ansible => vec![
            (
                format!("ansible-playbook --syntax-check {file}"),
                "Check the file",
            ),
            (
                format!("ansible-playbook --check --diff {file}"),
                "Show what would change",
            ),
            (format!("! ansible-playbook {file}"), "Run it"),
        ],
        FileKind::CloudInit => vec![(
            format!("cloud-init schema --config-file {file}"),
            "Check the file",
        )],
        FileKind::Nginx => vec![
            ("sudo nginx -t".to_owned(), "Check all settings"),
            (
                "! sudo systemctl reload nginx".to_owned(),
                "Take over the new settings",
            ),
        ],
        FileKind::Systemd => vec![
            (format!("systemd-analyze verify {file}"), "Check the file"),
            (
                "sudo systemctl daemon-reload".to_owned(),
                "Read changed files",
            ),
            (
                format!("! sudo systemctl enable --now {unit}"),
                "Start it now and with the system",
            ),
            (format!("systemctl status {unit}"), "Show whether it runs"),
            (
                format!("journalctl -u {unit} -n 50 --no-pager"),
                "Show its log",
            ),
        ],
        FileKind::Shell => vec![
            (
                format!("bash -n {file}"),
                "Check the script without running it",
            ),
            (
                format!("shellcheck {file}"),
                "Look for common mistakes, if installed",
            ),
            (format!("chmod +x {file}"), "Make it executable"),
            (format!("! bash {file}"), "Run it"),
        ],
        FileKind::Json => vec![(format!("jq . {file}"), "Show it in a readable form")],
        FileKind::GitHub | FileKind::Yaml | FileKind::Text => Vec::new(),
    };
    list.into_iter()
        .map(|(text, about)| {
            let bare = text.strip_prefix("! ").map(str::to_owned);
            Suggested {
                careful: bare.is_some(),
                text: bare.unwrap_or(text),
                about,
            }
        })
        .collect()
}

/// The words of the reader, except where they are hard to understand.
fn yaml_error(info: &str) -> String {
    let twice = info.strip_suffix(": duplicated key in mapping");
    match twice.and_then(|key| key.split('"').nth(1)) {
        Some(key) => format!("{key} is there twice."),
        None => format!("This is not valid YAML: {info}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tells_kinds() {
        let of = FileKind::of;
        assert_eq!(of("/x/docker-compose.prod.yml", ""), FileKind::Compose);
        assert_eq!(of("C:/x/stack.yaml", "services:\n"), FileKind::Compose);
        assert_eq!(of("a.yaml", "---\napiVersion: v1\n"), FileKind::Kubernetes);
        assert_eq!(of("Dockerfile.dev", ""), FileKind::Dockerfile);
        assert_eq!(of("main.tf", ""), FileKind::Terraform);
        assert_eq!(
            of("site.yml", "- name: x\n  hosts: all\n"),
            FileKind::Ansible
        );
        assert_eq!(
            of("/etc/nginx/sites-enabled/default", "server {}"),
            FileKind::Nginx
        );
        assert_eq!(of("run", "#!/bin/bash\n"), FileKind::Shell);
        assert_eq!(of("notes.txt", "x"), FileKind::Text);
    }

    /// The suggestions where `|` is in the text.
    fn at(kind: FileKind, text: &str) -> Vec<&'static str> {
        let cursor = text.find('|').unwrap();
        let text = text.replacen('|', "", 1);
        suggest(kind, &text, cursor)
            .1
            .iter()
            .map(|word| word.text)
            .collect()
    }

    #[test]
    fn suggests_what_fits_the_place() {
        let compose = FileKind::Compose;
        assert_eq!(at(compose, "se|"), ["services:", "secrets:"]);
        assert_eq!(at(compose, "services:\n  web:\n    ima|"), ["image:"]);
        assert_eq!(
            at(compose, "services:\n  web:\n    healthcheck:\n      inter|"),
            ["interval: 30s"]
        );
        assert_eq!(
            at(compose, "services:\n  web:\n    image: x\n  db:\n    rest|"),
            ["restart: unless-stopped"]
        );
        // Names of services are free.
        assert_eq!(at(compose, "services:\n  |"), [""; 0]);
        let more = at(compose, "services:\n  web:\n    image: x\n    |");
        assert!(more.contains(&"ports:") && !more.contains(&"image:"));

        let kubernetes = FileKind::Kubernetes;
        let pod = "spec:\n  template:\n    spec:\n      containers:\n        - name: a\n          ";
        assert_eq!(at(kubernetes, &format!("{pod}readi|")), ["readinessProbe:"]);
        assert_eq!(
            at(kubernetes, &format!("{pod}env:\n            - val|")),
            ["value:", "valueFrom:"]
        );
        assert_eq!(
            at(kubernetes, "a: b\n---\nkind: Dep|"),
            ["kind: Deployment"]
        );
        // Lists can be at the depth of their key.
        let pod = "spec:\n  containers:\n  - name: a\n    ima|";
        assert_eq!(
            at(kubernetes, pod),
            ["image:", "imagePullPolicy: IfNotPresent"]
        );

        let terraform = FileKind::Terraform;
        assert_eq!(at(terraform, "res|"), ["resource \"\" \"\" {}"]);
        assert_eq!(at(terraform, "variable \"a{\" {\n  def|"), ["default ="]);
        assert_eq!(
            at(
                terraform,
                "locals {}\nresource \"a\" \"b\" {\n  lifecycle {\n    prev|"
            ),
            ["prevent_destroy = true"]
        );
        assert_eq!(at(FileKind::Dockerfile, "FROM x\nWOR|"), ["WORKDIR"]);
        assert_eq!(
            at(FileKind::Systemd, "Restart|"),
            ["Restart=on-failure", "RestartSec=5"]
        );
    }

    #[test]
    fn inserts_with_indentation() {
        let text = "services:\n  web:\n    image: x\n    \n";
        let cursor = text.len() - 1;
        let (text, cursor) = insert(text, cursor, "a:\n  - b");
        assert_eq!(text, "services:\n  web:\n    image: x\n    a:\n      - b\n");
        assert_eq!(cursor, text.len() - 1);
        let (text, _) = insert("  a: 1\nb: 2", 3, "c: 3");
        assert_eq!(text, "  a: 1\n  c: 3\nb: 2");
        assert_eq!(cursor_in("resource \"\" \"\" {}"), 10);
        assert_eq!(cursor_in("image:"), 6);
    }

    #[test]
    fn finds_mistakes() {
        let first = |kind, text: &str| {
            let problem = check(kind, text).into_iter().next();
            problem.map(|p| (p.line, p.text)).unwrap_or_default()
        };
        let compose = FileKind::Compose;
        let good = "services:\n  web:\n    image: x\n    volumes: [\"data:/d\", \"./a:/a\"]\nvolumes:\n  data:\n";
        assert_eq!(check(compose, good), []);
        let (line, text) = first(compose, "services:\n  web:\n    imag: x\n");
        assert_eq!((line, text.contains("image or a build")), (Some(2), true));
        assert!(
            first(
                compose,
                "services:\n  web:\n    image: x\n    enviroment: {}\n"
            )
            .1
            .contains("environment")
        );
        assert!(
            first(
                compose,
                "services:\n  a:\n    image: x\n    depends_on: [b]\n"
            )
            .1
            .contains("waits for b")
        );
        assert!(
            first(
                compose,
                "services:\n  a:\n    image: x\n    volumes: [\"d:/d\"]\n"
            )
            .1 == ""
        );
        assert!(
            first(
                compose,
                "services:\n  a:\n    image: x\n    volumes: [\"db:/d\"]\n"
            )
            .1
            .contains("volume db")
        );
        assert_eq!(first(compose, "services:\n\tweb:\n").0, Some(2));
        assert!(
            first(FileKind::Yaml, "a: b\n  c: d\n")
                .1
                .contains("not valid")
        );
        assert!(
            first(FileKind::Yaml, "a: 1\na: 2\n")
                .1
                .contains("a is there twice")
        );

        let kubernetes = FileKind::Kubernetes;
        let text = "apiVersion: v1\nkind: Deployment\nmetadata:\n  name: a\nspec:\n  selector:\n    matchLabels: {app: a}\n  template:\n    metadata:\n      labels: {app: b}\n    spec:\n      containers:\n        - name: a\n";
        let found: Vec<_> = check(kubernetes, text)
            .into_iter()
            .map(|p| p.text)
            .collect();
        assert_eq!(found.len(), 3, "{found:?}");

        let terraform = FileKind::Terraform;
        assert_eq!(
            check(
                terraform,
                "a {\n  b = <<EOT\n{ \"\nEOT\n  c = \"${x[\"a\"]}\"\n}\n"
            ),
            []
        );
        assert_eq!(first(terraform, "a {\n  b = [1\n}\n").0, Some(3));
        assert_eq!(first(terraform, "a {\n  b = \"x\n}\n").0, Some(2));
        assert_eq!(first(terraform, "a {\n").0, Some(1));
        assert_eq!(
            first(FileKind::Nginx, "server {\n  listen 80\n}\n").0,
            Some(2)
        );
        let docker = FileKind::Dockerfile;
        assert_eq!(
            check(docker, "ARG A\nFROM x\nRUN a \\\n  b\nRUN <<EOF\nx\nEOF\n"),
            []
        );
        assert_eq!(first(docker, "FROM x\nRUNN y\n").0, Some(2));
        assert!(first(docker, "RUN x\n").1.contains("FROM"));
        assert_eq!(first(FileKind::Json, "{\n  \"a\": 1,\n}").0, Some(3));
    }

    #[test]
    fn has_commands_for_files() {
        let list = commands(FileKind::Compose, "/srv/my app/compose.yaml");
        assert_eq!(
            list[0].text,
            "docker compose -f '/srv/my app/compose.yaml' config -q"
        );
        assert!(list.last().unwrap().careful);
    }

    #[test]
    fn tells_of_keys_that_are_there_twice() {
        let problems = check(FileKind::Yaml, "a:\n  key: 1\n  key: 2\n");
        assert_eq!(problems[0].text, "key is there twice.");
    }
}
