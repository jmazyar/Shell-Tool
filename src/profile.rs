//! A saved connection, and the settings of the app.

use crate::packets::Packet;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Kind {
    #[default]
    Ssh,
    /// Files over SSH, without a terminal.
    Sftp,
    /// Files with the older protocol, for servers without SFTP.
    Scp,
    Ftp,
    /// FTP that is encrypted with TLS.
    Ftps,
    Telnet,
    Serial,
    /// A shell or any other program on this computer.
    Local,
}

impl Kind {
    pub const ALL: [Self; 8] = [
        Self::Ssh,
        Self::Sftp,
        Self::Scp,
        Self::Ftp,
        Self::Ftps,
        Self::Telnet,
        Self::Serial,
        Self::Local,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Self::Ssh => "SSH",
            Self::Sftp => "SFTP",
            Self::Scp => "SCP",
            Self::Ftp => "FTP",
            Self::Ftps => "FTPS",
            Self::Telnet => "Telnet",
            Self::Serial => "Serial",
            Self::Local => "Local",
        }
    }

    pub fn about(self) -> &'static str {
        match self {
            Self::Ssh => "Terminal and files",
            Self::Sftp => "Only files, over SSH",
            Self::Scp => "Terminal and files, for servers without SFTP",
            Self::Ftp => "Files, without encryption",
            Self::Ftps => "Files over FTP, encrypted with TLS",
            Self::Telnet => "Terminal, without encryption",
            Self::Serial => "The console of a device on a serial port",
            Self::Local => "A shell or program on this computer",
        }
    }

    pub fn port(self) -> u16 {
        match self {
            Self::Ftp | Self::Ftps => 21,
            Self::Telnet => 23,
            _ => 22,
        }
    }

    /// Whether it goes through SSH.
    pub fn is_ssh(self) -> bool {
        matches!(self, Self::Ssh | Self::Sftp | Self::Scp)
    }

    pub fn has_terminal(self) -> bool {
        !matches!(self, Self::Sftp | Self::Ftp | Self::Ftps)
    }

    /// Whether there are files on the other side.
    pub fn has_files(self) -> bool {
        self.is_ssh() || matches!(self, Self::Ftp | Self::Ftps)
    }

    pub fn has_user(self) -> bool {
        self.has_files()
    }

    pub fn has_host(self) -> bool {
        !matches!(self, Self::Serial | Self::Local)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "kebab-case")]
pub struct Profile {
    /// Never changes, unlike the name.
    pub id: u64,
    pub name: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub group: String,
    pub kind: Kind,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub host: String,
    pub port: u16,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub user: String,
    /// Only saved in an encrypted settings file. See `store`.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub password: String,
    /// The path of a private key.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub key: String,
    /// Only saved in an encrypted settings file, too.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub passphrase: String,
    /// Use the keys of the SSH agent.
    pub agent: bool,
    /// The connection to go through.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub jump: Option<u64>,
    /// Such as `8080:localhost:80` or `socks 1080`, one in each line.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub forwards: String,
    /// The folder that files start in.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub folder: String,
    /// Typed once the terminal is there. For `Local`, the program to run.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub command: String,
    pub baud: u32,
}

impl Default for Profile {
    fn default() -> Self {
        Self {
            id: 0,
            name: String::new(),
            group: String::new(),
            kind: Kind::Ssh,
            host: String::new(),
            port: 22,
            user: String::new(),
            password: String::new(),
            key: String::new(),
            passphrase: String::new(),
            agent: true,
            jump: None,
            forwards: String::new(),
            folder: String::new(),
            command: String::new(),
            baud: 115_200,
        }
    }
}

impl Profile {
    /// What it is called where it has no name.
    pub fn title(&self) -> String {
        if !self.name.is_empty() {
            return self.name.clone();
        }
        match self.kind {
            Kind::Local if self.command.is_empty() => "Local shell".to_owned(),
            Kind::Local => self.command.clone(),
            Kind::Serial => self.host.clone(),
            _ if self.user.is_empty() => self.host.clone(),
            _ => format!("{}@{}", self.user, self.host),
        }
    }

    /// What is missing before it can be used.
    pub fn problem(&self) -> Option<&'static str> {
        match self.kind {
            Kind::Serial if self.host.trim().is_empty() => Some("Choose a serial port."),
            kind if kind.has_host() && self.host.trim().is_empty() => Some("Enter a host."),
            kind if kind.has_host() && self.port == 0 => Some("Enter a port."),
            kind if kind.is_ssh() => crate::ssh::forwards(&self.forwards).err(),
            _ => None,
        }
    }

    /// Reads what is typed for a quick connection: `user@host:port`, with
    /// `ssh://`, `sftp://`, `scp://`, `ftp://`, `ftps://`, or `telnet://`
    /// before it.
    pub fn parse(text: &str) -> Option<Self> {
        let text = text.trim();
        let (kind, rest) = match text.split_once("://") {
            Some((scheme, rest)) => {
                let found = Kind::ALL
                    .into_iter()
                    .find(|kind| kind.has_host() && kind.name().eq_ignore_ascii_case(scheme));
                (found?, rest)
            }
            None => (Kind::Ssh, text.strip_prefix("ssh ").unwrap_or(text).trim()),
        };
        let (rest, folder) = match rest.split_once('/') {
            Some((rest, "")) => (rest, String::new()),
            Some((rest, folder)) => (rest, format!("/{folder}")),
            None => (rest, String::new()),
        };
        let (user, address) = rest.rsplit_once('@').unwrap_or(("", rest));
        // The colons of an IPv6 address are not for a port.
        let (host, port) = if let Some(inside) = address.strip_prefix('[') {
            let (host, after) = inside.split_once(']')?;
            (host, after.strip_prefix(':'))
        } else {
            match address.split_once(':') {
                Some((host, port)) if !port.contains(':') => (host, Some(port)),
                _ => (address, None),
            }
        };
        let port = match port {
            Some(port) => port.parse().ok().filter(|port| *port != 0)?,
            None => kind.port(),
        };
        if host.is_empty() || host.contains(char::is_whitespace) {
            return None;
        }
        Some(Self {
            kind,
            host: host.to_owned(),
            port,
            user: user.to_owned(),
            folder,
            ..Self::default()
        })
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Theme {
    #[default]
    System,
    Light,
    Dark,
    BlueDark,
    BlueLight,
    GreenDark,
    WarmLight,
    HighContrast,
}

/// A style from a newer version must not make the whole file unreadable.
fn known_theme<'de, D: serde::Deserializer<'de>>(from: D) -> Result<Theme, D::Error> {
    let name = String::deserialize(from)?;
    Ok(serde_json::from_value(name.into()).unwrap_or_default())
}

/// A command that the user wrote.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Snippet {
    pub text: String,
    pub about: String,
}

/// Everything that is in the settings file.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "kebab-case")]
pub struct Settings {
    #[serde(deserialize_with = "known_theme")]
    pub theme: Theme,
    /// Light terminals in light styles.
    pub light_terminal: bool,
    pub font_size: f32,
    /// Lines that can be scrolled back.
    pub scrollback: usize,
    /// Local shells keep no history.
    pub private_shells: bool,
    pub hidden_files: bool,
    /// The most KB in a second for each transfer. 0 is no limit.
    pub speed_limit: u64,
    pub profiles: Vec<Profile>,
    pub snippets: Vec<Snippet>,
    pub packets: Vec<Packet>,
    /// The keys of the servers that the user trusts.
    pub hosts: BTreeMap<String, String>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            theme: Theme::System,
            light_terminal: false,
            font_size: 14.0,
            scrollback: 10_000,
            private_shells: true,
            hidden_files: true,
            speed_limit: 0,
            profiles: Vec::new(),
            snippets: Vec::new(),
            packets: Vec::new(),
            hosts: BTreeMap::new(),
        }
    }
}

impl Settings {
    pub fn new_id(&self) -> u64 {
        self.profiles.iter().map(|p| p.id).max().unwrap_or(0) + 1
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_the_style() {
        let theme = |text: &str| serde_json::from_str::<Settings>(text).unwrap().theme;
        assert_eq!(theme(r#"{"theme": "blue-dark"}"#), Theme::BlueDark);
        assert_eq!(theme(r#"{"theme": "from the future"}"#), Theme::System);
        assert_eq!(theme("{}"), Theme::System);
        let settings = Settings {
            theme: Theme::HighContrast,
            ..Settings::default()
        };
        let text = serde_json::to_string(&settings).unwrap();
        assert_eq!(theme(&text), Theme::HighContrast);
    }

    #[test]
    fn reads_addresses() {
        let read = |text: &str| {
            let p = Profile::parse(text).unwrap();
            (p.kind, p.user, p.host, p.port, p.folder)
        };
        let s = str::to_owned;
        assert_eq!(read("me@box"), (Kind::Ssh, s("me"), s("box"), 22, s("")));
        assert_eq!(
            read("ssh box:2222"),
            (Kind::Ssh, s(""), s("box"), 2222, s(""))
        );
        assert_eq!(
            read("sftp://a@b@box/var/www"),
            (Kind::Sftp, s("a@b"), s("box"), 22, s("/var/www"))
        );
        assert_eq!(
            read("ftps://box/"),
            (Kind::Ftps, s(""), s("box"), 21, s(""))
        );
        assert_eq!(
            read("me@[fe80::1]:24"),
            (Kind::Ssh, s("me"), s("fe80::1"), 24, s(""))
        );
        assert_eq!(read("fe80::1").2, "fe80::1");
        for bad in ["", "me@", "box:0", "box:99999", "http://box", "ls -la"] {
            assert_eq!(Profile::parse(bad), None, "{bad}");
        }
    }
}
