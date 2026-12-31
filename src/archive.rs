//! Packs files into one compressed file, and unpacks it. With SSH, the server
//! does the work where it can, so that only the small file is sent.

use crate::ask::cancelled;
use crate::files::{Entry, Files, Local, is_name, join, quoted, write_safely};
use crate::link::Link;
use flate2::Compression;
use flate2::read::GzDecoder;
use flate2::write::GzEncoder;
use std::fs::File;
use std::io::{self, Read, Seek, Write};
use std::path::{Component, Path};

/// A size that is not known before all is written.
pub const UNKNOWN: u64 = u64::MAX;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    TarGz,
    Zip,
}

impl Format {
    pub fn ending(self) -> &'static str {
        match self {
            Self::TarGz => ".tar.gz",
            Self::Zip => ".zip",
        }
    }
}

/// Whether this app can unpack a file with this name.
pub fn is_archive(name: &str) -> bool {
    let name = name.to_lowercase();
    [".tar.gz", ".tgz", ".tar", ".zip"]
        .iter()
        .any(|ending| name.ends_with(ending))
}

type Going<'a> = &'a mut dyn FnMut(&str) -> bool;

/// Writes the items of a folder into one file.
pub fn pack(
    link: &Link,
    folder: &str,
    items: &[Entry],
    format: Format,
    to: &mut dyn Write,
    going: Going<'_>,
) -> io::Result<()> {
    if format == Format::TarGz && link.has_shell() && !link.is_local() {
        let there = link.sh("command -v tar && command -v gzip", b"");
        if there.is_ok_and(|done| done.status == Some(0)) {
            // A `./` before the names, so that none is taken for an option.
            let names: Vec<_> = items
                .iter()
                .map(|item| quoted(&format!("./{}", item.name)))
                .collect();
            // With 1, a file changed while it was read, as logs do.
            let command = format!(
                "cd {} && {{ tar -czf - {}; [ $? -le 1 ]; }}",
                quoted(folder),
                names.join(" ")
            );
            if let Some(wsl) = link.wsl() {
                return wsl.read(&command, to);
            }
            return link.ssh()?.stream(&command, &mut |data| {
                if !going("") {
                    return Err(cancelled());
                }
                to.write_all(data)
            });
        }
    }
    let mut files = link.files()?;
    match format {
        Format::TarGz => {
            let mut tar = tar::Builder::new(GzEncoder::new(to, Compression::default()));
            for item in items {
                add(
                    files.as_mut(),
                    folder,
                    &item.name,
                    item,
                    going,
                    &mut |path, entry, bytes| {
                        let mut header = tar::Header::new_gnu();
                        header.set_mode(entry.mode.unwrap_or(if entry.folder {
                            0o755
                        } else {
                            0o644
                        }));
                        header.set_mtime(entry.modified.unwrap_or(0).max(0) as u64);
                        header.set_entry_type(if entry.folder {
                            tar::EntryType::Directory
                        } else {
                            tar::EntryType::Regular
                        });
                        header.set_size(bytes.metadata()?.len());
                        tar.append_data(&mut header, path, bytes)
                    },
                )?;
            }
            tar.into_inner()?.finish()?.flush()
        }
        Format::Zip => {
            let mut zip = zip::ZipWriter::new_stream(to);
            for item in items {
                add(
                    files.as_mut(),
                    folder,
                    &item.name,
                    item,
                    going,
                    &mut |path, entry, bytes| {
                        let options = zip::write::SimpleFileOptions::default()
                            .large_file(true)
                            .unix_permissions(entry.mode.unwrap_or(if entry.folder {
                                0o755
                            } else {
                                0o644
                            }));
                        if entry.folder {
                            return zip.add_directory(path, options).map_err(io::Error::other);
                        }
                        zip.start_file(path, options).map_err(io::Error::other)?;
                        io::copy(bytes, &mut zip).map(drop)
                    },
                )?;
            }
            zip.finish().map_err(io::Error::other)?.into_inner().flush()
        }
    }
}

type Add<'a> = &'a mut dyn FnMut(&str, &Entry, &mut File) -> io::Result<()>;

fn add(
    files: &mut dyn Files,
    folder: &str,
    path: &str,
    entry: &Entry,
    going: Going<'_>,
    to: Add<'_>,
) -> io::Result<()> {
    if !going(path) {
        return Err(cancelled());
    }
    let full = join(folder, path);
    // The size has to be known before the file is written, and it may change
    // while it is read. The file has no name, and is gone when it is closed.
    let mut bytes =
        tempfile::tempfile_in(crate::store::folder()).or_else(|_| tempfile::tempfile())?;
    if entry.folder {
        // It could lead in a circle.
        if entry.link {
            return Ok(());
        }
        to(path, entry, &mut bytes)?;
        for inside in files.list(&full)? {
            add(files, folder, &join(path, &inside.name), &inside, going, to)?;
        }
        return Ok(());
    }
    files.read(&full, entry.size, &mut bytes)?;
    bytes.rewind()?;
    to(path, entry, &mut bytes)
}

/// Unpacks an archive into the folder that it is in.
pub fn unpack(link: &Link, folder: &str, name: &str, going: Going<'_>) -> io::Result<()> {
    let lower = name.to_lowercase();
    let path = join(folder, name);
    if link.has_shell() && !link.is_local() {
        let file = quoted(&format!("./{name}"));
        let tool = match () {
            () if lower.ends_with(".zip") => format!("unzip -o {file}"),
            () if lower.ends_with(".tar") => format!("tar -xf {file}"),
            () => format!("gzip -dc {file} | tar -xf -"),
        };
        let command = format!("cd {} && {tool} >/dev/null", quoted(folder));
        return link.sh(&command, b"")?.worked().map(drop);
    }
    if !link.is_local() {
        return Err(io::Error::other(
            "This server can't unpack files. Copy it to this computer first.",
        ));
    }
    let file = File::open(Local::path(&path))?;
    if lower.ends_with(".zip") {
        let mut zip = zip::ZipArchive::new(file).map_err(io::Error::other)?;
        for index in 0..zip.len() {
            let mut entry = zip.by_index(index).map_err(io::Error::other)?;
            let (name, is_folder) = (entry.name().to_owned(), entry.is_dir());
            let (size, mode) = (entry.size(), entry.unix_mode());
            // A link would be a way out of the folder.
            if !entry.is_symlink() {
                put(
                    folder,
                    Path::new(&name),
                    is_folder,
                    size,
                    mode,
                    &mut entry,
                    going,
                )?;
            }
        }
        return Ok(());
    }
    let from: Box<dyn Read> = if lower.ends_with(".tar") {
        Box::new(file)
    } else {
        Box::new(GzDecoder::new(io::BufReader::new(file)))
    };
    let mut tar = tar::Archive::new(from);
    for entry in tar.entries()? {
        let mut entry = entry?;
        let kind = entry.header().entry_type();
        if kind.is_file() || kind.is_dir() {
            let name = entry.path()?.into_owned();
            let (size, mode) = (entry.size(), entry.header().mode().ok());
            put(folder, &name, kind.is_dir(), size, mode, &mut entry, going)?;
        }
    }
    Ok(())
}

/// Writes one part of an archive, and never outside of the folder.
fn put(
    folder: &str,
    name: &Path,
    is_folder: bool,
    size: u64,
    mode: Option<u32>,
    from: &mut dyn Read,
    going: Going<'_>,
) -> io::Result<()> {
    let mut parts = Vec::new();
    for part in name.components() {
        match part {
            Component::Normal(part) => parts.push(part.to_string_lossy().into_owned()),
            Component::CurDir => {}
            _ => return Err(outside()),
        }
    }
    let Some(last) = parts.last().cloned() else {
        return Ok(());
    };
    if !going(&last) {
        return Err(cancelled());
    }
    let folders = if is_folder {
        parts.len()
    } else {
        parts.len() - 1
    };
    let mut path = folder.to_owned();
    for part in &parts[..folders] {
        if !is_name(part) {
            return Err(outside());
        }
        path = join(&path, part);
        match Local::path(&path).symlink_metadata() {
            Ok(there) if there.is_dir() => {}
            Ok(_) => return Err(outside()),
            Err(_) => Local.make_folder(&path)?,
        }
    }
    if is_folder {
        return Ok(());
    }
    // Without the bits that give a program the rights of its owner.
    write_safely(
        &mut Local,
        &join(&path, &last),
        size,
        mode.map(|mode| mode & 0o777),
        from,
    )
}

fn outside() -> io::Error {
    io::Error::other("The archive has files that would be outside of this folder.")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::files::tests::empty_folder;
    use std::fs;
    use std::sync::Arc;

    #[test]
    fn packs_and_unpacks() {
        let at = empty_folder("archive");
        fs::create_dir_all(join(&at, "from/a/Größe 订单")).unwrap();
        fs::create_dir(join(&at, "from/a/empty")).unwrap();
        fs::write(join(&at, "from/a/Größe 订单/x"), vec![5; 500_000]).unwrap();
        let link = Link::local(Arc::new(|_| None));
        for format in [Format::TarGz, Format::Zip] {
            let name = format!("a{}", format.ending());
            let to = join(&at, format.ending());
            fs::create_dir(&to).unwrap();
            let items = Local.list(&join(&at, "from")).unwrap();
            let mut file = File::create(join(&to, &name)).unwrap();
            pack(
                &link,
                &join(&at, "from"),
                &items,
                format,
                &mut file,
                &mut |_| true,
            )
            .unwrap();
            assert!(fs::metadata(join(&to, &name)).unwrap().len() < 50_000);
            assert!(is_archive(&name));
            unpack(&link, &to, &name, &mut |_| true).unwrap();
            assert_eq!(
                fs::read(join(&to, "a/Größe 订单/x")).unwrap(),
                vec![5; 500_000]
            );
            assert!(fs::metadata(join(&to, "a/empty")).unwrap().is_dir());
        }
        fs::remove_dir_all(&at).unwrap();
    }

    #[test]
    fn stays_in_the_folder() {
        let at = empty_folder("outside");
        let folder = join(&at, "in");
        fs::create_dir(&folder).unwrap();
        let write = |name: &str| {
            put(
                &folder,
                Path::new(name),
                false,
                1,
                None,
                &mut &b"x"[..],
                &mut |_| true,
            )
        };
        assert!(
            write("../out").is_err() && write("/out").is_err() && write("a/../../out").is_err()
        );
        write("./b/c").unwrap();
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&at, join(&folder, "link")).unwrap();
            assert!(write("link/out").is_err());
        }
        assert_eq!(fs::read_dir(&at).unwrap().count(), 1);
        fs::remove_dir_all(&at).unwrap();
    }
}
