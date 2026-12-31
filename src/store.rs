//! The settings file next to the app. With a master password all of it is
//! encrypted. Without one, passwords are left out.

use crate::profile::Settings;
use argon2::{Algorithm, Argon2, Params, Version};
use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64;
use chacha20poly1305::aead::{Aead, KeyInit};
use chacha20poly1305::{Key, XChaCha20Poly1305, XNonce};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::{env, fs, io};
use zeroize::Zeroizing;

pub const FILE: &str = "shell-tool.json";
const FORMAT: u32 = 1;
/// How much memory, in KB, and how many rounds a key takes.
const MEMORY: u32 = 64 * 1024;
const ROUNDS: u32 = 3;

/// What is written to the file.
#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct Container {
    format: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    settings: Option<Settings>,
    #[serde(skip_serializing_if = "Option::is_none")]
    encrypted: Option<Encrypted>,
}

#[derive(Serialize, Deserialize)]
struct Encrypted {
    memory: u32,
    rounds: u32,
    salt: String,
    nonce: String,
    data: String,
}

/// The key that a master password gives.
#[derive(Clone)]
pub struct Master {
    key: Zeroizing<[u8; 32]>,
    salt: [u8; 16],
    memory: u32,
    rounds: u32,
}

fn random<const N: usize>() -> io::Result<[u8; N]> {
    let mut bytes = [0; N];
    getrandom::fill(&mut bytes).map_err(|e| io::Error::other(e.to_string()))?;
    Ok(bytes)
}

fn damaged() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "The settings file is damaged.")
}

impl Master {
    /// Takes a moment, to make guessing slow.
    pub fn new(password: &str) -> io::Result<Self> {
        Self::derive(password, random()?, MEMORY, ROUNDS)
    }

    fn derive(password: &str, salt: [u8; 16], memory: u32, rounds: u32) -> io::Result<Self> {
        // A damaged file must not take all of the memory.
        if memory > 1024 * 1024 || rounds > 100 {
            return Err(damaged());
        }
        let params = Params::new(memory, rounds, 1, Some(32)).map_err(|_| damaged())?;
        let mut key = Zeroizing::new([0; 32]);
        Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
            .hash_password_into(password.as_bytes(), &salt, &mut key[..])
            .map_err(|e| io::Error::other(e.to_string()))?;
        Ok(Self {
            key,
            salt,
            memory,
            rounds,
        })
    }

    fn cipher(&self) -> XChaCha20Poly1305 {
        XChaCha20Poly1305::new(&Key::from(*self.key))
    }
}

/// What was found next to the app.
pub enum Found {
    Nothing,
    Settings(Box<Settings>),
    /// It needs the master password.
    Locked,
}

/// The folder of the app. On macOS that is the one with the `.app` in it.
pub fn folder() -> PathBuf {
    let program = env::current_exe().unwrap_or_default();
    let app = program
        .ancestors()
        .find(|path| cfg!(target_os = "macos") && path.extension().is_some_and(|e| e == "app"))
        .unwrap_or(&program);
    app.parent().unwrap_or(Path::new(".")).to_owned()
}

pub fn default_path() -> PathBuf {
    folder().join(FILE)
}

fn read(path: &Path) -> io::Result<Option<Container>> {
    let text = match fs::read(path) {
        Ok(text) => text,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let container: Container = serde_json::from_slice(&text).map_err(|_| damaged())?;
    if container.format > FORMAT {
        return Err(io::Error::other(
            "The settings file was made by a newer Shell Tool.",
        ));
    }
    Ok(Some(container))
}

pub fn load(path: &Path) -> io::Result<Found> {
    Ok(match read(path)? {
        None => Found::Nothing,
        Some(Container {
            encrypted: Some(_), ..
        }) => Found::Locked,
        Some(Container {
            settings: Some(settings),
            ..
        }) => Found::Settings(Box::new(settings)),
        Some(_) => return Err(damaged()),
    })
}

/// Opens a file with a master password.
pub fn unlock(path: &Path, password: &str) -> io::Result<(Settings, Master)> {
    let encrypted = read(path)?.and_then(|c| c.encrypted).ok_or_else(damaged)?;
    let bytes = |text: &str| BASE64.decode(text).map_err(|_| damaged());
    let salt = bytes(&encrypted.salt)?.try_into().map_err(|_| damaged())?;
    let nonce: [u8; 24] = bytes(&encrypted.nonce)?.try_into().map_err(|_| damaged())?;
    let master = Master::derive(password, salt, encrypted.memory, encrypted.rounds)?;
    let text = master
        .cipher()
        .decrypt(&XNonce::from(nonce), &bytes(&encrypted.data)?[..])
        .map_err(|_| {
            io::Error::new(
                io::ErrorKind::PermissionDenied,
                "This is not the master password.",
            )
        })?;
    let text = Zeroizing::new(text);
    let settings = serde_json::from_slice(&text).map_err(|_| damaged())?;
    Ok((settings, master))
}

pub fn save(path: &Path, settings: &Settings, master: Option<&Master>) -> io::Result<()> {
    let mut container = Container {
        format: FORMAT,
        ..Container::default()
    };
    if let Some(master) = master {
        let nonce: [u8; 24] = random()?;
        let text = Zeroizing::new(serde_json::to_vec(settings)?);
        let data = master
            .cipher()
            .encrypt(&XNonce::from(nonce), &text[..])
            .map_err(|_| io::Error::other("The settings could not be encrypted."))?;
        container.encrypted = Some(Encrypted {
            memory: master.memory,
            rounds: master.rounds,
            salt: BASE64.encode(master.salt),
            nonce: BASE64.encode(nonce),
            data: BASE64.encode(data),
        });
    } else {
        let mut settings = settings.clone();
        for profile in &mut settings.profiles {
            profile.password.clear();
            profile.passphrase.clear();
        }
        container.settings = Some(settings);
    }
    let mut text = serde_json::to_vec_pretty(&container)?;
    text.push(b'\n');
    write_whole(path, &text)
}

/// Writes a new file completely before it replaces the old one.
fn write_whole(path: &Path, bytes: &[u8]) -> io::Result<()> {
    use io::Write;
    let mut name = path.as_os_str().to_owned();
    name.push(".new");
    let new = PathBuf::from(name);
    let mut options = fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    // It tells where the user has accounts.
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let written = options.open(&new).and_then(|mut file| {
        file.write_all(bytes)?;
        file.sync_all()
    });
    let result = written.and_then(|()| fs::rename(&new, path));
    if result.is_err() {
        let _ = fs::remove_file(&new);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::profile::Profile;

    fn example() -> Settings {
        let mut settings = Settings::default();
        settings.profiles.push(Profile {
            id: 1,
            name: "Büro".into(),
            host: "server.example".into(),
            password: "geheim-42".into(),
            ..Profile::default()
        });
        settings
    }

    #[test]
    fn keeps_settings() {
        let folder = env::temp_dir().join(format!("shell-tool-store-{}", std::process::id()));
        fs::create_dir_all(&folder).unwrap();
        let path = folder.join(FILE);
        assert!(matches!(load(&path).unwrap(), Found::Nothing));

        // Without a master password there is no password in the file.
        save(&path, &example(), None).unwrap();
        assert!(!fs::read_to_string(&path).unwrap().contains("geheim"));
        let Found::Settings(settings) = load(&path).unwrap() else {
            panic!("no settings")
        };
        assert_eq!(settings.profiles[0].name, "Büro");
        assert_eq!(settings.profiles[0].password, "");

        // With one, nothing can be read.
        let master = Master::new("correct horse").unwrap();
        save(&path, &example(), Some(&master)).unwrap();
        let text = fs::read_to_string(&path).unwrap();
        assert!(!text.contains("geheim") && !text.contains("server.example"));
        assert!(matches!(load(&path).unwrap(), Found::Locked));
        assert_eq!(unlock(&path, "correct horse").unwrap().0, example());
        let wrong = unlock(&path, "wrong").err().unwrap();
        assert_eq!(wrong.kind(), io::ErrorKind::PermissionDenied);

        fs::write(&path, "{").unwrap();
        assert!(load(&path).is_err());
        assert_eq!(fs::read_dir(&folder).unwrap().count(), 1);
        fs::remove_dir_all(&folder).unwrap();
    }
}
