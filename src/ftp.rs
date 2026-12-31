//! Files over FTP, with and without TLS.

use crate::ask::ask_for;
use crate::files::{Entry, Files, exists, name_of, parent};
use crate::link::Link;
use crate::profile::Kind;
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::{CryptoProvider, verify_tls12_signature, verify_tls13_signature};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{ClientConfig, DigitallySignedStruct, SignatureScheme};
use sha2::{Digest, Sha256};
use std::io::{self, Read, Write};
use std::net::{Shutdown, TcpStream, ToSocketAddrs};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, UNIX_EPOCH};
use suppaftp::list::{File, ListParser};
use suppaftp::types::FileType;
use suppaftp::{
    DataStream, Encoding, FtpError, Mode, RustlsConnector, RustlsFtpStream, Status, TlsStream,
};

const WAIT: Duration = Duration::from_secs(20);

pub struct Ftp {
    stream: RustlsFtpStream,
    /// Whether the server has the newer kind of list.
    mlsd: bool,
    names: Names,
}

/// Names are UTF-8 on most servers. When one is not, all of them are taken as
/// the older kind, because each must be sent back exactly as it came.
#[derive(Clone, Debug, Default)]
struct Names {
    old: Arc<AtomicBool>,
}

impl Encoding for Names {
    fn decode(&self, bytes: &[u8]) -> String {
        match std::str::from_utf8(bytes) {
            Ok(text) if !self.old.load(Ordering::Relaxed) => text.to_owned(),
            _ => {
                self.old.store(true, Ordering::Relaxed);
                bytes.iter().map(|byte| char::from(*byte)).collect()
            }
        }
    }

    fn encode(&self, text: &str) -> io::Result<Vec<u8>> {
        let old = || {
            text.chars()
                .map(|c| u8::try_from(c).ok())
                .collect::<Option<Vec<_>>>()
        };
        let old = self.old.load(Ordering::Relaxed).then(old).flatten();
        Ok(old.unwrap_or_else(|| text.as_bytes().to_vec()))
    }
}

/// The port where TLS starts at once, instead of with a command.
const TLS_PORT: u16 = 990;

fn failed(error: FtpError) -> io::Error {
    match error {
        // Errors of a file that is copied have a text already.
        FtpError::ConnectionError(error) if error.get_ref().is_some() => error,
        FtpError::ConnectionError(error) => io::Error::new(io::ErrorKind::NotConnected, error),
        FtpError::UnexpectedResponse(response) => {
            let text = String::from_utf8_lossy(&response.body);
            let text = text.trim();
            // Without the number.
            let text = text
                .get(4..)
                .filter(|_| text.as_bytes()[0].is_ascii_digit())
                .unwrap_or(text);
            let kind = match response.status {
                Status::FileUnavailable => io::ErrorKind::NotFound,
                Status::NotLoggedIn => io::ErrorKind::PermissionDenied,
                // Many servers allow only a few connections at once.
                Status::NotAvailable => io::ErrorKind::NotConnected,
                Status::CannotOpenDataConnection => {
                    return io::Error::other(format!(
                        "The server says: {text}. A firewall may block the ports that it uses for files."
                    ));
                }
                _ => io::ErrorKind::Other,
            };
            io::Error::new(kind, format!("The server says: {text}"))
        }
        error => io::Error::other(error.to_string()),
    }
}

/// Shows the certificate to the user, as SSH does with keys. Many servers have
/// one that no authority knows.
#[derive(Debug)]
struct Shown {
    trust: Trust,
    provider: Arc<CryptoProvider>,
}

struct Trust(Arc<dyn Fn(&str) -> bool + Send + Sync>);

impl std::fmt::Debug for Trust {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Trust")
    }
}

impl ServerCertVerifier for Shown {
    fn verify_server_cert(
        &self,
        certificate: &CertificateDer<'_>,
        _: &[CertificateDer<'_>],
        _: &ServerName<'_>,
        _: &[u8],
        _: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        let sum = Sha256::digest(certificate.as_ref());
        let sum: Vec<_> = sum.iter().map(|byte| format!("{byte:02X}")).collect();
        if (self.trust.0)(&sum.join(":")) {
            Ok(ServerCertVerified::assertion())
        } else {
            Err(rustls::Error::General("The server is not trusted.".into()))
        }
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        certificate: &CertificateDer<'_>,
        signed: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        let known = &self.provider.signature_verification_algorithms;
        verify_tls12_signature(message, certificate, signed, known)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        certificate: &CertificateDer<'_>,
        signed: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        let known = &self.provider.signature_verification_algorithms;
        verify_tls13_signature(message, certificate, signed, known)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider
            .signature_verification_algorithms
            .supported_schemes()
    }
}

pub(crate) fn connect(host: &str, port: u16) -> io::Result<TcpStream> {
    let mut last = io::Error::other("The host was not found.");
    for address in (host, port).to_socket_addrs()? {
        match TcpStream::connect_timeout(&address, WAIT) {
            Ok(stream) => {
                // For a server that stops answering.
                stream.set_read_timeout(Some(Duration::from_secs(60)))?;
                stream.set_write_timeout(Some(Duration::from_secs(60)))?;
                return Ok(stream);
            }
            Err(error) => last = error,
        }
    }
    Err(last)
}

impl Ftp {
    pub fn open(link: &Link) -> io::Result<Self> {
        let known = link.known();
        let host = known.host.trim().to_owned();
        let stream = connect(&host, known.port)?;
        let mut stream = if known.kind == Kind::Ftps {
            // The other one needs a C compiler and is much larger.
            #[allow(deprecated)]
            let provider = Arc::new(rustls::crypto::ring::default_provider());
            let address = format!("{host}:{}", known.port);
            // Lives only as long as the connection is made, and for its transfers.
            let own = Link::new(
                known.clone(),
                None,
                Arc::clone(&link.asker),
                Arc::clone(&link.hosts),
            );
            let trust = Trust(Arc::new(move |print| {
                let print = format!("TLS SHA256:{print}");
                own.trusts(&address, &print, &print)
            }));
            let config = ClientConfig::builder_with_provider(Arc::clone(&provider))
                .with_safe_default_protocol_versions()
                .map_err(io::Error::other)?
                .dangerous()
                .with_custom_certificate_verifier(Arc::new(Shown { trust, provider }))
                .with_no_client_auth();
            let connector = RustlsConnector::from(Arc::new(config));
            if known.port == TLS_PORT {
                RustlsFtpStream::connect_secure_implicit_with_stream(stream, connector, &host)
            } else {
                RustlsFtpStream::connect_with_stream(stream)
                    .and_then(|stream| stream.into_secure(connector, &host))
            }
        } else {
            RustlsFtpStream::connect_with_stream(stream)
        }
        .map_err(failed)?;
        let names = Names::default();
        stream.set_encoding(names.clone());
        // As a browser does it.
        let user = if known.user.is_empty() {
            "anonymous"
        } else {
            &known.user
        };
        let mut password = known.password.clone();
        for attempt in 0..3 {
            if password.is_empty() && user != "anonymous" {
                password = ask_for(&link.asker, &known.title(), "Password", true)?;
            }
            match stream.login(user, password.as_str()) {
                Ok(()) => break,
                Err(FtpError::UnexpectedResponse(response))
                    if response.status == Status::NotLoggedIn
                        && attempt < 2
                        && user != "anonymous" =>
                {
                    password.clear();
                }
                Err(error) => return Err(failed(error)),
            }
        }
        link.remember(|p| p.password = password);
        if known.kind == Kind::Ftps && known.port == TLS_PORT {
            // The library asks for safe transfers only when TLS starts with a
            // command, but always expects them.
            for command in ["PBSZ 0", "PROT P"] {
                stream
                    .custom_command(command, &[Status::CommandOk])
                    .map_err(failed)?;
            }
        }
        stream.set_mode(Mode::ExtendedPassive);
        // Some servers behind a router tell their inner address.
        stream.set_passive_nat_workaround(true);
        stream.transfer_type(FileType::Binary).map_err(failed)?;
        let features = stream.feat().unwrap_or_default();
        let has = |name: &str| features.keys().any(|key| key.eq_ignore_ascii_case(name));
        let mlsd = has("MLSD") || has("MLST");
        let utf8 = has("UTF8");
        if utf8 {
            let _ = stream.opts("UTF8", Some("ON"));
        }
        let mut ftp = Self {
            stream,
            mlsd,
            names,
        };
        // Old servers only have the other kind of passive connection.
        if ftp.list(".").is_err() {
            ftp.stream.set_mode(Mode::Passive);
        }
        Ok(ftp)
    }

    fn lines(&mut self) -> Result<Vec<String>, FtpError> {
        if self.mlsd {
            return self.stream.mlsd(None);
        }
        // Servers hide some files otherwise. Not all know the option.
        self.stream
            .list(Some("-a"))
            .or_else(|_| self.stream.list(None))
    }

    fn mode(line: &str) -> Option<u32> {
        let lower = line.to_ascii_lowercase();
        let (_, rest) = lower.split_once("unix.mode=")?;
        u32::from_str_radix(rest.split(';').next()?, 8).ok()
    }
}

/// Reads one line of a list. There is none for `.` and `..`.
fn read_line(line: &str, mlsd: bool) -> Option<Entry> {
    let line = line.trim_end_matches(['\r', '\n']);
    let (file, mode): (File, _) = if mlsd {
        let file = ListParser::parse_mlsd(line).ok()?;
        (file, Ftp::mode(line))
    } else {
        let posix = ListParser::parse_posix(line);
        (posix.or_else(|_| ListParser::parse_dos(line)).ok()?, None)
    };
    let name = file.name();
    if matches!(name, "" | "." | "..") || line.to_ascii_lowercase().starts_with("type=cdir;") {
        return None;
    }
    let modified = file.modified().duration_since(UNIX_EPOCH);
    Some(Entry {
        name: name.to_owned(),
        folder: file.is_directory(),
        link: file.is_symlink(),
        size: if file.is_directory() {
            0
        } else {
            file.size() as u64
        },
        modified: modified.ok().map(|time| time.as_secs() as i64),
        mode: mode.map(|mode| mode & 0o7777),
    })
}

impl Drop for Ftp {
    fn drop(&mut self) {
        // Otherwise it counts as open for a while, on servers that allow only
        // a few. It must not wait for one that is gone.
        let _ = self
            .stream
            .get_ref()
            .set_read_timeout(Some(Duration::from_secs(2)));
        let _ = self.stream.quit();
    }
}

impl Files for Ftp {
    fn knows_times(&self) -> bool {
        // The other list has them in the time zone of the server.
        self.mlsd
    }

    fn full(&mut self, path: &str) -> io::Result<String> {
        if !matches!(path, "" | "~") {
            self.stream.cwd(path).map_err(failed)?;
        }
        self.stream.pwd().map_err(failed)
    }

    fn list(&mut self, folder: &str) -> io::Result<Vec<Entry>> {
        // Without the folder in the command, because not all servers take one
        // with spaces.
        self.stream.cwd(folder).map_err(failed)?;
        let old = self.names.old.load(Ordering::Relaxed);
        let mut lines = self.lines().map_err(failed)?;
        if self.names.old.load(Ordering::Relaxed) != old {
            // The first ones were read in another way than the last ones.
            lines = self.lines().map_err(failed)?;
        }
        Ok(lines
            .iter()
            .filter_map(|line| read_line(line, self.mlsd))
            .collect())
    }

    fn look(&mut self, path: &str) -> io::Result<Entry> {
        if path == "/" {
            return Ok(Entry {
                name: "/".to_owned(),
                folder: true,
                link: false,
                size: 0,
                modified: None,
                mode: None,
            });
        }
        let name = name_of(path);
        self.list(&parent(path))?
            .into_iter()
            .find(|entry| entry.name == name)
            .ok_or_else(|| {
                io::Error::new(io::ErrorKind::NotFound, "There is no such file or folder.")
            })
    }

    fn make_folder(&mut self, path: &str) -> io::Result<()> {
        self.stream.mkdir(path).map_err(failed)
    }

    fn remove_file(&mut self, path: &str) -> io::Result<()> {
        self.stream.rm(path).map_err(failed)
    }

    fn remove_folder(&mut self, path: &str) -> io::Result<()> {
        // Not while it is the current one.
        let _ = self.stream.cwd(parent(path));
        self.stream.rmdir(path).map_err(failed)
    }

    fn rename(&mut self, from: &str, to: &str) -> io::Result<()> {
        if self.look(to).is_ok() {
            return Err(exists());
        }
        self.stream.rename(from, to).map_err(failed)
    }

    fn replace(&mut self, from: &str, to: &str) -> io::Result<()> {
        // Many servers replace a file that is there, and others refuse to.
        self.stream
            .rename(from, to)
            .or_else(|_| {
                self.stream.rm(to)?;
                self.stream.rename(from, to)
            })
            .map_err(failed)
    }

    fn set_mode(&mut self, path: &str, mode: u32) -> io::Result<()> {
        let done = self.stream.site(format!("CHMOD {mode:o} {path}"));
        done.map(drop).map_err(failed)
    }

    fn read(&mut self, path: &str, _size: u64, to: &mut dyn Write) -> io::Result<()> {
        let mut data = self.stream.retr_as_stream(path).map_err(failed)?;
        crate::files::copy(&mut data, to)?;
        data.finish().map_err(failed)
    }

    fn write(&mut self, path: &str, _size: u64, from: &mut dyn Read) -> io::Result<()> {
        let mut data = self.stream.put_with_stream(path).map_err(failed)?;
        crate::files::copy(from, &mut data)?;
        if let DataStream::Ssl(stream) = data.get_mut() {
            // Many servers want every connection to continue the first one. Each
            // takes a ticket for that, and brings a new one. Without reading it
            // here, there would soon be none left.
            let tls = stream.mut_ref();
            // An empty file has not even begun yet.
            tls.flush()?;
            tls.conn.send_close_notify();
            tls.flush()?;
            let _ = tls.sock.shutdown(Shutdown::Write);
            let _ = tls.sock.set_read_timeout(Some(Duration::from_secs(2)));
            while matches!(tls.read(&mut [0; 1024]), Ok(read) if read > 0) {}
        }
        data.finish().map_err(failed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sends_names_back_as_they_came() {
        let names = Names::default();
        assert_eq!(names.decode("ü".as_bytes()), "ü");
        assert_eq!(names.encode("ü").unwrap(), "ü".as_bytes());
        let old = names.decode(b"gr\xfcn");
        assert_eq!(
            (old.as_str(), names.encode(&old).unwrap()),
            ("grün", b"gr\xfcn".to_vec())
        );
        let new = names.decode("ü".as_bytes());
        assert_eq!(names.encode(&new).unwrap(), "ü".as_bytes());
    }

    #[test]
    fn reads_lists() {
        let line = "type=file;size=12;modify=20240102030405;UNIX.mode=0644; a b.txt";
        let entry = read_line(line, true).unwrap();
        assert_eq!((entry.name.as_str(), entry.size), ("a b.txt", 12));
        assert_eq!(
            (entry.mode, entry.modified),
            (Some(0o644), Some(1_704_164_645))
        );
        assert_eq!(
            read_line("type=cdir;modify=20240102030405; /home", true),
            None
        );
        let line = "drwxr-xr-x    2 1000     1000         4096 Jan 02  2024 my dir";
        let entry = read_line(line, false).unwrap();
        assert!(entry.folder && entry.name == "my dir");
        assert_eq!(read_line("total 12", false), None);
        let line = "01-02-24  03:04PM       <DIR>          wwwroot";
        assert!(read_line(line, false).unwrap().folder);
    }
}
