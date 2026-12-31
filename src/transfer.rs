//! Copies and moves files between any two places.

use crate::archive::{self, Format};
use crate::ask::cancelled;
use crate::files::{Entry, Files, join, write_safely};
use crate::link::{Link, lock};
use std::collections::HashMap;
use std::io::{self, Read, Write};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, SyncSender, sync_channel};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

/// The most KB in a second for each transfer. 0 is no limit.
pub static LIMIT: AtomicU64 = AtomicU64::new(0);
/// How often a file is tried again when the connection was lost.
const TRIES: u32 = 3;

pub struct Request {
    pub from: Arc<Link>,
    pub to: Arc<Link>,
    /// What to copy, all in one folder.
    pub items: Vec<Entry>,
    pub from_folder: String,
    pub to_folder: String,
    pub how: How,
    /// Leave out files that are the same on the other side.
    pub only_new: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum How {
    Copy,
    /// Remove the originals afterwards.
    Move,
    /// Put all of it into one compressed file.
    Pack(Format),
    /// Unpack an archive in its own folder.
    Unpack,
    Delete,
}

#[derive(Default)]
struct Shared {
    cancel: AtomicBool,
    done: AtomicU64,
    all: AtomicU64,
    files: AtomicU64,
    now: Mutex<String>,
    result: Mutex<Option<Result<String, String>>>,
}

/// A transfer in the background. Dropping it stops it.
pub struct Transfer {
    pub title: String,
    /// Where the files go, to show them when it is done.
    pub to: Arc<Link>,
    pub from: Arc<Link>,
    shared: Arc<Shared>,
}

impl Drop for Transfer {
    fn drop(&mut self) {
        self.stop();
    }
}

impl Transfer {
    /// `changed` is called when there is something new to show.
    pub fn start(request: Request, changed: impl Fn() + Send + 'static) -> Self {
        let shared = Arc::new(Shared::default());
        let what = match &request.items[..] {
            [one] => one.name.clone(),
            items => format!("{} items", items.len()),
        };
        let to = &request.to_folder;
        let title = match request.how {
            How::Copy => format!("Copy {what} to {to}"),
            How::Move => format!("Move {what} to {to}"),
            How::Pack(_) => format!("Compress {what} to {to}"),
            How::Unpack => format!("Unpack {what}"),
            How::Delete => format!("Delete {what}"),
        };
        let transfer = Self {
            title,
            to: Arc::clone(&request.to),
            from: Arc::clone(&request.from),
            shared: Arc::clone(&shared),
        };
        thread::spawn(move || {
            let result = run(&request, &shared).map_err(|error| error.to_string());
            *lock(&shared.result) = Some(result);
            changed();
        });
        transfer
    }

    pub fn stop(&self) {
        self.shared.cancel.store(true, Ordering::Relaxed);
    }

    /// Bytes that were copied, and all of them.
    pub fn progress(&self) -> (u64, u64) {
        let get = |number: &AtomicU64| number.load(Ordering::Relaxed);
        (get(&self.shared.done), get(&self.shared.all))
    }

    /// The file that is being copied.
    pub fn now(&self) -> String {
        lock(&self.shared.now).clone()
    }

    /// What it ended with.
    pub fn result(&self) -> Option<Result<String, String>> {
        lock(&self.shared.result).clone()
    }
}

/// One thing to copy, with its path below the folder.
struct Item {
    path: String,
    entry: Entry,
}

/// Everything in `items`, folders before what is in them. Returns how many
/// links to folders are left out, because they could lead in a circle.
fn collect(
    files: &mut dyn Files,
    folder: &str,
    items: &[Entry],
    shared: &Shared,
) -> io::Result<(Vec<Item>, usize)> {
    let mut all = Vec::new();
    let mut left_out = 0;
    let mut open: Vec<Item> = items
        .iter()
        .rev()
        .map(|entry| Item {
            path: entry.name.clone(),
            entry: entry.clone(),
        })
        .collect();
    while let Some(item) = open.pop() {
        if shared.cancel.load(Ordering::Relaxed) {
            return Err(cancelled());
        }
        if item.entry.folder {
            if item.entry.link {
                left_out += 1;
                continue;
            }
            for entry in files.list(&join(folder, &item.path))? {
                // A server could try to write outside of the folder this way.
                if !crate::files::is_name(&entry.name) {
                    return Err(io::Error::other(format!(
                        "The name {:?} can't be used on this computer.",
                        entry.name
                    )));
                }
                open.push(Item {
                    path: join(&item.path, &entry.name),
                    entry,
                });
            }
        } else {
            shared.all.fetch_add(item.entry.size, Ordering::Relaxed);
        }
        all.push(item);
    }
    Ok((all, left_out))
}

/// The name of an archive with these files.
pub fn archive_name(items: &[Entry], folder: &str, format: Format) -> String {
    let name = match items {
        [one] => &one.name,
        _ => match crate::files::name_of(folder) {
            "" => "files",
            name => name.trim_end_matches(':'),
        },
    };
    format!("{name}{}", format.ending())
}

/// Finds out which files are the same on the other side already.
#[derive(Default)]
struct There {
    folders: HashMap<String, HashMap<String, Entry>>,
}

impl There {
    fn has(&mut self, to: &mut dyn Files, path: &str, entry: &Entry, times: bool) -> bool {
        let folder = crate::files::parent(path);
        let files = self.folders.entry(folder.clone()).or_insert_with(|| {
            let list = to.list(&folder).unwrap_or_default();
            list.into_iter()
                .map(|entry| (entry.name.clone(), entry))
                .collect()
        });
        files
            .get(crate::files::name_of(path))
            .is_some_and(|there| is_same(entry, there, times))
    }
}

/// Whether `there` is a copy of `entry`, by its size and time. In doubt, it is
/// not.
pub fn is_same(entry: &Entry, there: &Entry, times: bool) -> bool {
    let newer = there
        .modified
        .zip(entry.modified)
        .is_some_and(|(there, own)| there >= own);
    times && !there.folder && entry.size == there.size && newer
}

/// Whether the connection was lost, so that trying again can help.
fn is_lost(error: &io::Error) -> bool {
    use io::ErrorKind::*;
    matches!(
        error.kind(),
        NotConnected
            | ConnectionReset
            | ConnectionAborted
            | ConnectionRefused
            | BrokenPipe
            | TimedOut
            | UnexpectedEof
    )
}

/// Connects both sides again, a little later each time.
fn open_again(request: &Request, tries: &mut u32) -> io::Result<(Box<dyn Files>, Box<dyn Files>)> {
    loop {
        *tries += 1;
        thread::sleep(Duration::from_millis(500) * *tries);
        let from = request.from.files();
        match from.and_then(|from| Ok((from, request.to.files()?))) {
            Err(error) if is_lost(&error) && *tries < TRIES => {}
            result => return result,
        }
    }
}

fn run(request: &Request, shared: &Arc<Shared>) -> io::Result<String> {
    let mut going = |now: &str| {
        if !now.is_empty() {
            now.clone_into(&mut lock(&shared.now));
        }
        !shared.cancel.load(Ordering::Relaxed)
    };
    match request.how {
        How::Copy | How::Move => {}
        How::Pack(format) => return pack(request, format, shared),
        How::Unpack => {
            for item in &request.items {
                archive::unpack(&request.from, &request.from_folder, &item.name, &mut going)?;
            }
            return Ok("Done".to_owned());
        }
        How::Delete => {
            let mut files = request.from.files()?;
            for item in &request.items {
                let path = join(&request.from_folder, &item.name);
                crate::files::remove_all(files.as_mut(), &path, item, &mut going)?;
            }
            return Ok("Done".to_owned());
        }
    }
    let cut = request.how == How::Move;
    let same =
        Arc::ptr_eq(&request.from, &request.to) || request.from.is_local() && request.to.is_local();
    if same {
        if request.from_folder == request.to_folder {
            return Err(io::Error::other("The files are in this folder already."));
        }
        for item in request.items.iter().filter(|item| item.folder) {
            let own = join(&join(&request.from_folder, &item.name), "");
            if join(&request.to_folder, "").starts_with(&own) {
                return Err(io::Error::other(format!(
                    "The folder {} can't be put into itself.",
                    item.name
                )));
            }
        }
    }
    let mut from = request.from.files()?;
    let mut to = request.to.files()?;
    let mut items = request.items.clone();
    if same && cut {
        // Only the names change, which works for all but other drives, and
        // what is there already.
        items.retain(|item| {
            let old = join(&request.from_folder, &item.name);
            let new = join(&request.to_folder, &item.name);
            from.rename(&old, &new).is_err()
        });
    }
    let times = from.knows_times() && to.knows_times();
    let (mut there, mut same_files) = (There::default(), 0);
    let (all, left_out) = collect(from.as_mut(), &request.from_folder, &items, shared)?;
    for item in &all {
        if shared.cancel.load(Ordering::Relaxed) {
            return Err(cancelled());
        }
        lock(&shared.now).clone_from(&item.path);
        let old = join(&request.from_folder, &item.path);
        let new = join(&request.to_folder, &item.path);
        let named = |error: io::Error| {
            if error.kind() == io::ErrorKind::Interrupted {
                error
            } else {
                io::Error::new(error.kind(), format!("{}: {error}", item.path))
            }
        };
        if item.entry.folder {
            // It may be there already.
            if let Err(error) = to.make_folder(&new)
                && !to.look(&new).is_ok_and(|there| there.folder)
            {
                return Err(named(error));
            }
        } else {
            if request.only_new && there.has(to.as_mut(), &new, &item.entry, times) {
                same_files += 1;
                shared.all.fetch_sub(item.entry.size, Ordering::Relaxed);
                continue;
            }
            let done = shared.done.load(Ordering::Relaxed);
            let mut tries = 0;
            loop {
                match copy_file(from, to.as_mut(), &old, &new, &item.entry, shared) {
                    Ok(files) => {
                        from = files;
                        break;
                    }
                    Err(error) if is_lost(&error) && tries < TRIES => {
                        shared.done.store(done, Ordering::Relaxed);
                        (from, to) = open_again(request, &mut tries).map_err(named)?;
                    }
                    Err(error) => return Err(named(error)),
                }
            }
        }
    }
    if cut {
        if left_out > 0 {
            return Err(io::Error::other(
                "Copied, but nothing was removed, because links to folders were left out.",
            ));
        }
        for item in &items {
            let path = join(&request.from_folder, &item.name);
            let going = &mut |_: &str| !shared.cancel.load(Ordering::Relaxed);
            crate::files::remove_all(from.as_mut(), &path, item, going)?;
        }
    }
    let same = match same_files {
        0 => String::new(),
        1 => ". One file was the same already.".to_owned(),
        n => format!(". {n} files were the same already."),
    };
    Ok(match left_out {
        0 => format!("Done{same}"),
        1 => "Done, without a link to a folder".to_owned(),
        n => format!("Done, without {n} links to folders"),
    })
}

/// Packs on one thread and writes on this one.
fn pack(request: &Request, format: Format, shared: &Arc<Shared>) -> io::Result<String> {
    let mut to = request.to.files()?;
    let name = archive_name(&request.items, &request.from_folder, format);
    let (sender, receiver) = sync_channel(16);
    let (link, folder) = (Arc::clone(&request.from), request.from_folder.clone());
    let (items, counted) = (request.items.clone(), Arc::clone(shared));
    let packing = thread::spawn(move || {
        let mut pipe = PipeWriter {
            sender,
            shared: Arc::clone(&counted),
            since: Instant::now(),
            sent: 0,
        };
        let mut going = |now: &str| {
            if !now.is_empty() {
                now.clone_into(&mut lock(&counted.now));
            }
            !counted.cancel.load(Ordering::Relaxed)
        };
        let result = archive::pack(&link, &folder, &items, format, &mut pipe, &mut going);
        if let Err(error) = &result {
            let _ = pipe
                .sender
                .send(Err(io::Error::new(error.kind(), error.to_string())));
        }
        result
    });
    let mut pipe = PipeReader {
        receiver,
        rest: Vec::new(),
        at: 0,
    };
    let path = join(&request.to_folder, &name);
    let written = write_safely(to.as_mut(), &path, archive::UNKNOWN, None, &mut pipe);
    drop(pipe);
    let packed = packing
        .join()
        .map_err(|_| io::Error::other("The files could not be packed."))?;
    match packed {
        Err(error) if error.kind() != io::ErrorKind::BrokenPipe => Err(error),
        _ => written.map(|()| format!("Done: {name}")),
    }
}

/// Reads on one thread and writes on this one. Returns `from`.
fn copy_file(
    mut from: Box<dyn Files>,
    to: &mut dyn Files,
    old: &str,
    new: &str,
    entry: &Entry,
    shared: &Arc<Shared>,
) -> io::Result<Box<dyn Files>> {
    let (sender, receiver) = sync_channel(16);
    let (path, size, counted) = (old.to_owned(), entry.size, Arc::clone(shared));
    let reading = thread::spawn(move || {
        let mut pipe = PipeWriter {
            sender,
            shared: counted,
            since: Instant::now(),
            sent: 0,
        };
        let result = from.read(&path, size, &mut pipe);
        // Tells the other side that this was not the end of the file.
        if let Err(error) = &result {
            let _ = pipe
                .sender
                .send(Err(io::Error::new(error.kind(), error.to_string())));
        }
        (from, result)
    });
    let mut pipe = PipeReader {
        receiver,
        rest: Vec::new(),
        at: 0,
    };
    let written = write_safely(to, new, size, entry.mode, &mut pipe);
    // The reading stops when nobody takes its data.
    drop(pipe);
    let (from, read) = reading
        .join()
        .map_err(|_| io::Error::other("The file could not be read."))?;
    match (written, read) {
        (Ok(()), _) => Ok(from),
        (Err(_), Err(error)) if error.kind() != io::ErrorKind::BrokenPipe => Err(error),
        (Err(error), _) => Err(error),
    }
}

struct PipeWriter {
    sender: SyncSender<io::Result<Vec<u8>>>,
    shared: Arc<Shared>,
    since: Instant,
    sent: u64,
}

impl PipeWriter {
    /// Waits as long as it takes to stay below the limit.
    fn slow_down(&mut self, length: usize) {
        self.sent += length as u64;
        let limit = LIMIT.load(Ordering::Relaxed) * 1024;
        if limit == 0 {
            // A later limit does not count what was sent before.
            (self.since, self.sent) = (Instant::now(), 0);
            return;
        }
        let until = self.since + Duration::from_secs_f64(self.sent as f64 / limit as f64);
        while Instant::now() < until && !self.shared.cancel.load(Ordering::Relaxed) {
            let left = until.saturating_duration_since(Instant::now());
            thread::sleep(left.min(Duration::from_millis(100)));
        }
    }
}

impl Write for PipeWriter {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        if self.shared.cancel.load(Ordering::Relaxed) {
            return Err(cancelled());
        }
        let sent = self.sender.send(Ok(data.to_vec()));
        sent.map_err(|_| io::ErrorKind::BrokenPipe)?;
        self.shared
            .done
            .fetch_add(data.len() as u64, Ordering::Relaxed);
        self.slow_down(data.len());
        Ok(data.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

struct PipeReader {
    receiver: Receiver<io::Result<Vec<u8>>>,
    rest: Vec<u8>,
    at: usize,
}

impl Read for PipeReader {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        while self.at == self.rest.len() {
            match self.receiver.recv() {
                Ok(data) => (self.rest, self.at) = (data?, 0),
                Err(_) => return Ok(0),
            }
        }
        let length = buffer.len().min(self.rest.len() - self.at);
        buffer[..length].copy_from_slice(&self.rest[self.at..self.at + length]);
        self.at += length;
        Ok(length)
    }
}

/// Reads a whole file, up to `most` bytes.
pub fn read_file(files: &mut dyn Files, path: &str, most: u64) -> io::Result<(Entry, Vec<u8>)> {
    let entry = files.look(path)?;
    if entry.folder {
        return Err(io::Error::other("This is a folder."));
    }
    if entry.size > most {
        return Err(io::Error::other(format!(
            "The file is too large for the editor, which takes up to {} MB.",
            most / 1_048_576
        )));
    }
    struct Limited(Vec<u8>, u64);
    impl Write for Limited {
        fn write(&mut self, data: &[u8]) -> io::Result<usize> {
            // Some files, as in `/proc`, are longer than they say.
            if self.0.len() as u64 + data.len() as u64 > self.1 {
                return Err(io::Error::other("The file is too large for the editor."));
            }
            self.0.extend_from_slice(data);
            Ok(data.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    let mut bytes = Limited(Vec::new(), most);
    files.read(path, entry.size, &mut bytes)?;
    Ok((entry, bytes.0))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::files::Local;
    use crate::files::tests::empty_folder;
    use std::fs;
    use std::time::Duration;

    fn transfer(from: &str, to: &str, cut: bool) -> Result<String, String> {
        let link = Link::local(Arc::new(|_| None));
        let transfer = Transfer::start(
            Request {
                items: Local.list(from).unwrap(),
                from_folder: from.to_owned(),
                to_folder: to.to_owned(),
                from: Arc::clone(&link),
                to: link,
                how: if cut { How::Move } else { How::Copy },
                only_new: false,
            },
            || {},
        );
        loop {
            if let Some(result) = transfer.result() {
                return result;
            }
            thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn copies_and_moves_folders() {
        let at = empty_folder("transfer");
        let (a, b) = (join(&at, "a"), join(&at, "b"));
        fs::create_dir_all(join(&a, "x/y")).unwrap();
        fs::create_dir(&b).unwrap();
        fs::write(join(&a, "x/y/big"), vec![7; 3_000_000]).unwrap();
        fs::write(join(&a, "x/empty"), "").unwrap();
        assert_eq!(transfer(&a, &b, false).unwrap(), "Done");
        assert_eq!(fs::read(join(&b, "x/y/big")).unwrap(), vec![7; 3_000_000]);
        assert!(fs::exists(join(&a, "x/empty")).unwrap());
        // Again, over what is there now, and without the originals.
        fs::write(join(&a, "x/empty"), "new").unwrap();
        assert_eq!(transfer(&a, &b, true).unwrap(), "Done");
        assert_eq!(fs::read_to_string(join(&b, "x/empty")).unwrap(), "new");
        assert_eq!(Local.list(&a).unwrap(), []);
        assert_eq!(Local.list(&join(&b, "x")).unwrap().len(), 2);
        assert!(transfer(&b, &b, false).unwrap_err().contains("already"));
        let inside = join(&b, "x/y");
        assert!(transfer(&b, &inside, true).unwrap_err().contains("itself"));
        assert!(fs::exists(join(&b, "x/y/big")).unwrap());
        fs::remove_dir_all(&at).unwrap();
    }
}
