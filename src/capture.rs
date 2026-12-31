//! Watches the packets of a network: with `tcpdump` on Linux and macOS, also
//! over SSH, and with `pktmon` on Windows. Both belong to the system, so the
//! app needs no driver.

use crate::decode::{self, Seen};
use crate::files::quoted;
use crate::link::{Link, lock};
use crate::profile::Kind;
use crate::wsl::quiet;
use crate::{root, ssh};
use base64::Engine;
use std::collections::VecDeque;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use std::{env, fs, process, thread};

#[derive(Clone, Debug, PartialEq)]
pub struct Packet {
    /// In nanoseconds, since 1970.
    pub time: u64,
    /// See `decode::link`.
    pub kind: u32,
    /// Of the whole packet, of which `data` can be only the start.
    pub size: u32,
    pub data: Vec<u8>,
}

/// Larger ones are a sign of a damaged file.
const LARGEST: usize = 16 * 1024 * 1024;

fn damaged() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "This is not a file with packets, or it is damaged.",
    )
}

/// Reads capture files, both the older and the newer kind, as they come.
#[derive(Default)]
pub struct Reader {
    kept: Vec<u8>,
    format: Option<Format>,
}

enum Format {
    /// For all packets: the byte order, nanoseconds in each unit, and the kind.
    Old(bool, u64, u32),
    /// The byte order, and for each card the kind and the units in a second.
    New(bool, Vec<(u32, u64)>),
}

fn number(big: bool, data: &[u8], at: usize) -> io::Result<u32> {
    let bytes = data.get(at..).and_then(|rest| rest.first_chunk::<4>());
    let bytes = *bytes.ok_or_else(damaged)?;
    Ok(if big {
        u32::from_be_bytes(bytes)
    } else {
        u32::from_le_bytes(bytes)
    })
}

fn short(big: bool, data: &[u8], at: usize) -> io::Result<u16> {
    let bytes = data.get(at..).and_then(|rest| rest.first_chunk::<2>());
    let bytes = *bytes.ok_or_else(damaged)?;
    Ok(if big {
        u16::from_be_bytes(bytes)
    } else {
        u16::from_le_bytes(bytes)
    })
}

impl Reader {
    /// Takes the next bytes, and returns the packets that are complete.
    pub fn feed(&mut self, data: &[u8]) -> io::Result<Vec<Packet>> {
        self.kept.extend_from_slice(data);
        let mut packets = Vec::new();
        let mut used = 0;
        while let Some(size) = self.next(used, &mut packets)? {
            used += size;
        }
        self.kept.drain(..used);
        Ok(packets)
    }

    /// Whether something is missing at the end.
    pub fn is_cut(&self) -> bool {
        self.format.is_none() || !self.kept.is_empty()
    }

    /// Reads one part. Returns its size, or None if it is not all there yet.
    fn next(&mut self, from: usize, packets: &mut Vec<Packet>) -> io::Result<Option<usize>> {
        let data = &self.kept[from..];
        match &mut self.format {
            None => {
                if data.len() < 24 {
                    return Ok(None);
                }
                if data[..4] == [0x0a, 0x0d, 0x0d, 0x0a] {
                    self.format = Some(Format::New(false, Vec::new()));
                    return Ok(Some(0));
                }
                let big = data[0] == 0xa1;
                let unit = match number(big, data, 0)? {
                    0xa1b2_c3d4 => 1000,
                    0xa1b2_3c4d => 1,
                    _ => return Err(damaged()),
                };
                // The upper bits can have other things.
                let kind = number(big, data, 20)? & 0xffff;
                self.format = Some(Format::Old(big, unit, kind));
                Ok(Some(24))
            }
            Some(Format::Old(big, unit, kind)) => {
                if data.len() < 16 {
                    return Ok(None);
                }
                let there = number(*big, data, 8)? as usize;
                if there > LARGEST {
                    return Err(damaged());
                }
                let Some(bytes) = data.get(16..16 + there) else {
                    return Ok(None);
                };
                let seconds = u64::from(number(*big, data, 0)?);
                let parts = u64::from(number(*big, data, 4)?);
                packets.push(Packet {
                    time: seconds * 1_000_000_000 + parts * *unit,
                    kind: *kind,
                    size: number(*big, data, 12)?,
                    data: bytes.to_vec(),
                });
                Ok(Some(16 + there))
            }
            Some(Format::New(big, cards)) => {
                if data.len() < 12 {
                    return Ok(None);
                }
                let is_start = data[..4] == [0x0a, 0x0d, 0x0d, 0x0a];
                if is_start {
                    *big = match number(true, data, 8)? {
                        0x1a2b_3c4d => true,
                        0x4d3c_2b1a => false,
                        _ => return Err(damaged()),
                    };
                    cards.clear();
                }
                let size = number(*big, data, 4)? as usize;
                if !(12..=LARGEST).contains(&size) || !size.is_multiple_of(4) {
                    return Err(damaged());
                }
                let Some(block) = data.get(8..size) else {
                    return Ok(None);
                };
                let block = &block[..block.len() - 4];
                match number(*big, data, 0)? {
                    1 => {
                        let kind = u32::from(short(*big, block, 0)?);
                        cards.push((kind, units(*big, block)?));
                    }
                    6 => {
                        let card = number(*big, block, 0)? as usize;
                        let (kind, units) = *cards.get(card).ok_or_else(damaged)?;
                        let high = u128::from(number(*big, block, 4)?) << 32;
                        let time = high | u128::from(number(*big, block, 8)?);
                        let there = number(*big, block, 12)? as usize;
                        let time = time * 1_000_000_000 / u128::from(units);
                        packets.push(Packet {
                            time: u64::try_from(time).unwrap_or_default(),
                            kind,
                            size: number(*big, block, 16)?,
                            data: block.get(20..20 + there).ok_or_else(damaged)?.to_vec(),
                        });
                    }
                    // Names, statistics, and notes.
                    _ => {}
                }
                Ok(Some(size))
            }
        }
    }
}

/// How many parts a second has in the times of a card.
fn units(big: bool, block: &[u8]) -> io::Result<u64> {
    let mut at = 8;
    while at + 4 <= block.len() {
        let (name, size) = (short(big, block, at)?, short(big, block, at + 2)?);
        if name == 9 {
            let value = *block.get(at + 4).ok_or_else(damaged)?;
            let (base, power) = if value & 0x80 == 0 {
                (10_u64, value)
            } else {
                (2, value & 0x7f)
            };
            return base.checked_pow(power.into()).ok_or_else(damaged);
        }
        at += 4 + usize::from(size).next_multiple_of(4);
    }
    Ok(1_000_000)
}

/// Writes a file that Wireshark can open. It is of the newer kind, because
/// only that can have packets from different kinds of cards.
pub fn write<'a>(packets: impl Iterator<Item = &'a Packet>) -> Vec<u8> {
    fn block(out: &mut Vec<u8>, kind: u32, parts: &[&[u8]]) {
        let inner: usize = parts.iter().map(|part| part.len()).sum();
        let size = (inner.next_multiple_of(4) + 12) as u32;
        out.extend(kind.to_le_bytes());
        out.extend(size.to_le_bytes());
        for part in parts {
            out.extend_from_slice(part);
        }
        out.resize(out.len() + inner.next_multiple_of(4) - inner, 0);
        out.extend(size.to_le_bytes());
    }
    let mut out = Vec::new();
    let start: [u8; 8] = [0x4d, 0x3c, 0x2b, 0x1a, 1, 0, 0, 0];
    block(&mut out, 0x0a0d_0d0a, &[&start, &[0xff; 8]]);
    let mut kinds = Vec::new();
    for packet in packets {
        let known = kinds.iter().position(|kind| *kind == packet.kind);
        let card = known.unwrap_or_else(|| {
            kinds.push(packet.kind);
            let kind = (packet.kind as u16).to_le_bytes();
            // No limit for the size, and the times are in nanoseconds.
            let options: [u8; 18] = [0, 0, 0, 0, 0, 0, 9, 0, 1, 0, 9, 0, 0, 0, 0, 0, 0, 0];
            block(&mut out, 1, &[&kind, &options]);
            kinds.len() - 1
        });
        let numbers = [
            card as u32,
            (packet.time >> 32) as u32,
            packet.time as u32,
            packet.data.len() as u32,
            packet.size,
        ];
        let head = numbers.map(u32::to_le_bytes).concat();
        block(&mut out, 6, &[&head, &packet.data]);
    }
    out
}

pub struct Entry {
    pub packet: Packet,
    /// Without the layers, which are read again when they are shown.
    pub seen: Seen,
}

/// The packets that were seen, the newest last.
#[derive(Default)]
pub struct Store {
    pub entries: VecDeque<Entry>,
    /// The number of the first entry, counted from the start.
    pub first: u64,
    bytes: usize,
}

impl Store {
    pub fn add(&mut self, entries: Vec<Entry>) {
        const MOST: usize = 200_000;
        const MOST_BYTES: usize = 200 * 1024 * 1024;
        for entry in entries {
            self.bytes += entry.packet.data.len();
            self.entries.push_back(entry);
        }
        while self.entries.len() > MOST || self.bytes > MOST_BYTES {
            let Some(old) = self.entries.pop_front() else {
                break;
            };
            self.bytes -= old.packet.data.len();
            self.first += 1;
        }
    }

    pub fn clear(&mut self) {
        self.first += self.entries.len() as u64;
        self.entries.clear();
        self.bytes = 0;
    }

    pub fn get(&self, number: u64) -> Option<&Entry> {
        let index = number.checked_sub(self.first)?;
        self.entries.get(usize::try_from(index).ok()?)
    }
}

pub fn understand(packets: Vec<Packet>) -> Vec<Entry> {
    let entries = packets.into_iter().map(|packet| {
        let mut seen = decode::read(packet.kind, &packet.data);
        seen.layers = Vec::new();
        Entry { packet, seen }
    });
    entries.collect()
}

/// Reads a whole file.
pub fn open(path: &Path) -> io::Result<Vec<Entry>> {
    let mut file = fs::File::open(path)?;
    let mut reader = Reader::default();
    let mut store = Store::default();
    let mut buffer = vec![0; 1024 * 1024];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        store.add(understand(reader.feed(&buffer[..read])?));
    }
    // A file that is only cut off still has the packets before that.
    if reader.is_cut() && store.entries.is_empty() {
        return Err(damaged());
    }
    Ok(store.entries.into())
}

/// How packets can be watched on a computer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Way {
    Tcpdump,
    /// Shows them only after it was stopped.
    Pktmon,
}

impl Way {
    pub fn of(link: &Link) -> Option<Self> {
        if link.has_shell() || link.profile.kind == Kind::Local && cfg!(unix) {
            Some(Self::Tcpdump)
        } else if link.profile.kind == Kind::Local && cfg!(windows) {
            Some(Self::Pktmon)
        } else {
            None
        }
    }
}

/// `tcpdump` is often not in the path of usual users.
const PLACES: &str = "PATH=$PATH:/usr/sbin:/sbin:/usr/local/sbin; export PATH\n";

const LOOK: &str = r#"
echo "$SSH_CONNECTION"
if ! command -v tcpdump >/dev/null; then
  echo 'tcpdump is not installed there. Install the package tcpdump first.' >&2; exit 1
fi
if [ -d /sys/class/net ]; then echo any; ls /sys/class/net
else ifconfig -l | tr ' ' '\n'; fi"#;

/// The network cards, and what leaves out our own connection.
#[derive(Debug, Default, PartialEq)]
pub struct Found {
    pub cards: Vec<String>,
    own: String,
}

/// Looks for network cards. Needs no rights.
pub fn look(link: &Link) -> io::Result<Found> {
    let output = link.sh(&format!("{PLACES}{LOOK}"), b"")?.worked()?;
    Ok(read_found(&String::from_utf8_lossy(&output)))
}

fn read_found(text: &str) -> Found {
    let mut lines = text.lines();
    let mut own = lines.next().unwrap_or_default().split(' ');
    let own = match (own.next(), own.next()) {
        // Without the network card behind an address such as `fe80::1%eth0`.
        (Some(host), Some(port)) => {
            let host = host.split('%').next().unwrap_or_default();
            let host = host.trim_start_matches("::ffff:");
            format!("not (host {host} and tcp port {port})")
        }
        _ => String::new(),
    };
    let cards = lines.map(str::trim).filter(|card| !card.is_empty());
    let mut cards: Vec<_> = cards.map(str::to_owned).collect();
    // The usual one of a Mac first.
    if let Some(at) = cards.iter().position(|card| card == "en0") {
        cards.swap(0, at);
    }
    Found { cards, own }
}

/// Ends `tcpdump` when the input ends, which also happens when the
/// connection is lost.
fn script(card: &str, filter: &str, own: &str) -> String {
    let filter = filter.trim();
    // Each packet that is sent to us would be another packet to send.
    let filter = match (filter, own) {
        ("", own) => own.to_owned(),
        (filter, "") => format!("({filter})"),
        (filter, own) => format!("({filter}) and {own}"),
    };
    let filter = if filter.is_empty() {
        filter
    } else {
        quoted(&filter)
    };
    format!(
        "{PLACES}exec 3<&0\n\
         tcpdump -i {} -n -U -s 0 -w - {filter} </dev/null 3<&- &\n\
         pid=$!\n\
         {{ cat <&3; kill $pid; }} >/dev/null 2>&1 &\n\
         watch=$!\n\
         exec 3<&-\n\
         wait $pid\n\
         status=$?\n\
         kill $watch 2>/dev/null\n\
         exit $status",
        quoted(card)
    )
}

/// What `tcpdump` says that is worth to be shown.
fn message(errors: &[u8]) -> Option<String> {
    let text = String::from_utf8_lossy(errors);
    let lines = text.lines().map(str::trim).filter(|line| {
        let usual = line.contains("listening on") || line.contains("data link type");
        let count = line.contains("packets ") || line.contains("packet ");
        !line.is_empty() && !usual && !count
    });
    let lines: Vec<_> = lines
        .map(|line| line.trim_start_matches("tcpdump: "))
        .collect();
    (!lines.is_empty()).then(|| lines.join("\n"))
}

/// How many packets were too many to be read.
fn missed(errors: &[u8]) -> Option<u64> {
    let text = String::from_utf8_lossy(errors);
    let line = text.lines().find(|line| line.contains("dropped by kernel"))?;
    let count: u64 = line.split_whitespace().next()?.parse().ok()?;
    (count > 0).then_some(count)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Starting,
    Running,
    /// It was stopped, and the rest is being read.
    Ending,
    Ended,
}

struct Shared {
    store: Arc<Mutex<Store>>,
    state: Mutex<State>,
    result: Mutex<Option<String>>,
    stop: AtomicBool,
    changed: Box<dyn Fn() + Send + Sync>,
}

impl Shared {
    fn set(&self, state: State) {
        *lock(&self.state) = state;
        (self.changed)();
    }

    fn going(&self) -> bool {
        !self.stop.load(Ordering::Relaxed)
    }

    fn add(&self, packets: Vec<Packet>) {
        if !packets.is_empty() {
            let entries = understand(packets);
            lock(&self.store).add(entries);
            (self.changed)();
        }
    }
}

/// Watches packets until it is stopped or dropped.
pub struct Capture {
    shared: Arc<Shared>,
}

impl Capture {
    /// `changed` is called when there is something new to show.
    pub fn start(
        link: Arc<Link>,
        card: String,
        filter: String,
        store: Arc<Mutex<Store>>,
        changed: impl Fn() + Send + Sync + 'static,
    ) -> Self {
        let shared = Arc::new(Shared {
            store,
            state: Mutex::new(State::Starting),
            result: Mutex::default(),
            stop: AtomicBool::new(false),
            changed: Box::new(changed),
        });
        let own = Arc::clone(&shared);
        thread::spawn(move || {
            let result = match Way::of(&link) {
                Some(Way::Tcpdump) => tcpdump(&link, &card, &filter, &own),
                Some(Way::Pktmon) => pktmon(&own),
                None => Err(io::Error::other("Packets can't be watched there.")),
            };
            *lock(&own.result) = result.unwrap_or_else(|error| Some(error.to_string()));
            own.set(State::Ended);
        });
        Self { shared }
    }

    pub fn state(&self) -> State {
        *lock(&self.shared.state)
    }

    pub fn stop(&self) {
        self.shared.stop.store(true, Ordering::Relaxed);
        let mut state = lock(&self.shared.state);
        if *state != State::Ended {
            *state = State::Ending;
        }
    }

    /// What there is to say after it has ended.
    pub fn message(&self) -> Option<String> {
        lock(&self.shared.result).clone()
    }
}

impl Drop for Capture {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::Relaxed);
    }
}

fn tcpdump(link: &Link, card: &str, filter: &str, shared: &Shared) -> io::Result<Option<String>> {
    // Asked again, because the connection can be another one now.
    let found = look(link)?;
    let mut reader = Reader::default();
    let mut running = false;
    let done: ssh::Done = root::follow(
        link,
        &script(card, filter, &found.own),
        &|| shared.going(),
        &mut |data| {
            let packets = reader.feed(data)?;
            // The first bytes come when it has begun.
            if !running && shared.going() {
                running = true;
                shared.set(State::Running);
            }
            shared.add(packets);
            Ok(())
        },
    )?;
    let failed = done.status != Some(0) && shared.going();
    if failed {
        let text = message(&done.errors);
        return Ok(Some(text.unwrap_or_else(|| "tcpdump has ended.".to_owned())));
    }
    Ok(missed(&done.errors).map(|count| {
        format!("{count} packets are missing, because there were too many. A filter helps.")
    }))
}

/// Runs as administrator. It is given on the command line and not in a file,
/// which others could change before. Has no double quotes, because it is
/// inside of some.
const PKTMON: &str = r"
$d='{folder}'; $p=[Environment]::SystemDirectory+'\PktMon.exe';
try {
$s=(& $p start --capture --comp nics --pkt-size 0 --file-size 256 --file-name ($d+'\p.etl') | Out-String);
if ($LASTEXITCODE) { throw $s };
Set-Content ($d+'\started') 1;
while (!(Test-Path ($d+'\stop')) -and (Get-Process -Id {app} -ErrorAction 0)) { Start-Sleep -Milliseconds 200 };
$s=(& $p stop | Out-String);
$s=(& $p etl2pcap ($d+'\p.etl') --out ($d+'\p.pcapng') | Out-String);
if (!(Test-Path ($d+'\p.pcapng'))) { throw $s }
} catch { Set-Content ($d+'\problem') ([string]$_) -Encoding UTF8 };
if (!(Get-Process -Id {app} -ErrorAction 0)) { Remove-Item -Recurse -Force $d }";

/// The script that asks Windows for the rights and waits for the other one.
fn ask_windows(folder: &str, app: u32) -> String {
    let inner = PKTMON
        .replace("{folder}", &folder.replace('\'', "''"))
        .replace("{app}", &app.to_string())
        .replace('\n', " ");
    let outer = format!(
        "try {{ Start-Process ($PSHOME+'\\powershell.exe') -Verb RunAs -WindowStyle Hidden -Wait \
         -ArgumentList '-NoProfile -NonInteractive -Command \"{}\"' }} catch {{ exit 1 }}",
        inner.trim().replace('\'', "''")
    );
    let wide: Vec<u8> = outer.encode_utf16().flat_map(u16::to_le_bytes).collect();
    base64::engine::general_purpose::STANDARD.encode(wide)
}

fn pktmon(shared: &Shared) -> io::Result<Option<String>> {
    // It is deleted at the end, with the packets in it.
    let folder = tempfile::Builder::new().prefix("shell-tool-").tempdir()?;
    let at = |name: &str| folder.path().join(name);
    let script = ask_windows(&folder.path().to_string_lossy(), process::id());
    let windows = env::var_os("SystemRoot").map_or_else(|| "C:\\Windows".into(), PathBuf::from);
    let program = windows.join("System32\\WindowsPowerShell\\v1.0\\powershell.exe");
    let mut child = quiet(&program.to_string_lossy())
        .args(["-NoProfile", "-NonInteractive", "-EncodedCommand", script.as_str()])
        .stdout(process::Stdio::null())
        .stderr(process::Stdio::null())
        .spawn()?;
    let (mut running, mut told) = (false, false);
    while child.try_wait()?.is_none() {
        if !told && !shared.going() {
            fs::write(at("stop"), "")?;
            told = true;
        }
        if !running && !told && at("started").exists() {
            running = true;
            shared.set(State::Running);
        }
        thread::sleep(Duration::from_millis(100));
    }
    if let Ok(problem) = fs::read_to_string(at("problem")) {
        let problem = problem.trim_start_matches('\u{feff}').trim();
        return Err(io::Error::other(problem.to_owned()));
    }
    let file = at("p.pcapng");
    if !file.exists() {
        return Err(io::Error::other(
            "Windows gave no rights. Packets can only be watched as administrator.",
        ));
    }
    lock(&shared.store).add(open(&file)?);
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::decode::link;
    use crate::decode::tests::pack;

    fn packets() -> Vec<Packet> {
        let packet = |time, kind, data: Vec<u8>| Packet {
            time,
            kind,
            size: data.len() as u32 + 3,
            data,
        };
        let first = pack(false, (5000, 9), b"abc");
        vec![
            packet(1_700_000_000_123_456_789, link::ETHERNET, first.clone()),
            packet(1_700_000_001_000_000_001, link::RAW, first[14..].to_vec()),
            packet(1_700_000_002_000_000_000, link::ETHERNET, vec![1]),
        ]
    }

    #[test]
    fn reads_what_it_writes() {
        let packets = packets();
        let file = write(packets.iter());
        // In any pieces.
        for size in [1, 7, 100, file.len()] {
            let mut reader = Reader::default();
            let pieces = file.chunks(size);
            let read: Vec<_> = pieces
                .flat_map(|piece| reader.feed(piece).unwrap())
                .collect();
            assert_eq!(read, packets);
            assert!(!reader.is_cut());
        }
        let mut reader = Reader::default();
        assert_eq!(reader.feed(&file[..file.len() - 1]).unwrap().len(), 2);
        assert!(reader.is_cut());

        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("a.pcapng");
        fs::write(&path, &file).unwrap();
        let entries = open(&path).unwrap();
        assert_eq!(entries.len(), 3);
        assert_eq!(entries[1].seen.to, "10.0.0.1:9");
        fs::write(&path, "no packets, only some text in a file").unwrap();
        assert!(open(&path).is_err());
    }

    #[test]
    fn reads_older_files() {
        for (big, magic, unit) in [
            (false, 0xa1b2_c3d4_u32, 1000),
            (true, 0xa1b2_c3d4, 1000),
            (true, 0xa1b2_3c4d, 1),
        ] {
            let number = |number: u32| {
                if big {
                    number.to_be_bytes()
                } else {
                    number.to_le_bytes()
                }
            };
            let numbers = [magic, 0, 0, 0, 65535, 1, 5, 7, 2, 60];
            let mut file = numbers.map(number).concat();
            file.extend(b"ab");
            let read = Reader::default().feed(&file).unwrap();
            let expected = Packet {
                time: 5_000_000_000 + 7 * unit,
                kind: 1,
                size: 60,
                data: b"ab".to_vec(),
            };
            assert_eq!(read, [expected]);
        }
    }

    #[test]
    fn survives_damaged_files() {
        let file = write(packets().iter());
        for at in 0..file.len() {
            for value in [0, 1, 0x7f, 0xff] {
                let mut file = file.clone();
                file[at] = value;
                let _ = Reader::default().feed(&file);
            }
        }
    }

    #[test]
    fn keeps_the_numbers_of_packets() {
        let mut store = Store::default();
        store.add(understand(packets()));
        store.clear();
        store.add(understand(packets()));
        assert_eq!(store.first, 3);
        assert!(store.get(2).is_none() && store.get(6).is_none());
        assert_eq!(store.get(5).unwrap().packet.data, [1]);
    }

    #[test]
    fn leaves_out_its_own_connection() {
        let found = read_found("::ffff:10.0.0.5 50000 10.0.0.1 22\nany\neth0\n");
        assert_eq!(found.cards, ["any", "eth0"]);
        assert_eq!(found.own, "not (host 10.0.0.5 and tcp port 50000)");
        assert_eq!(read_found("\nlo0\nen0\n").cards, ["en0", "lo0"]);
        assert_eq!(read_found("\nlo0\n").own, "");
        let both = script("any", "port 53", &found.own);
        assert!(both.contains("'(port 53) and not (host 10.0.0.5 and tcp port 50000)' <"));
        assert!(script("any", "", "").contains("-w -  <"));
        assert!(script("a b", "x; y", "").contains("-i 'a b'"));
    }

    #[test]
    fn tells_what_went_wrong() {
        let text = b"tcpdump: listening on any, link-type LINUX_SLL2\n\
                     5 packets captured\n9 packets received by filter\n\
                     2 packets dropped by kernel\n";
        assert_eq!(message(text), None);
        assert_eq!(missed(text), Some(2));
        let text = b"tcpdump: can't parse filter expression: syntax error\n";
        assert_eq!(
            message(text).as_deref(),
            Some("can't parse filter expression: syntax error")
        );
    }

    #[test]
    fn fits_on_the_command_line_of_windows() {
        let folder = r"C:\Users\Some O'Name\AppData\Local\Temp\shell-tool-abcdef";
        let script = PKTMON.replace("{folder}", folder);
        assert!(script.len() < 1800 && !script.contains('"'));
        let all = base64::engine::general_purpose::STANDARD
            .decode(ask_windows(folder, 1))
            .unwrap();
        let (all, _) = all.as_chunks::<2>();
        let all: Vec<_> = all.iter().map(|pair| u16::from_le_bytes(*pair)).collect();
        let all = String::from_utf16(&all).unwrap();
        // Quoted once for each of the two scripts.
        assert!(all.contains("Some O''''Name") && !all.contains("{app}"));
    }
}
