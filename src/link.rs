//! What a tab is connected to. The terminal and the files share it, and with
//! SSH they share one connection, too.

use crate::ask::{Asker, Question};
use crate::files::{Files, Local, quoted};
use crate::profile::{Kind, Profile};
use crate::root::Sudo;
use crate::wsl::Wsl;
use crate::{ftp, scp, sftp, ssh};
use std::collections::BTreeMap;
use std::io::{self, Write};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

/// The keys of servers that the user trusts, by their address.
pub type Hosts = Arc<Mutex<BTreeMap<String, String>>>;

pub fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

pub struct Link {
    pub profile: Profile,
    pub asker: Asker,
    pub hosts: Hosts,
    /// Those that were trusted once, for as long as the tab is open.
    once: Mutex<BTreeMap<String, String>>,
    jump: Option<Arc<Link>>,
    /// If the shell is one of Linux in Windows.
    wsl: Option<Wsl>,
    connection: Mutex<Option<Arc<ssh::Connection>>>,
    pub(crate) sudo: Mutex<Option<Sudo>>,
    /// What the user typed, so that it is not asked again.
    typed: Mutex<Profile>,
}

impl Link {
    pub fn new(profile: Profile, jump: Option<Arc<Self>>, asker: Asker, hosts: Hosts) -> Arc<Self> {
        let wsl = (profile.kind == Kind::Local)
            .then(|| Wsl::of(&profile.command))
            .flatten();
        Arc::new(Self {
            typed: Mutex::new(profile.clone()),
            wsl,
            profile,
            asker,
            hosts,
            once: Mutex::default(),
            jump,
            connection: Mutex::new(None),
            sudo: Mutex::new(None),
        })
    }

    /// The files of this computer.
    pub fn local(asker: Asker) -> Arc<Self> {
        let profile = Profile {
            kind: Kind::Local,
            ..Profile::default()
        };
        Self::new(profile, None, asker, Hosts::default())
    }

    /// Whether the files are those of this computer.
    pub fn is_local(&self) -> bool {
        !self.profile.kind.has_files() && self.wsl.is_none()
    }

    pub fn wsl(&self) -> Option<&Wsl> {
        self.wsl.as_ref()
    }

    /// The profile with what the user typed since.
    pub fn known(&self) -> Profile {
        lock(&self.typed).clone()
    }

    pub fn remember(&self, change: impl FnOnce(&mut Profile)) {
        change(&mut lock(&self.typed));
    }

    /// The SSH connection. It is made when there is none.
    pub fn ssh(&self) -> io::Result<Arc<ssh::Connection>> {
        // Held while connecting, so that it is not done twice.
        let mut connection = lock(&self.connection);
        if let Some(open) = connection.as_ref().filter(|open| !open.is_closed()) {
            return Ok(Arc::clone(open));
        }
        let through = self.jump.as_ref().map(|jump| jump.ssh()).transpose()?;
        let open = ssh::Connection::open(self, through)?;
        *connection = Some(Arc::clone(&open));
        Ok(open)
    }

    /// Whether `sh` can work, as it needs a Linux.
    pub fn has_shell(&self) -> bool {
        self.profile.kind.is_ssh()
            || self.wsl.is_some()
            || self.profile.kind == Kind::Local && cfg!(target_os = "linux")
    }

    /// Runs a script that reads `input`, on the computer of the files.
    pub fn sh(&self, script: &str, input: &[u8]) -> io::Result<ssh::Done> {
        if self.profile.kind.is_ssh() {
            // The shell of the user may be another one.
            let command = format!("exec sh -c {}", quoted(script));
            return self.ssh()?.feed(&command, input);
        }
        let mut command = match &self.wsl {
            Some(wsl) => wsl.command(script),
            None => {
                let mut command = Command::new("sh");
                command.args(["-c", script]);
                command
            }
        };
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        if let Some(mut to) = child.stdin.take() {
            // If it stops to read, its messages tell why.
            let _ = to.write_all(input);
        }
        let done = child.wait_with_output()?;
        Ok(ssh::Done {
            status: done.status.code().map(i32::cast_unsigned),
            output: done.stdout,
            errors: done.stderr,
        })
    }

    /// Opens the files on the other side. Every transfer gets its own.
    pub fn files(&self) -> io::Result<Box<dyn Files>> {
        if let Some(wsl) = &self.wsl {
            return Ok(Box::new(scp::Scp::wsl(wsl.clone())));
        }
        Ok(match self.profile.kind {
            Kind::Ssh | Kind::Sftp => Box::new(sftp::Sftp::open(self.ssh()?)?),
            Kind::Scp => Box::new(scp::Scp::new(self.ssh()?)),
            Kind::Ftp | Kind::Ftps => Box::new(ftp::Ftp::open(self)?),
            Kind::Telnet | Kind::Serial | Kind::Local => Box::new(Local),
        })
    }

    /// Whether the user trusts a server with this key. Asks when it is new or
    /// has changed.
    pub fn trusts(&self, address: &str, key: &str, fingerprint: &str) -> bool {
        let known = lock(&self.once)
            .get(address)
            .or(lock(&self.hosts).get(address))
            .cloned();
        if known.as_deref() == Some(key) {
            return true;
        }
        let changed = known.is_some();
        let (title, text) = if changed {
            (
                "The key of this server has changed",
                format!(
                    "{address} has a different key than before. Someone could be listening in, or \
                     the server was installed again. Only go on if you know why.\n\n{fingerprint}"
                ),
            )
        } else {
            (
                "Do you trust this server?",
                format!(
                    "This is the first connection to {address}. Compare its key with the one that \
                     you got from its owner.\n\n{fingerprint}"
                ),
            )
        };
        let answer = (self.asker)(Question {
            title: title.to_owned(),
            text,
            fields: Vec::new(),
            choices: if changed {
                vec!["Trust once".to_owned(), "Replace the key".to_owned()]
            } else {
                vec!["Trust".to_owned(), "Trust once".to_owned()]
            },
            warning: changed,
        });
        let Some(answer) = answer else {
            return false;
        };
        let always = (answer.choice == 1) == changed;
        let hosts = if always { &self.hosts } else { &self.once };
        lock(hosts).insert(address.to_owned(), key.to_owned());
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ask::Answer;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn knows_whose_files_they_are() {
        let of = |command: &str| {
            let profile = Profile {
                kind: Kind::Local,
                command: command.to_owned(),
                ..Profile::default()
            };
            Link::new(profile, None, Arc::new(|_| None), Hosts::default())
        };
        assert!(of("bash").is_local());
        assert!(!of("wsl.exe -d Debian").is_local());
    }

    #[test]
    fn asks_for_new_and_changed_keys() {
        let asked = Arc::new(AtomicUsize::new(0));
        let count = Arc::clone(&asked);
        let asker: Asker = Arc::new(move |question| {
            count.fetch_add(1, Ordering::Relaxed);
            // A changed key is refused.
            (!question.warning).then(|| Answer {
                values: Vec::new(),
                choice: 0,
            })
        });
        let hosts = Hosts::default();
        let link = Link::new(Profile::default(), None, asker, Arc::clone(&hosts));
        assert!(link.trusts("box:22", "key a", "print"));
        assert!(link.trusts("box:22", "key a", "print"));
        assert_eq!(asked.load(Ordering::Relaxed), 1);
        assert!(!link.trusts("box:22", "key b", "print"));
        assert_eq!(lock(&hosts)["box:22"], "key a");
    }
}
