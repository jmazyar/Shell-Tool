//! Files over SSH.

use crate::files::{Entry, Files, exists, name_of};
use crate::ssh::{Connection, error, wait_for};
use russh_sftp::client::SftpSession;
use russh_sftp::client::error::Error;
use russh_sftp::client::fs::Metadata;
use russh_sftp::protocol::StatusCode;
use std::io::{self, Read, Write};
use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

pub struct Sftp {
    session: SftpSession,
    _connection: Arc<Connection>,
}

fn failed(error: Error) -> io::Error {
    let Error::Status(status) = &error else {
        return match error {
            Error::Timeout => {
                io::Error::new(io::ErrorKind::TimedOut, "The server does not answer.")
            }
            Error::IO(text) => io::Error::new(io::ErrorKind::NotConnected, text),
            // This is how the library says that the session has ended.
            Error::UnexpectedBehavior(_) => {
                io::Error::new(io::ErrorKind::NotConnected, "The connection was lost.")
            }
            error => io::Error::other(error.to_string()),
        };
    };
    let (kind, text) = match status.status_code {
        StatusCode::NoSuchFile => (io::ErrorKind::NotFound, "There is no such file or folder."),
        StatusCode::PermissionDenied => (
            io::ErrorKind::PermissionDenied,
            "The user has no permission for this.",
        ),
        StatusCode::NoConnection | StatusCode::ConnectionLost => {
            (io::ErrorKind::NotConnected, "The connection was lost.")
        }
        // Without a reason, this is all that the server says.
        StatusCode::Failure if matches!(status.error_message.as_str(), "" | "Failure") => {
            (io::ErrorKind::Other, "The server could not do this.")
        }
        _ => return io::Error::other(status.error_message.clone()),
    };
    io::Error::new(kind, text)
}

/// The same for errors while a file is copied, which are inside of others.
fn copy_failed(error: io::Error) -> io::Error {
    match error.downcast::<Error>() {
        Ok(error) => failed(error),
        Err(error) => error,
    }
}

fn entry(name: String, link: bool, about: &Metadata) -> Entry {
    let folder = about.file_type().is_dir();
    Entry {
        name,
        folder,
        link,
        size: if folder { 0 } else { about.size.unwrap_or(0) },
        modified: about.mtime.map(i64::from),
        mode: about.permissions.map(|mode| mode & 0o7777),
    }
}

impl Sftp {
    pub fn open(connection: Arc<Connection>) -> io::Result<Self> {
        let session = wait_for(async {
            let channel = connection.channel().await?;
            let missing =
                || io::Error::other("This server has no SFTP. Try SCP as the kind of connection.");
            channel
                .request_subsystem(true, "sftp")
                .await
                .map_err(error)?;
            SftpSession::new(channel.into_stream())
                .await
                .map_err(|_| missing())
        })?;
        Ok(Self {
            session,
            _connection: connection,
        })
    }
}

impl Files for Sftp {
    fn full(&mut self, path: &str) -> io::Result<String> {
        // `~` is for shells. Here the start is `.`.
        let path = match path {
            "" | "~" => ".",
            path => path.strip_prefix("~/").unwrap_or(path),
        };
        let full = wait_for(self.session.canonicalize(path)).map_err(failed)?;
        Ok(full.to_string_lossy().into_owned())
    }

    fn list(&mut self, folder: &str) -> io::Result<Vec<Entry>> {
        wait_for(async {
            let mut entries = Vec::new();
            for found in self.session.read_dir(folder).await? {
                let name = found.file_name().to_string_lossy().into_owned();
                if name == "." || name == ".." {
                    continue;
                }
                let link = found.file_type().is_symlink();
                let mut about = found.metadata();
                // Where it leads. Nowhere, if that is not known.
                if link && let Ok(target) = self.session.metadata(found.path()).await {
                    about = target;
                }
                entries.push(entry(name, link, &about));
            }
            Ok(entries)
        })
        .map_err(failed)
    }

    fn look(&mut self, path: &str) -> io::Result<Entry> {
        let about = wait_for(self.session.metadata(path)).map_err(failed)?;
        Ok(entry(name_of(path).to_owned(), false, &about))
    }

    fn make_folder(&mut self, path: &str) -> io::Result<()> {
        wait_for(self.session.create_dir(path)).map_err(failed)
    }

    fn remove_file(&mut self, path: &str) -> io::Result<()> {
        wait_for(self.session.remove_file(path)).map_err(failed)
    }

    fn remove_folder(&mut self, path: &str) -> io::Result<()> {
        wait_for(self.session.remove_dir(path)).map_err(failed)
    }

    fn rename(&mut self, from: &str, to: &str) -> io::Result<()> {
        if wait_for(self.session.symlink_metadata(to)).is_ok() {
            return Err(exists());
        }
        wait_for(self.session.rename(from, to)).map_err(failed)
    }

    fn replace(&mut self, from: &str, to: &str) -> io::Result<()> {
        wait_for(async {
            // In one step, where the server can.
            if self.session.posix_rename(from, to).await? {
                return Ok(());
            }
            let _ = self.session.remove_file(to).await;
            self.session.rename(from, to).await
        })
        .map_err(failed)
    }

    fn set_mode(&mut self, path: &str, mode: u32) -> io::Result<()> {
        let mut about = Metadata::empty();
        about.permissions = Some(mode);
        wait_for(self.session.set_metadata(path, about)).map_err(failed)
    }

    fn read(&mut self, path: &str, _size: u64, to: &mut dyn Write) -> io::Result<()> {
        let mut file = wait_for(self.session.open(path)).map_err(failed)?;
        let mut buffer = vec![0; 256 * 1024];
        loop {
            let read = wait_for(file.read(&mut buffer)).map_err(copy_failed)?;
            if read == 0 {
                return wait_for(file.close()).map_err(copy_failed);
            }
            to.write_all(&buffer[..read])?;
        }
    }

    fn write(&mut self, path: &str, _size: u64, from: &mut dyn Read) -> io::Result<()> {
        let mut file = wait_for(self.session.create(path)).map_err(failed)?;
        let mut buffer = vec![0; 256 * 1024];
        loop {
            let read = from.read(&mut buffer)?;
            if read == 0 {
                return wait_for(async {
                    file.flush().await?;
                    file.close().await
                })
                .map_err(copy_failed);
            }
            wait_for(file.write_all(&buffer[..read])).map_err(copy_failed)?;
        }
    }
}
