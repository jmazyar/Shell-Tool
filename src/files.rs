//! Files, wherever they are. Paths have `/` between their parts, on Windows
//! too, where they look like `C:/Users`, and `/` has the drives.

use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, UNIX_EPOCH};
use std::{env, fs};

#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    pub name: String,
    /// A folder, or a link to one.
    pub folder: bool,
    pub link: bool,
    pub size: u64,
    /// In seconds since 1970.
    pub modified: Option<i64>,
    /// The permissions, such as `0o644`.
    pub mode: Option<u32>,
}

/// Files that can be worked with. A call returns when its work is done.
pub trait Files: Send {
    /// The full path of a folder. An empty one is where the user starts.
    fn full(&mut self, path: &str) -> io::Result<String>;
    fn list(&mut self, folder: &str) -> io::Result<Vec<Entry>>;
    /// Whether the times of files can be compared with those of other places.
    fn knows_times(&self) -> bool {
        true
    }
    /// What is at `path`, following links.
    fn look(&mut self, path: &str) -> io::Result<Entry>;
    fn make_folder(&mut self, path: &str) -> io::Result<()>;
    fn remove_file(&mut self, path: &str) -> io::Result<()>;
    /// Only an empty one.
    fn remove_folder(&mut self, path: &str) -> io::Result<()>;
    /// Does not replace what is at `to` already, as far as the server can tell.
    fn rename(&mut self, from: &str, to: &str) -> io::Result<()>;
    /// Puts a file in place of another one, if there is one.
    fn replace(&mut self, from: &str, to: &str) -> io::Result<()>;
    fn set_mode(&mut self, path: &str, mode: u32) -> io::Result<()>;
    fn read(&mut self, path: &str, size: u64, to: &mut dyn Write) -> io::Result<()>;
    fn write(&mut self, path: &str, size: u64, from: &mut dyn Read) -> io::Result<()>;
}

/// The path of `name` in `folder`.
pub fn join(folder: &str, name: &str) -> String {
    if folder.ends_with('/') || folder.is_empty() {
        format!("{folder}{name}")
    } else {
        format!("{folder}/{name}")
    }
}

pub fn name_of(path: &str) -> &str {
    path.trim_end_matches('/')
        .rsplit('/')
        .next()
        .unwrap_or(path)
}

pub fn parent(path: &str) -> String {
    let path = path.trim_end_matches('/');
    match path.rfind('/') {
        Some(0) | None => "/".to_owned(),
        // The folder of `C:/Users` is `C:/`.
        Some(at) if at == 2 && path.as_bytes()[1] == b':' => path[..3].to_owned(),
        Some(at) => path[..at].to_owned(),
    }
}

/// Whether `name` can be the name of one file, and not a path.
pub fn is_name(name: &str) -> bool {
    !matches!(name, "" | "." | "..")
        && !name.contains(['/', '\0'])
        && !(cfg!(windows) && name.contains('\\'))
}

/// Folders first, then by name.
pub fn sort(entries: &mut [Entry]) {
    entries.sort_by_cached_key(|e| (!e.folder, e.name.to_lowercase(), e.name.clone()));
}

/// Removes a file, or a folder with everything in it. Links are removed, and
/// not what they lead to.
pub fn remove_all(
    files: &mut dyn Files,
    path: &str,
    entry: &Entry,
    going: &mut dyn FnMut(&str) -> bool,
) -> io::Result<()> {
    if !going(path) {
        return Err(crate::ask::cancelled());
    }
    if !entry.folder || entry.link {
        return files.remove_file(path);
    }
    for inside in files.list(path)? {
        remove_all(files, &join(path, &inside.name), &inside, going)?;
    }
    files.remove_folder(path)
}

/// Writes a file completely before it takes the place of the old one, which
/// also gives it its permissions.
pub fn write_safely(
    files: &mut dyn Files,
    path: &str,
    size: u64,
    mode: Option<u32>,
    from: &mut dyn Read,
) -> io::Result<()> {
    let new = join(&parent(path), &format!(".{}.part", name_of(path)));
    let result = files.write(&new, size, from).and_then(|()| {
        if let Some(mode) = mode {
            // Some servers do not know permissions.
            let _ = files.set_mode(&new, mode);
        }
        files.replace(&new, path)
    });
    if result.is_err() {
        let _ = files.remove_file(&new);
    }
    result
}

/// This computer.
pub struct Local;

impl Local {
    pub fn path(path: &str) -> PathBuf {
        // Without the last `/`, `C:` is not the root of the drive.
        if cfg!(windows) {
            PathBuf::from(path.replace('/', "\\"))
        } else {
            PathBuf::from(path)
        }
    }

    pub fn text(path: &Path) -> String {
        let text = path.to_string_lossy();
        if cfg!(windows) {
            text.replace('\\', "/")
        } else {
            text.into_owned()
        }
    }

    pub fn home() -> PathBuf {
        env::home_dir()
            .filter(|home| home.is_dir())
            .unwrap_or_else(|| PathBuf::from("/"))
    }
}

fn entry(name: String, link: bool, about: &fs::Metadata) -> Entry {
    let modified = about.modified().ok().map(|time| {
        let seconds = |d: Duration| d.as_secs() as i64;
        time.duration_since(UNIX_EPOCH)
            .map_or_else(|before| -seconds(before.duration()), seconds)
    });
    #[cfg(unix)]
    let mode = Some(std::os::unix::fs::MetadataExt::mode(about) & 0o7777);
    #[cfg(not(unix))]
    let mode = None;
    Entry {
        name,
        folder: about.is_dir(),
        link,
        size: if about.is_dir() { 0 } else { about.len() },
        modified,
        mode,
    }
}

impl Files for Local {
    fn full(&mut self, path: &str) -> io::Result<String> {
        if cfg!(windows) && path == "/" {
            return Ok(path.to_owned());
        }
        let home = Self::home();
        let path = match path.strip_prefix('~') {
            _ if path.is_empty() => home,
            Some("") => home,
            Some(rest) if rest.starts_with('/') => home.join(&rest[1..]),
            _ => std::path::absolute(Self::path(path))?,
        };
        fs::metadata(&path)?;
        Ok(Self::text(&path))
    }

    fn list(&mut self, folder: &str) -> io::Result<Vec<Entry>> {
        if cfg!(windows) && folder == "/" {
            let drives = ('A'..='Z').map(|letter| format!("{letter}:"));
            let drives = drives.filter(|drive| Path::new(&format!("{drive}\\")).exists());
            return Ok(drives
                .map(|name| Entry {
                    name,
                    folder: true,
                    link: false,
                    size: 0,
                    modified: None,
                    mode: None,
                })
                .collect());
        }
        // `C:` alone would be the current folder of the drive.
        let folder = Self::path(&join(folder, ""));
        let mut entries = Vec::new();
        for found in fs::read_dir(&folder)? {
            let found = found?;
            let Ok(about) = found.metadata() else {
                // It is gone already.
                continue;
            };
            let link = about.is_symlink();
            // Of a link that leads nowhere, only the link is known.
            let about = if link {
                fs::metadata(found.path()).unwrap_or(about)
            } else {
                about
            };
            entries.push(entry(
                found.file_name().to_string_lossy().into_owned(),
                link,
                &about,
            ));
        }
        Ok(entries)
    }

    fn look(&mut self, path: &str) -> io::Result<Entry> {
        let about = fs::metadata(Self::path(path))?;
        Ok(entry(name_of(path).to_owned(), false, &about))
    }

    fn make_folder(&mut self, path: &str) -> io::Result<()> {
        fs::create_dir(Self::path(path))
    }

    fn remove_file(&mut self, path: &str) -> io::Result<()> {
        let path = Self::path(path);
        fs::remove_file(&path).or_else(|error| {
            // On Windows, a link to a folder is removed like a folder.
            if cfg!(windows) && path.is_symlink() {
                fs::remove_dir(&path)
            } else {
                Err(error)
            }
        })
    }

    fn remove_folder(&mut self, path: &str) -> io::Result<()> {
        fs::remove_dir(Self::path(path))
    }

    fn rename(&mut self, from: &str, to: &str) -> io::Result<()> {
        let (from, to) = (Self::path(from), Self::path(to));
        // Only the capital letters of a name may change, too.
        let same = || fs::canonicalize(&from).ok() == fs::canonicalize(&to).ok();
        if to.symlink_metadata().is_ok() && !same() {
            return Err(exists());
        }
        fs::rename(from, to)
    }

    fn replace(&mut self, from: &str, to: &str) -> io::Result<()> {
        fs::rename(Self::path(from), Self::path(to))
    }

    fn set_mode(&mut self, path: &str, mode: u32) -> io::Result<()> {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(Self::path(path), fs::Permissions::from_mode(mode))
        }
        #[cfg(not(unix))]
        {
            let _ = (path, mode);
            Err(io::ErrorKind::Unsupported.into())
        }
    }

    fn read(&mut self, path: &str, _size: u64, to: &mut dyn Write) -> io::Result<()> {
        copy(&mut fs::File::open(Self::path(path))?, to).map(drop)
    }

    fn write(&mut self, path: &str, _size: u64, from: &mut dyn Read) -> io::Result<()> {
        let mut file = fs::File::create(Self::path(path))?;
        copy(from, &mut file)?;
        file.flush()
    }
}

pub fn exists() -> io::Error {
    io::Error::new(
        io::ErrorKind::AlreadyExists,
        "There is something with this name already.",
    )
}

/// Like `io::copy`, in larger pieces.
pub fn copy(from: &mut dyn Read, to: &mut dyn Write) -> io::Result<u64> {
    let mut buffer = vec![0; 128 * 1024];
    let mut all = 0;
    loop {
        match from.read(&mut buffer) {
            Ok(0) => return Ok(all),
            Ok(read) => {
                to.write_all(&buffer[..read])?;
                all += read as u64;
            }
            Err(error)
                if error.kind() == io::ErrorKind::Interrupted && error.get_ref().is_none() => {}
            Err(error) => return Err(error),
        }
    }
}

/// The text for a POSIX shell that means exactly `text`.
pub fn quoted(text: &str) -> String {
    let plain = |c: char| c.is_ascii_alphanumeric() || "/._-+:@%,=".contains(c);
    if !text.is_empty() && text.chars().all(plain) {
        text.to_owned()
    } else {
        format!("'{}'", text.replace('\'', r"'\''"))
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;

    #[test]
    fn works_with_paths() {
        assert_eq!(join("/", "a"), "/a");
        assert_eq!(join("/a", "b"), "/a/b");
        assert_eq!(parent("/a/b/"), "/a");
        assert_eq!(parent("/a"), "/");
        assert_eq!(parent("/"), "/");
        assert_eq!(parent("C:/Users/me"), "C:/Users");
        assert_eq!(parent("C:/Users"), "C:/");
        assert_eq!(parent("C:"), "/");
        assert_eq!(name_of("/a/b.txt"), "b.txt");
        assert!(is_name("a b") && !is_name("a/b") && !is_name("..") && !is_name(""));
        assert_eq!(quoted("/var/www"), "/var/www");
        assert_eq!(quoted("it's $HOME"), r"'it'\''s $HOME'");
        assert_eq!(quoted(""), "''");
    }

    /// What every kind of files must be able to do, in the empty folder `at`.
    pub fn exercise(files: &mut dyn Files, at: &str) {
        let folder = join(at, "Größe 订单 'x'");
        files.make_folder(&folder).unwrap();
        let path = join(&folder, "a file.bin");
        let bytes: Vec<u8> = (0..700_001_u32).map(|n| (n % 251) as u8).collect();
        let size = bytes.len() as u64;
        write_safely(files, &path, size, Some(0o640), &mut &bytes[..]).unwrap();
        // Again, because it is there now.
        write_safely(files, &path, size, Some(0o640), &mut &bytes[..]).unwrap();
        let mut back = Vec::new();
        files.read(&path, size, &mut back).unwrap();
        assert!(back == bytes, "{} bytes came back", back.len());

        files
            .write(&join(&folder, "empty"), 0, &mut &[][..])
            .unwrap();
        let mut found = files.list(&folder).unwrap();
        sort(&mut found);
        let names: Vec<_> = found.iter().map(|e| (e.name.as_str(), e.size)).collect();
        assert_eq!(names, [("a file.bin", size), ("empty", 0)]);
        assert!(
            found[0].modified.is_some_and(|time| time > 1_600_000_000),
            "{found:?}"
        );
        if let Some(mode) = found[0].mode {
            assert_eq!(mode & 0o777, 0o640);
        }
        assert_eq!(files.look(&path).unwrap().size, size);

        files.rename(&path, &join(&folder, "b")).unwrap();
        assert!(
            files
                .rename(&join(&folder, "b"), &join(&folder, "empty"))
                .is_err()
        );
        assert!(files.look(&path).is_err());
        assert!(files.read(&path, 1, &mut Vec::new()).is_err());
        // Still works after errors.
        let entry = files.look(&folder).unwrap();
        assert!(entry.folder);
        remove_all(files, &folder, &entry, &mut |_| true).unwrap();
        assert_eq!(files.list(at).unwrap(), []);
        assert!(files.list(&folder).is_err());
    }

    pub fn empty_folder(name: &str) -> String {
        let folder = env::temp_dir().join(format!("shell-tool-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&folder);
        fs::create_dir_all(&folder).unwrap();
        Local::text(&folder)
    }

    #[test]
    fn works_with_local_files() {
        let at = empty_folder("local");
        exercise(&mut Local, &at);
        fs::remove_dir(Local::path(&at)).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn removes_links_and_not_their_targets() {
        let at = empty_folder("links");
        let (kept, gone) = (join(&at, "kept"), join(&at, "gone"));
        fs::create_dir(&kept).unwrap();
        fs::write(join(&kept, "file"), "x").unwrap();
        fs::create_dir(&gone).unwrap();
        std::os::unix::fs::symlink(&kept, join(&gone, "link")).unwrap();
        assert!(Local.list(&gone).unwrap()[0].folder);
        let entry = Local.look(&gone).unwrap();
        remove_all(&mut Local, &gone, &entry, &mut |_| true).unwrap();
        assert_eq!(Local.list(&kept).unwrap().len(), 1);
        assert_eq!(Local.list(&at).unwrap().len(), 1);
        fs::remove_dir_all(&at).unwrap();
    }
}
