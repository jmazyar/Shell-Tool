//! Linux in Windows. Its files and commands are reached with `wsl.exe`.

use crate::files::copy;
use crate::local::{file_name, split};
use std::io::{self, Read, Write};
use std::process::{Command, Output, Stdio};
use std::sync::{Once, OnceLock};
use std::thread;

#[derive(Clone, Debug, PartialEq)]
pub struct Wsl {
    program: String,
    /// Which Linux, and which user.
    options: Vec<String>,
}

impl Wsl {
    /// None if the command does not open a Linux in Windows.
    pub fn of(command: &str) -> Option<Self> {
        let mut parts = split(command).into_iter();
        let program = parts.next()?;
        if file_name(&program) != "wsl" {
            return None;
        }
        let mut options = Vec::new();
        while let Some(part) = parts.next() {
            match part.as_str() {
                "-d" | "--distribution" | "-u" | "--user" => {
                    options.extend([part.clone(), parts.next()?]);
                }
                "--cd" => drop(parts.next()?),
                "~" => {}
                "-e" | "--exec" | "--" => break,
                // Such as `--shutdown`.
                other if other.starts_with('-') => return None,
                _ => break,
            }
        }
        Some(Self { program, options })
    }

    /// Runs a script in the home folder.
    pub(crate) fn command(&self, script: &str) -> Command {
        let mut command = quiet(&self.program);
        command
            .args(&self.options)
            .args(["-e", "sh", "-c"])
            .arg(format!("cd\n{script}"));
        command
    }

    pub fn run(&self, script: &str) -> io::Result<Vec<u8>> {
        let done = self.command(script).output()?;
        if done.status.success() {
            Ok(done.stdout)
        } else {
            Err(said(&done))
        }
    }

    /// Passes on what the script prints as it comes.
    pub fn read(&self, script: &str, to: &mut dyn Write) -> io::Result<()> {
        let mut child = self
            .command(script)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        let mut from = child.stdout.take().expect("it is piped");
        if let Err(error) = copy(&mut from, to) {
            let _ = child.kill();
            let _ = child.wait();
            return Err(error);
        }
        let done = child.wait_with_output()?;
        if done.status.success() {
            Ok(())
        } else {
            Err(said(&done))
        }
    }

    /// Gives the script something to read.
    pub fn write(&self, script: &str, from: &mut dyn Read) -> io::Result<()> {
        let mut child = self
            .command(script)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        let mut to = child.stdin.take().expect("it is piped");
        let copied = copy(from, &mut to);
        drop(to);
        let done = child.wait_with_output()?;
        // What the script says tells more than that it stopped to read.
        if !done.status.success() {
            return Err(said(&done));
        }
        copied.map(drop)
    }
}

/// A program without a window of its own.
pub(crate) fn quiet(program: &str) -> Command {
    let mut command = Command::new(program);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    // Otherwise it writes its own messages in UTF-16.
    command.env("WSL_UTF8", "1").stdin(Stdio::null());
    command
}

fn said(done: &Output) -> io::Error {
    let errors = String::from_utf8_lossy(&done.stderr);
    // The messages of `wsl.exe` itself are here.
    let output = String::from_utf8_lossy(&done.stdout);
    let text = [errors.trim(), output.trim()]
        .into_iter()
        .find(|text| !text.is_empty())
        .unwrap_or("The command failed in Linux.");
    io::Error::other(text.replace('\0', ""))
}

/// The names of those that are installed. The first time, this is empty until
/// Windows has answered, because that can take a while.
pub fn installed() -> &'static [String] {
    static ASKED: Once = Once::new();
    static NAMES: OnceLock<Vec<String>> = OnceLock::new();
    ASKED.call_once(|| {
        thread::spawn(|| {
            let done = quiet("wsl.exe").args(["-l", "-q"]).output();
            let done = done.ok().filter(|done| done.status.success());
            let _ = NAMES.set(done.map(|done| names(&done.stdout)).unwrap_or_default());
        });
    });
    NAMES.get().map(Vec::as_slice).unwrap_or_default()
}

fn names(output: &[u8]) -> Vec<String> {
    // Older versions always write UTF-16.
    let text = String::from_utf8_lossy(output).replace(['\0', '\u{feff}'], "");
    text.lines()
        .map(str::trim)
        // These have no shell for users.
        .filter(|name| !name.is_empty() && !name.starts_with("docker-desktop"))
        .map(str::to_owned)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn knows_which_linux() {
        let options = |command| Wsl::of(command).map(|wsl| wsl.options.join(" "));
        assert_eq!(options("wsl").as_deref(), Some(""));
        assert_eq!(
            options("wsl.exe ~ -d Debian -u root").as_deref(),
            Some("-d Debian -u root")
        );
        assert_eq!(
            options("wsl --cd /srv -d Debian -- top -d 5").as_deref(),
            Some("-d Debian")
        );
        assert_eq!(options("wsl --shutdown"), None);
        assert_eq!(options("wsl -d"), None);
        assert_eq!(options("bash"), None);
        assert_eq!(options(""), None);
    }

    #[test]
    fn reads_names() {
        let text = "Ubuntu\r\ndocker-desktop\r\nDebian\r\n";
        let wide: Vec<u8> = text.encode_utf16().flat_map(u16::to_le_bytes).collect();
        assert_eq!(names(text.as_bytes()), ["Ubuntu", "Debian"]);
        assert_eq!(names(&wide), ["Ubuntu", "Debian"]);
    }
}
