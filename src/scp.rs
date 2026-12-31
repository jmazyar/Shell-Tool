//! Files over SSH for servers without SFTP. The files themselves go through
//! the `scp` program of the server, and the rest is done with its commands.
//! Linux in Windows has the same commands, and needs no `scp`.

use crate::files::{Entry, Files, exists, name_of, quoted};
use crate::ssh::{Connection, error, wait_for};
use crate::wsl::Wsl;
use russh::client::Msg;
use russh::{Channel, ChannelMsg};
use std::io::{self, Read, Write};
use std::sync::Arc;

enum Way {
    Ssh(Arc<Connection>),
    Wsl(Wsl),
}

pub struct Scp {
    way: Way,
}

/// Mode, size, time, and name.
const STAT: &str = "stat -c '%f %s %Y %n'";

impl Scp {
    pub fn new(connection: Arc<Connection>) -> Self {
        Self {
            way: Way::Ssh(connection),
        }
    }

    pub fn wsl(wsl: Wsl) -> Self {
        Self { way: Way::Wsl(wsl) }
    }

    fn run(&self, command: &str) -> io::Result<String> {
        let command = format!("LC_ALL=C; export LC_ALL; {command}");
        let output = match &self.way {
            Way::Ssh(connection) => connection.run(&command)?.worked()?,
            Way::Wsl(wsl) => wsl.run(&command)?,
        };
        Ok(String::from_utf8_lossy(&output).into_owned())
    }

    fn pour(connection: &Connection, path: &str, from: &mut dyn Read) -> io::Result<()> {
        let mut remote = Remote::start(connection, &format!("cat > {}", Self::argument(path)))?;
        loop {
            let mut data = vec![0; 64 * 1024];
            let read = from.read(&mut data)?;
            if read == 0 {
                break;
            }
            data.truncate(read);
            remote.send(data)?;
        }
        wait_for(remote.channel.eof()).map_err(error)?;
        while let Some(message) = wait_for(remote.channel.wait()) {
            match message {
                ChannelMsg::ExitStatus { exit_status: 0 } => return Ok(()),
                ChannelMsg::ExitStatus { .. } => break,
                ChannelMsg::ExtendedData { data, .. } => {
                    remote.errors.push_str(&String::from_utf8_lossy(&data));
                }
                _ => {}
            }
        }
        Err(said(&remote.errors))
    }

    /// A path that no program takes for an option.
    fn argument(path: &str) -> String {
        if path.starts_with('-') {
            quoted(&format!("./{path}"))
        } else {
            quoted(path)
        }
    }
}

/// Reads a line of `STAT`.
pub(crate) fn read_stat(line: &str) -> Option<Entry> {
    let mut parts = line.splitn(4, ' ');
    let mode = u32::from_str_radix(parts.next()?, 16).ok()?;
    let size = parts.next()?.parse().ok()?;
    let modified = parts.next()?.parse().ok()?;
    let name = parts.next()?;
    let kind = mode & 0o170_000;
    let folder = kind == 0o040_000;
    Some(Entry {
        name: name.strip_prefix("./").unwrap_or(name).to_owned(),
        folder,
        link: kind == 0o120_000,
        size: if folder { 0 } else { size },
        modified: Some(modified),
        mode: Some(mode & 0o7777),
    })
}

/// Reads what `find` printed: the entries, a line with `//`, and the entries
/// again with links followed.
fn read_list(text: &str) -> Vec<Entry> {
    let (own, followed) = text.split_once("//\n").unwrap_or((text, ""));
    let followed: std::collections::HashMap<_, _> = followed
        .lines()
        .filter_map(read_stat)
        .map(|entry| (entry.name.clone(), entry))
        .collect();
    let own = own.lines().filter_map(read_stat);
    own.map(|entry| match followed.get(&entry.name) {
        Some(target) if entry.link => Entry {
            link: true,
            ..target.clone()
        },
        _ => entry,
    })
    .collect()
}

impl Files for Scp {
    fn full(&mut self, path: &str) -> io::Result<String> {
        let folder = match path {
            "" | "~" => String::new(),
            path => match path.strip_prefix("~/") {
                Some(rest) => Self::argument(rest),
                None => Self::argument(path),
            },
        };
        let text = self.run(&format!("cd {folder} && pwd"))?;
        Ok(text.trim_end_matches('\n').to_owned())
    }

    fn list(&mut self, folder: &str) -> io::Result<Vec<Entry>> {
        let find = "find . -mindepth 1 -maxdepth 1";
        let text = self.run(&format!(
            "cd {} && {find} -exec {STAT} {{}} + && echo // && {{ {find} -type l -exec {} {{}} + 2>/dev/null; true; }}",
            Self::argument(folder),
            STAT.replace("stat", "stat -L"),
        ))?;
        Ok(read_list(&text))
    }

    fn look(&mut self, path: &str) -> io::Result<Entry> {
        let command = STAT.replace("stat", "stat -L");
        let text = self.run(&format!("{command} {}", Self::argument(path)))?;
        let entry = read_stat(text.lines().next().unwrap_or_default());
        let mut entry = entry.ok_or(io::ErrorKind::InvalidData)?;
        entry.name = name_of(path).to_owned();
        Ok(entry)
    }

    fn make_folder(&mut self, path: &str) -> io::Result<()> {
        self.run(&format!("mkdir {}", Self::argument(path)))
            .map(drop)
    }

    fn remove_file(&mut self, path: &str) -> io::Result<()> {
        self.run(&format!("rm -f {}", Self::argument(path)))
            .map(drop)
    }

    fn remove_folder(&mut self, path: &str) -> io::Result<()> {
        self.run(&format!("rmdir {}", Self::argument(path)))
            .map(drop)
    }

    fn rename(&mut self, from: &str, to: &str) -> io::Result<()> {
        let (from, to) = (Self::argument(from), Self::argument(to));
        let text = self.run(&format!(
            "if [ -e {to} ] || [ -L {to} ]; then echo exists; else mv {from} {to}; fi"
        ))?;
        if text.trim() == "exists" {
            return Err(exists());
        }
        Ok(())
    }

    fn replace(&mut self, from: &str, to: &str) -> io::Result<()> {
        let (from, to) = (Self::argument(from), Self::argument(to));
        // Into a folder of that name, it would be moved inside.
        self.run(&format!("[ ! -d {to} ] && mv -f {from} {to}"))
            .map(drop)
    }

    fn set_mode(&mut self, path: &str, mode: u32) -> io::Result<()> {
        self.run(&format!("chmod {mode:o} {}", Self::argument(path)))
            .map(drop)
    }

    fn read(&mut self, path: &str, _size: u64, to: &mut dyn Write) -> io::Result<()> {
        let connection = match &self.way {
            Way::Ssh(connection) => connection,
            Way::Wsl(wsl) => return wsl.read(&format!("cat {}", Self::argument(path)), to),
        };
        let mut remote = Remote::start(connection, &format!("scp -f {}", Self::argument(path)))?;
        remote.send(vec![0])?;
        // Such as `C0644 1234 name`.
        let header = remote.line()?;
        let size = header
            .strip_prefix('C')
            .and_then(|rest| rest.split(' ').nth(1))
            .and_then(|size| size.parse().ok());
        let mut left: u64 = size.ok_or_else(|| said(&header))?;
        remote.send(vec![0])?;
        while left > 0 {
            let mut data = remote.some()?;
            if data.len() as u64 > left {
                remote.kept = data.split_off(left as usize);
            }
            to.write_all(&data)?;
            left -= data.len() as u64;
        }
        remote.confirmed()?;
        remote.send(vec![0])?;
        remote.end()
    }

    fn write(&mut self, path: &str, size: u64, from: &mut dyn Read) -> io::Result<()> {
        let connection = match &self.way {
            Way::Ssh(connection) => connection,
            Way::Wsl(wsl) => return wsl.write(&format!("cat > {}", Self::argument(path)), from),
        };
        if size == crate::archive::UNKNOWN {
            // The protocol wants to know it before.
            return Self::pour(connection, path, from);
        }
        let mut remote = Remote::start(connection, &format!("scp -t {}", Self::argument(path)))?;
        remote.confirmed()?;
        // The name has no meaning here, because the path is a file.
        remote.send(format!("C0644 {size} file\n").into_bytes())?;
        remote.confirmed()?;
        let mut left = size;
        while left > 0 {
            let mut data = vec![0; left.min(64 * 1024) as usize];
            let read = from.read(&mut data)?;
            if read == 0 {
                return Err(io::Error::other(
                    "The file got shorter while it was copied.",
                ));
            }
            data.truncate(read);
            left -= read as u64;
            remote.send(data)?;
        }
        remote.send(vec![0])?;
        remote.confirmed()?;
        remote.end()
    }
}

fn said(text: &str) -> io::Error {
    let text = text.trim_start_matches(['\u{1}', '\u{2}']).trim();
    let text = text.strip_prefix("scp: ").unwrap_or(text);
    io::Error::other(if text.is_empty() {
        "The scp program of the server did not work.".to_owned()
    } else {
        text.to_owned()
    })
}

/// The `scp` program on the server.
struct Remote {
    channel: Channel<Msg>,
    /// What it sent and was not read yet.
    kept: Vec<u8>,
    errors: String,
}

impl Remote {
    fn start(connection: &Connection, command: &str) -> io::Result<Self> {
        let channel = wait_for(async {
            let channel = connection.channel().await?;
            channel.exec(true, command).await.map_err(error)?;
            io::Result::Ok(channel)
        })?;
        Ok(Self {
            channel,
            kept: Vec::new(),
            errors: String::new(),
        })
    }

    fn send(&self, data: Vec<u8>) -> io::Result<()> {
        wait_for(self.channel.data_bytes(data)).map_err(|_| said(&self.errors))
    }

    /// The next bytes, at least one.
    fn some(&mut self) -> io::Result<Vec<u8>> {
        if !self.kept.is_empty() {
            return Ok(std::mem::take(&mut self.kept));
        }
        loop {
            match wait_for(self.channel.wait()) {
                Some(ChannelMsg::Data { data }) if !data.is_empty() => return Ok(data.to_vec()),
                Some(ChannelMsg::ExtendedData { data, .. }) => {
                    self.errors.push_str(&String::from_utf8_lossy(&data));
                }
                Some(ChannelMsg::Failure) | None => return Err(said(&self.errors)),
                Some(_) => {}
            }
        }
    }

    fn line(&mut self) -> io::Result<String> {
        let mut line = Vec::new();
        loop {
            let mut data = self.some()?;
            if let Some(end) = data.iter().position(|byte| *byte == b'\n') {
                self.kept = data.split_off(end + 1);
                line.extend(&data[..end]);
                return Ok(String::from_utf8_lossy(&line).into_owned());
            }
            line.extend(data);
            if line.len() > 64 * 1024 {
                return Err(io::ErrorKind::InvalidData.into());
            }
        }
    }

    /// Waits for the zero that means that everything is fine.
    fn confirmed(&mut self) -> io::Result<()> {
        let mut data = self.some()?;
        self.kept = data.split_off(1);
        if data[0] == 0 {
            return Ok(());
        }
        let line = self.line().unwrap_or_default();
        Err(said(&line))
    }

    fn end(self) -> io::Result<()> {
        let _ = wait_for(self.channel.eof());
        wait_for(self.channel.close()).map_err(error)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_lists() {
        let text = "81a4 12 1700000000 ./a b\na1ff 3 1700000001 ./link\n41ed 4096 1700000002 ./dir\n\
                    //\n41ed 4096 1700000002 ./link\n";
        let list = read_list(text);
        assert_eq!(list.len(), 3);
        assert_eq!((list[0].name.as_str(), list[0].size), ("a b", 12));
        assert_eq!(list[0].mode, Some(0o644));
        assert!(list[1].link && list[1].folder);
        assert!(list[2].folder && !list[2].link && list[2].size == 0);
    }
}
