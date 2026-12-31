//! Shells and other programs on this computer.

use crate::files::{Files, Local};
use crate::scp::Scp;
use crate::session::{Input, Inputs, Output, Sink};
use crate::wsl::{self, Wsl};
use portable_pty::{CommandBuilder, PtySize, native_pty_system};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, mpsc};
use std::time::Duration;
use std::{env, thread};

/// Variables that keep graphics drivers from writing to the home folder.
pub const DRIVER_FILES: [(&str, &str); 3] = [
    ("MESA_SHADER_CACHE_DISABLE", "true"),
    ("MESA_GLSL_CACHE_DISABLE", "true"),
    ("__GL_SHADER_DISK_CACHE", "0"),
];

/// The shells that are installed, the usual one first.
pub fn shells() -> Vec<String> {
    // Menus ask for it each time they are drawn.
    static FOUND: LazyLock<Vec<String>> = LazyLock::new(find_shells);
    let mut shells = FOUND.clone();
    if shells.iter().any(|shell| shell == "wsl.exe") {
        shells.extend(wsl::installed().iter().map(|name| format!("wsl.exe -d {name}")));
    }
    shells
}

fn find_shells() -> Vec<String> {
    let mut shells = Vec::new();
    let mut add = |shell: String| {
        let name = |path: &str| file_name(path);
        if !shells
            .iter()
            .any(|known: &String| name(known) == name(&shell))
        {
            shells.push(shell);
        }
    };
    if cfg!(windows) {
        for name in ["pwsh.exe", "powershell.exe", "cmd.exe", "wsl.exe"] {
            if find(name).is_some() {
                add(name.to_owned());
            }
        }
        for variable in ["ProgramFiles", "LocalAppData"] {
            let Some(folder) = env::var_os(variable) else {
                continue;
            };
            let folder = PathBuf::from(folder);
            for git in ["Git", "Programs\\Git"] {
                let bash = folder.join(git).join("bin\\bash.exe");
                if bash.is_file() {
                    add(format!("\"{}\"", bash.display()));
                }
            }
        }
    } else {
        if let Ok(shell) = env::var("SHELL")
            && Path::new(&shell).is_file()
        {
            add(shell);
        }
        let listed = std::fs::read_to_string("/etc/shells").unwrap_or_default();
        for line in listed.lines().map(str::trim) {
            let useful = !matches!(file_name(line).as_str(), "rbash" | "git-shell" | "nologin");
            if line.starts_with('/') && useful && Path::new(line).is_file() {
                add(line.to_owned());
            }
        }
        if Path::new("/bin/sh").is_file() {
            add("/bin/sh".to_owned());
        }
    }
    shells
}

fn find(name: &str) -> Option<PathBuf> {
    let paths = env::var_os("PATH")?;
    env::split_paths(&paths)
        .map(|folder| folder.join(name))
        .find(|path| path.is_file())
}

/// Such as `bash`, for `/usr/bin/bash` and `bash.exe`.
pub(crate) fn file_name(program: &str) -> String {
    let name = program.trim_matches('"').rsplit(['/', '\\']).next();
    let name = name.unwrap_or(program).to_lowercase();
    name.strip_suffix(".exe").unwrap_or(&name).to_owned()
}

/// Splits a command into its parts, at spaces that are not in quotes.
pub fn split(command: &str) -> Vec<String> {
    let mut parts = Vec::new();
    let mut part: Option<String> = None;
    let mut quote = None;
    let mut letters = command.chars().peekable();
    while let Some(c) = letters.next() {
        match (quote, c) {
            (Some(open), c) if c == open => quote = None,
            (None, '"' | '\'') => {
                quote = Some(c);
                part.get_or_insert_default();
            }
            (None, c) if c.is_whitespace() => parts.extend(part.take()),
            // Backslashes are part of paths on Windows.
            (None | Some('"'), '\\') if !cfg!(windows) => {
                part.get_or_insert_default().extend(letters.next());
            }
            (_, c) => part.get_or_insert_default().push(c),
        }
    }
    parts.extend(part);
    parts
}

/// How a shell is told to keep no history: with options, variables, or a line
/// that is typed first.
#[derive(Default, Debug, PartialEq)]
struct Private {
    arguments: Vec<&'static str>,
    variables: Vec<(&'static str, &'static str)>,
    line: Option<&'static str>,
}

fn private(parts: &[String]) -> Private {
    let mut private = Private {
        variables: vec![("LESSHISTFILE", "-"), ("SHELL_SESSIONS_DISABLE", "1")],
        ..Private::default()
    };
    // With options of its own, only the variables are safe to add.
    let alone = parts.len() == 1;
    match file_name(&parts[0]).as_str() {
        "bash" | "sh" | "ksh" | "dash" => private.variables.push(("HISTFILE", "")),
        "wsl" => private.variables.push(("HISTFILE", "/dev/null")),
        "zsh" => private.line = Some(" unset HISTFILE; clear\r"),
        "fish" if alone => private.arguments = vec!["--private"],
        "pwsh" | "powershell" if alone => {
            private.arguments = vec![
                "-NoLogo",
                "-NoExit",
                "-Command",
                "Set-PSReadLineOption -HistorySaveStyle SaveNothing",
            ];
        }
        _ => {}
    }
    private
}

pub fn run(
    command: &str,
    folder: &str,
    size: (u16, u16),
    keep_nothing: bool,
    mut inputs: Inputs,
    sink: &Sink,
) -> io::Result<()> {
    let mut parts = split(command);
    if parts.is_empty() {
        let shell = shells().into_iter().next();
        parts = split(&shell.ok_or_else(|| io::Error::other("No shell was found."))?);
    }
    let wsl = Wsl::of(command);
    if let Some(wsl) = &wsl
        && !parts.iter().any(|part| part == "~" || part == "--cd")
    {
        // Otherwise it starts in a folder of Windows.
        let start = match folder {
            "" | "~" => vec!["~".to_owned()],
            folder => vec!["--cd".to_owned(), Scp::wsl(wsl.clone()).full(folder)?],
        };
        drop(parts.splice(1..1, start));
    }
    let (columns, rows) = size;
    let size = |columns: u16, rows: u16| PtySize {
        cols: columns.max(1),
        rows: rows.max(1),
        pixel_width: 0,
        pixel_height: 0,
    };
    let pair = native_pty_system()
        .openpty(size(columns, rows))
        .map_err(io::Error::other)?;
    let mut builder = CommandBuilder::new(&parts[0]);
    builder.args(&parts[1..]);
    let mut line = None;
    if keep_nothing {
        let private = private(&parts);
        builder.args(private.arguments);
        for (name, value) in private.variables {
            builder.env(name, value);
        }
        line = private.line;
    }
    if wsl.is_some() {
        // Only the variables with these names reach Linux.
        let mut names = vec!["COLORTERM".to_owned()];
        if keep_nothing {
            names.extend(["HISTFILE".to_owned(), "LESSHISTFILE".to_owned()]);
        }
        names.extend(env::var("WSLENV"));
        builder.env("WSLENV", names.join(":"));
    }
    // Only for this app, not for what is started from its terminal.
    for (name, value) in DRIVER_FILES {
        if env::var(name).is_ok_and(|own| own == value) {
            builder.env_remove(name);
        }
    }
    builder.env("TERM", "xterm-256color");
    builder.env("COLORTERM", "truecolor");
    let home = Local::home();
    let folder = match folder {
        _ if wsl.is_some() => home,
        "" | "~" => home,
        folder => match folder.strip_prefix("~/") {
            Some(rest) => home.join(rest),
            None => Local::path(folder),
        },
    };
    builder.cwd(folder);
    let mut child = pair.slave.spawn_command(builder).map_err(|error| {
        io::Error::other(format!("{} could not be started: {error:#}", parts[0]))
    })?;
    // Otherwise the reading never ends.
    drop(pair.slave);
    let mut from = pair.master.try_clone_reader().map_err(io::Error::other)?;
    let mut to = pair.master.take_writer().map_err(io::Error::other)?;
    let mut killer = child.clone_killer();
    sink(Output::Connected(&[]));
    if let Some(line) = line {
        to.write_all(line.as_bytes())?;
    }

    let (done, reading) = mpsc::channel::<()>();
    let output = std::sync::Arc::clone(sink);
    thread::spawn(move || {
        let _done = done;
        let mut buffer = [0; 16 * 1024];
        while let Ok(read @ 1..) = from.read(&mut buffer) {
            output(Output::Data(&buffer[..read]));
        }
    });
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let typing = thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_current_thread().build();
        let Ok(runtime) = runtime else {
            return;
        };
        runtime.block_on(async {
            tokio::pin!(stopped);
            loop {
                let input = tokio::select! {
                    input = inputs.recv() => input,
                    _ = &mut stopped => return,
                };
                let result = match input {
                    Some(Input::Data(data)) => to.write_all(&data).and_then(|()| to.flush()),
                    Some(Input::Resize(columns, rows)) => pair
                        .master
                        .resize(size(columns, rows))
                        .map_err(io::Error::other),
                    // The tab was closed.
                    None => {
                        let _ = killer.kill();
                        return;
                    }
                };
                if result.is_err() {
                    return;
                }
            }
        });
        // On Windows, the reading ends when the terminal is dropped here.
    });
    let status = child.wait();
    // What it printed last. A program in the background may keep the terminal
    // open, so this does not wait for long.
    if cfg!(windows) {
        thread::sleep(Duration::from_millis(100));
    }
    let _ = stop.send(());
    let _ = typing.join();
    let _ = reading.recv_timeout(Duration::from_millis(500));
    status.map(drop)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_commands() {
        assert_eq!(
            split("docker exec -it web sh"),
            ["docker", "exec", "-it", "web", "sh"]
        );
        assert_eq!(
            split(r#" "C:/Program Files/x" '' a"b c"d "#),
            ["C:/Program Files/x", "", "ab cd"]
        );
        assert_eq!(split("  "), [""; 0]);
    }

    #[test]
    fn knows_shells() {
        assert_eq!(file_name("/usr/bin/bash"), "bash");
        assert_eq!(file_name(r#""C:\Git\bin\Bash.exe""#), "bash");
        let of = |text: &str| private(&split(text));
        assert!(of("/bin/bash").variables.contains(&("HISTFILE", "")));
        assert_eq!(of("fish").arguments, ["--private"]);
        assert!(of("fish -c x").arguments.is_empty());
        assert!(of("wsl").variables.contains(&("HISTFILE", "/dev/null")));
        assert!(!shells().is_empty());
    }
}
