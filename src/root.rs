//! Reads and writes text files that only root may, with `sudo`.

use crate::ask::{Field, Question, cancelled};
use crate::files::{Entry, name_of, quoted};
use crate::link::{Link, lock};
use crate::scp::read_stat;
use crate::ssh::Done;
use std::io;

/// How commands become root. Known once it was tried.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Sudo {
    before: &'static str,
    /// What `sudo` reads first.
    password: String,
}

impl Drop for Sudo {
    fn drop(&mut self) {
        zeroize::Zeroize::zeroize(&mut self.password);
    }
}

impl Sudo {
    /// The script, run as root.
    fn script(&self, script: &str) -> String {
        // An empty line ends what `sudo` wrote to ask for the password.
        let script = format!("echo >&2; LC_ALL=C; export LC_ALL\n{script}");
        format!("{}sh -c {}", self.before, quoted(&script))
    }
}

const WAYS: &str = r#"
if [ "$(id -u)" = 0 ]; then echo root
elif ! command -v sudo >/dev/null; then echo 'There is no sudo on this computer.' >&2; exit 1
elif sudo -n true 2>/dev/null; then echo free
else echo password; fi"#;

fn sudo(link: &Link) -> io::Result<Sudo> {
    // Held while asking, so that it is not asked twice.
    let mut known = lock(&link.sudo);
    if let Some(sudo) = known.as_ref() {
        return Ok(sudo.clone());
    }
    let way = link.sh(WAYS, b"")?.worked()?;
    let mut sudo = Sudo::default();
    match way.trim_ascii() {
        b"root" => {}
        b"free" => sudo.before = "sudo -n ",
        _ => {
            // With `-k` it always reads the password. Otherwise it could be
            // taken for the start of the file.
            sudo.before = "sudo -k -S ";
            let mut text = "It is kept until the tab is closed.";
            loop {
                let answer = (link.asker)(Question {
                    title: format!("Work as root: {}", link.profile.title()),
                    text: text.to_owned(),
                    fields: vec![Field {
                        label: "Password for sudo".to_owned(),
                        secret: true,
                    }],
                    choices: vec!["OK".to_owned()],
                    warning: false,
                });
                let value = answer.and_then(|answer| answer.values.into_iter().next());
                sudo.password = value.ok_or_else(cancelled)? + "\n";
                // Alone first: after a wrong one, `sudo` reads on.
                let tried = link.sh("sudo -k -S true", sudo.password.as_bytes())?;
                if tried.status == Some(0) {
                    break;
                }
                text = "That did not work. The password is wrong, or this user may not use sudo.";
            }
        }
    }
    *known = Some(sudo.clone());
    Ok(sudo)
}

fn run(link: &Link, script: &str, input: &[u8]) -> io::Result<Vec<u8>> {
    let sudo = sudo(link)?;
    let input = zeroize::Zeroizing::new([sudo.password.as_bytes(), input].concat());
    let done = link.sh(&sudo.script(script), &input)?;
    without_first_line(done).worked()
}

/// Runs a script as root, and passes on what it prints as it comes. When
/// `going` returns false, its input ends, and then the script should, too.
pub fn follow(
    link: &Link,
    script: &str,
    going: &dyn Fn() -> bool,
    to: &mut dyn FnMut(&[u8]) -> io::Result<()>,
) -> io::Result<Done> {
    let sudo = sudo(link)?;
    let done = link.follow(&sudo.script(script), sudo.password.as_bytes(), going, to)?;
    Ok(without_first_line(done))
}

fn without_first_line(mut done: Done) -> Done {
    if let Some(end) = done.errors.iter().position(|byte| *byte == b'\n') {
        done.errors.drain(..=end);
    }
    done
}

/// Splits what `STAT` printed from what comes after it.
fn read_entry(path: &str, output: &[u8]) -> io::Result<(Entry, Vec<u8>)> {
    let end = output.iter().position(|byte| *byte == b'\n');
    let (line, rest) = output.split_at(end.ok_or(io::ErrorKind::InvalidData)?);
    let entry = read_stat(&String::from_utf8_lossy(line));
    let mut entry = entry.ok_or(io::ErrorKind::InvalidData)?;
    entry.name = name_of(path).to_owned();
    Ok((entry, rest[1..].to_vec()))
}

/// The same as `read_stat` wants, without the name.
const STAT: &str = "stat -L -c '%f %s %Y -'";

pub fn read(link: &Link, path: &str, most: u64) -> io::Result<(Entry, Vec<u8>)> {
    let file = quoted(path);
    let script = format!(
        "[ ! -d {file} ] || {{ echo 'This is a folder.' >&2; exit 1; }}\n\
         {STAT} {file} && head -c {} {file}",
        most + 1
    );
    let (entry, bytes) = read_entry(path, &run(link, &script, b"")?)?;
    if bytes.len() as u64 > most {
        return Err(io::Error::other("The file is too large for the editor."));
    }
    Ok((entry, bytes))
}

/// Writes into the file that is there, which keeps its owner and its rights.
/// Fails with `ResourceBusy` if it is not as it was `before`.
pub fn write(link: &Link, path: &str, bytes: &[u8], before: Option<&Entry>) -> io::Result<Entry> {
    let file = quoted(path);
    let mut script = String::new();
    if let Some((size, time)) = before.and_then(|entry| Some((entry.size, entry.modified?))) {
        script = format!(
            "[ \"$(stat -L -c '%s %Y' {file})\" = '{size} {time}' ] || {{ echo changed; exit 0; }}\n"
        );
    }
    // First to another place, because the connection could be lost.
    script += &format!(
        "new=$(mktemp) || exit 1\n\
         trap 'rm -f \"$new\"' EXIT\n\
         cat > \"$new\" || exit 1\n\
         [ \"$(wc -c < \"$new\")\" -eq {} ] || {{ echo 'The file did not arrive.' >&2; exit 1; }}\n\
         cat \"$new\" > {file} || {{ trap - EXIT; echo \"The new text is in $new\" >&2; exit 1; }}\n\
         {STAT} {file}",
        bytes.len()
    );
    let output = run(link, &script, bytes)?;
    if output.starts_with(b"changed") {
        return Err(io::ErrorKind::ResourceBusy.into());
    }
    read_entry(path, &output).map(|(entry, _)| entry)
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::sync::Arc;

    #[test]
    fn changes_a_file_in_its_place() {
        let link = Link::local(Arc::new(|_| None));
        // As if it was root already.
        *lock(&link.sudo) = Some(Sudo::default());
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("it's a file");
        let path = file.to_str().unwrap();
        fs::write(&file, "old\n").unwrap();
        fs::set_permissions(&file, fs::Permissions::from_mode(0o640)).unwrap();
        let (before, bytes) = read(&link, path, 100).unwrap();
        assert_eq!((before.size, bytes.as_slice()), (4, &b"old\n"[..]));
        assert!(read(&link, path, 3).is_err());
        assert!(read(&link, folder.path().to_str().unwrap(), 3).is_err());

        let after = write(&link, path, b"new\nand more", Some(&before)).unwrap();
        assert_eq!((after.size, after.mode), (12, Some(0o640)));
        assert_eq!(fs::read(&file).unwrap(), b"new\nand more");
        let late = write(&link, path, b"x", Some(&before)).unwrap_err();
        assert_eq!(late.kind(), io::ErrorKind::ResourceBusy);
        assert_eq!(fs::read(&file).unwrap(), b"new\nand more");
        assert!(link.has_shell());
    }
}
