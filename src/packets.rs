//! Sends data over TCP and UDP, and shows what comes back.

use crate::link::lock;
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::io::{self, Read, Write};
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream, ToSocketAddrs, UdpSocket};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Way {
    #[default]
    Tcp,
    Udp,
    TcpServer,
    UdpServer,
}

impl Way {
    pub const ALL: [Self; 4] = [Self::Tcp, Self::Udp, Self::TcpServer, Self::UdpServer];

    pub fn title(self) -> &'static str {
        match self {
            Self::Tcp => "TCP",
            Self::Udp => "UDP",
            Self::TcpServer => "Listen on TCP",
            Self::UdpServer => "Listen on UDP",
        }
    }

    pub fn listens(self) -> bool {
        matches!(self, Self::TcpServer | Self::UdpServer)
    }
}

/// Something to send, as it is kept in the settings.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "kebab-case")]
pub struct Packet {
    pub name: String,
    pub way: Way,
    pub host: String,
    pub port: u16,
    /// The port that it is sent from, with UDP. 0 is any.
    pub own_port: u16,
    /// Others in the network can connect, too.
    pub open: bool,
    /// The data is written as hexadecimal numbers.
    pub hex: bool,
    pub data: String,
}

impl Packet {
    pub fn bytes(&self) -> Result<Vec<u8>, String> {
        if self.hex {
            read_hex(&self.data)
        } else {
            read_text(&self.data)
        }
    }
}

/// Name, way, host, port, whether it is hexadecimal, and the data.
pub const EXAMPLES: [(&str, Way, &str, u16, bool, &str); 5] = [
    (
        "Web page (HTTP)",
        Way::Tcp,
        "example.com",
        80,
        false,
        r"GET / HTTP/1.1\r\nHost: example.com\r\nConnection: close\r\n\r\n",
    ),
    (
        "Address of a name (DNS)",
        Way::Udp,
        "1.1.1.1",
        53,
        true,
        "12 34 01 00 00 01 00 00 00 00 00 00\n07 65 78 61 6d 70 6c 65 03 63 6f 6d 00 00 01 00 01",
    ),
    (
        "Time (NTP)",
        Way::Udp,
        "pool.ntp.org",
        123,
        true,
        "1b 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00\n\
         00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00\n\
         00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00",
    ),
    ("Redis", Way::Tcp, "localhost", 6379, false, r"PING\r\n"),
    (
        "Line for a log (syslog)",
        Way::Udp,
        "localhost",
        514,
        false,
        "<14>shell-tool: Hello",
    ),
];

/// Reads text with `\r`, `\n`, `\t`, `\0`, `\\`, and `\x41` in it.
pub fn read_text(text: &str) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    let mut letters = text.chars();
    while let Some(c) = letters.next() {
        if c != '\\' {
            bytes.extend(c.encode_utf8(&mut [0; 4]).bytes());
            continue;
        }
        bytes.push(match letters.next() {
            Some('n') => b'\n',
            Some('r') => b'\r',
            Some('t') => b'\t',
            Some('0') => 0,
            Some('\\') => b'\\',
            Some('x') => {
                let mut digit = || letters.next().and_then(|c| c.to_digit(16));
                match (digit(), digit()) {
                    (Some(high), Some(low)) => (high * 16 + low) as u8,
                    _ => return Err(r"Write two digits after \x, such as \x0A".to_owned()),
                }
            }
            other => {
                let other = other.map(String::from).unwrap_or_default();
                return Err(format!(
                    r"\{other} has no meaning. Write \\ for a backslash."
                ));
            }
        });
    }
    Ok(bytes)
}

/// The text that `read_text` turns into these bytes.
pub fn write_text(bytes: &[u8]) -> String {
    let mut text = String::new();
    for part in bytes.utf8_chunks() {
        for c in part.valid().chars() {
            match c {
                '\n' => text.push_str(r"\n"),
                '\r' => text.push_str(r"\r"),
                '\t' => text.push_str(r"\t"),
                '\0' => text.push_str(r"\0"),
                '\\' => text.push_str(r"\\"),
                c if c.is_control() => {
                    for byte in c.encode_utf8(&mut [0; 4]).bytes() {
                        text.push_str(&format!(r"\x{byte:02x}"));
                    }
                }
                c => text.push(c),
            }
        }
        for byte in part.invalid() {
            text.push_str(&format!(r"\x{byte:02x}"));
        }
    }
    text
}

/// Reads `48 65`, `4865`, `0x48, 0x65`, and `48:65`.
pub fn read_hex(text: &str) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    let between = |c: char| c.is_whitespace() || matches!(c, ':' | '-' | ',' | ';');
    for part in text.split(between).filter(|part| !part.is_empty()) {
        let bare = part.trim_start_matches("0x").trim_start_matches("0X");
        let digits: Option<Vec<u32>> = bare.chars().map(|c| c.to_digit(16)).collect();
        let digits = digits.filter(|digits| digits.len() == 1 || digits.len().is_multiple_of(2));
        let Some(digits) = digits.filter(|digits| !digits.is_empty()) else {
            return Err(format!("{part} is not a number of two digits, such as 0A"));
        };
        for pair in digits.chunks(2) {
            bytes.push(pair.iter().fold(0_u32, |sum, digit| sum * 16 + digit) as u8);
        }
    }
    Ok(bytes)
}

pub fn write_hex(bytes: &[u8]) -> String {
    let lines = bytes.chunks(16).map(|line| {
        let numbers: Vec<_> = line.iter().map(|byte| format!("{byte:02x}")).collect();
        numbers.join(" ")
    });
    lines.collect::<Vec<_>>().join("\n")
}

/// Numbers and letters side by side, with the place of each line.
pub fn dump(bytes: &[u8]) -> String {
    let lines = bytes.chunks(16).enumerate().map(|(index, line)| {
        let letters: String = line
            .iter()
            .map(|byte| match byte {
                0x20..=0x7e => char::from(*byte),
                _ => '.',
            })
            .collect();
        format!("{:06x}  {:<47}  {letters}", index * 16, write_hex(line))
    });
    lines.collect::<Vec<_>>().join("\n")
}

/// What turns on a computer with this address of its network card.
pub fn wake(card: &str) -> Option<Vec<u8>> {
    let card = read_hex(card).ok().filter(|card| card.len() == 6)?;
    Some([vec![0xff; 6], card.repeat(16)].concat())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum What {
    Sent,
    Received,
    Note,
    Error,
}

#[derive(Debug)]
pub struct Entry {
    pub time: String,
    pub what: What,
    /// The other side. For notes, all there is to say.
    pub text: String,
    /// The start of it, if there was very much.
    pub data: Vec<u8>,
    pub size: usize,
}

/// What was sent and received, the newest last.
#[derive(Default)]
pub struct Log {
    pub entries: VecDeque<Entry>,
    /// The number of the first entry, counted from the start.
    pub first: u64,
    /// Packets and bytes.
    pub sent: (u64, u64),
    pub received: (u64, u64),
    kept: usize,
}

impl Log {
    fn add(&mut self, what: What, text: String, data: &[u8]) {
        const MOST: usize = 2000;
        const MOST_BYTES: usize = 8 * 1024 * 1024;
        let count = match what {
            What::Sent => Some(&mut self.sent),
            What::Received => Some(&mut self.received),
            _ => None,
        };
        if let Some(count) = count {
            count.0 += 1;
            count.1 += data.len() as u64;
        }
        let kept = &data[..data.len().min(64 * 1024)];
        self.kept += kept.len();
        self.entries.push_back(Entry {
            time: jiff::ZonedDateTime::now().strftime("%H:%M:%S%.3f").to_string(),
            what,
            text,
            data: kept.to_vec(),
            size: data.len(),
        });
        while self.entries.len() > MOST || self.kept > MOST_BYTES {
            if let Some(old) = self.entries.pop_front() {
                self.kept -= old.data.len();
                self.first += 1;
            }
        }
    }

    pub fn clear(&mut self) {
        self.first += self.entries.len() as u64;
        self.entries.clear();
        self.kept = 0;
        (self.sent, self.received) = ((0, 0), (0, 0));
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Opening,
    Open,
    Ended,
}

enum Order {
    Send(Vec<u8>),
    Repeat(Vec<u8>, Duration),
    Rest,
}

struct Shared {
    log: Arc<Mutex<Log>>,
    state: Mutex<State>,
    /// Sent back to everyone who sends something.
    answer: Mutex<Option<Vec<u8>>>,
    repeats: AtomicBool,
    stop: AtomicBool,
    changed: Box<dyn Fn() + Send + Sync>,
}

impl Shared {
    fn add(&self, what: What, text: impl ToString, data: &[u8]) {
        lock(&self.log).add(what, text.to_string(), data);
        (self.changed)();
    }

    fn stops(&self) -> bool {
        self.stop.load(Ordering::Relaxed)
    }

    fn set_state(&self, state: State) {
        *lock(&self.state) = state;
        (self.changed)();
    }
}

/// A connection, or a port that is listened on. Dropping it closes it.
pub struct Talk {
    orders: Sender<Order>,
    shared: Arc<Shared>,
}

/// Faster than this would be more of an attack than a test.
pub const FASTEST: Duration = Duration::from_millis(10);
const SLOWEST: Duration = Duration::from_secs(24 * 60 * 60);

impl Talk {
    /// `changed` is called when there is something new to show.
    pub fn start(
        packet: &Packet,
        log: Arc<Mutex<Log>>,
        changed: impl Fn() + Send + Sync + 'static,
    ) -> Self {
        let (orders, todo) = channel();
        let shared = Arc::new(Shared {
            log,
            state: Mutex::new(State::Opening),
            answer: Mutex::default(),
            repeats: AtomicBool::new(false),
            stop: AtomicBool::new(false),
            changed: Box::new(changed),
        });
        let (own, packet) = (Arc::clone(&shared), packet.clone());
        thread::spawn(move || {
            match Line::open(&packet, &own) {
                Ok(line) => {
                    own.set_state(State::Open);
                    line.work(&own, &todo);
                }
                Err(error) => own.add(What::Error, error, b""),
            }
            own.stop.store(true, Ordering::Relaxed);
            own.repeats.store(false, Ordering::Relaxed);
            own.set_state(State::Ended);
        });
        Self { orders, shared }
    }

    pub fn state(&self) -> State {
        *lock(&self.shared.state)
    }

    pub fn send(&self, data: Vec<u8>) {
        let _ = self.orders.send(Order::Send(data));
    }

    pub fn repeat(&self, data: Vec<u8>, every: Duration) {
        self.shared.repeats.store(true, Ordering::Relaxed);
        let _ = self.orders.send(Order::Repeat(data, every.clamp(FASTEST, SLOWEST)));
    }

    pub fn rest(&self) {
        let _ = self.orders.send(Order::Rest);
    }

    pub fn repeats(&self) -> bool {
        self.shared.repeats.load(Ordering::Relaxed)
    }

    pub fn answer_with(&self, data: Option<Vec<u8>>) {
        *lock(&self.shared.answer) = data;
    }
}

impl Drop for Talk {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::Relaxed);
    }
}

type Peers = Arc<Mutex<Vec<(SocketAddr, TcpStream)>>>;

enum Line {
    /// With a listener, others can still come.
    Tcp(Option<TcpListener>, Peers),
    /// The address is that of the other side, once it is known.
    Udp(Arc<UdpSocket>, Arc<Mutex<Option<SocketAddr>>>),
}

impl Line {
    fn open(packet: &Packet, shared: &Arc<Shared>) -> io::Result<Self> {
        let (host, port) = (packet.host.trim(), packet.port);
        let own = if packet.open { "0.0.0.0" } else { "127.0.0.1" };
        let place = if packet.open {
            "for everyone who can reach this computer"
        } else {
            "for this computer only"
        };
        match packet.way {
            Way::Tcp => {
                let stream = crate::ftp::connect(host, port)?;
                stream.set_read_timeout(None)?;
                let peers = Peers::default();
                let peer = stream.peer_addr()?;
                shared.add(What::Note, format!("Connected to {peer}"), b"");
                join(stream, peer, &peers, shared, true)?;
                Ok(Self::Tcp(None, peers))
            }
            Way::TcpServer => {
                let listener = TcpListener::bind((own, port))?;
                listener.set_nonblocking(true)?;
                shared.add(What::Note, format!("Listens on {port}, {place}"), b"");
                Ok(Self::Tcp(Some(listener), Peers::default()))
            }
            Way::Udp => {
                let all: Vec<_> = (host, port).to_socket_addrs()?.collect();
                // Nobody tells when the newer kind of address does not work.
                let to = all.iter().find(|to| to.is_ipv4()).or(all.first());
                let to = *to.ok_or_else(|| io::Error::other("The host was not found."))?;
                let any = if to.is_ipv4() { "0.0.0.0" } else { "::" };
                let socket = UdpSocket::bind((any, packet.own_port))?;
                if to.is_ipv4() {
                    // For a whole network, such as to wake a computer.
                    socket.set_broadcast(true)?;
                }
                Self::listen(socket, Some(to), shared)
            }
            Way::UdpServer => {
                let socket = UdpSocket::bind((own, port))?;
                shared.add(What::Note, format!("Listens on {port}, {place}"), b"");
                Self::listen(socket, None, shared)
            }
        }
    }

    fn listen(
        socket: UdpSocket,
        to: Option<SocketAddr>,
        shared: &Arc<Shared>,
    ) -> io::Result<Self> {
        // To see when it should end.
        socket.set_read_timeout(Some(Duration::from_millis(50)))?;
        let fixed = to.is_some();
        let (socket, peer) = (Arc::new(socket), Arc::new(Mutex::new(to)));
        let (own, last, shared) = (Arc::clone(&socket), Arc::clone(&peer), Arc::clone(shared));
        thread::spawn(move || {
            let mut buffer = vec![0; 64 * 1024];
            while !shared.stops() {
                let (read, from) = match own.recv_from(&mut buffer) {
                    Ok(found) => found,
                    Err(error) => {
                        use io::ErrorKind::*;
                        match error.kind() {
                            WouldBlock | TimedOut | Interrupted => {}
                            // How Windows tells that no program has this port.
                            ConnectionReset => {
                                shared.add(What::Error, "Nobody listens on this port.", b"");
                            }
                            _ => {
                                shared.add(What::Error, error, b"");
                                shared.stop.store(true, Ordering::Relaxed);
                            }
                        }
                        continue;
                    }
                };
                shared.add(What::Received, from, &buffer[..read]);
                if !fixed {
                    *lock(&last) = Some(from);
                }
                let answer = lock(&shared.answer).clone();
                if let Some(answer) = answer {
                    match own.send_to(&answer, from) {
                        Ok(_) => shared.add(What::Sent, from, &answer),
                        Err(error) => shared.add(What::Error, error, b""),
                    }
                }
            }
        });
        Ok(Self::Udp(socket, peer))
    }

    /// Does what the user wants until it should end.
    fn work(&self, shared: &Arc<Shared>, orders: &Receiver<Order>) {
        let mut again: Option<(Vec<u8>, Duration, Instant)> = None;
        while !shared.stops() {
            if let Self::Tcp(Some(listener), peers) = self {
                while let Ok((stream, peer)) = listener.accept() {
                    shared.add(What::Note, format!("{peer} has connected"), b"");
                    // On some systems it is like the listener.
                    let joined = stream
                        .set_nonblocking(false)
                        .and_then(|()| join(stream, peer, peers, shared, false));
                    if let Err(error) = joined {
                        shared.add(What::Error, error, b"");
                    }
                }
            }
            let mut wait = Duration::from_millis(50);
            if let Some((data, every, next)) = &mut again {
                let now = Instant::now();
                if now >= *next {
                    // Without catching up on what was too slow.
                    *next = (*next + *every).max(now);
                    if !self.send(shared, data) {
                        again = None;
                        shared.repeats.store(false, Ordering::Relaxed);
                        (shared.changed)();
                        continue;
                    }
                }
                wait = wait.min(next.saturating_duration_since(Instant::now()));
            }
            match orders.recv_timeout(wait) {
                Ok(Order::Send(data)) => {
                    self.send(shared, &data);
                }
                Ok(Order::Repeat(data, every)) => again = Some((data, every, Instant::now())),
                Ok(Order::Rest) => {
                    again = None;
                    shared.repeats.store(false, Ordering::Relaxed);
                    (shared.changed)();
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => break,
            }
        }
        if let Self::Tcp(_, peers) = self {
            for (_, stream) in lock(peers).iter() {
                let _ = stream.shutdown(Shutdown::Both);
            }
        }
    }

    /// Returns whether it worked.
    fn send(&self, shared: &Shared, data: &[u8]) -> bool {
        let nobody = || {
            shared.add(What::Error, "Nobody is there yet to send this to.", b"");
            false
        };
        match self {
            Self::Tcp(_, peers) => {
                // Not held while sending, which can take a while.
                let streams: Vec<_> = lock(peers)
                    .iter()
                    .filter_map(|(peer, stream)| Some((*peer, stream.try_clone().ok()?)))
                    .collect();
                if streams.is_empty() {
                    return nobody();
                }
                let mut fine = true;
                for (peer, mut stream) in streams {
                    match stream.write_all(data) {
                        Ok(()) => shared.add(What::Sent, peer, data),
                        Err(error) => {
                            shared.add(What::Error, format!("{peer}: {error}"), b"");
                            fine = false;
                        }
                    }
                }
                fine
            }
            Self::Udp(socket, peer) => {
                let Some(peer) = *lock(peer) else {
                    return nobody();
                };
                match socket.send_to(data, peer) {
                    Ok(_) => {
                        shared.add(What::Sent, peer, data);
                        true
                    }
                    Err(error) => {
                        shared.add(What::Error, error, b"");
                        false
                    }
                }
            }
        }
    }
}

/// Reads from a connection until it ends. If it is the `only` one, everything
/// ends with it.
fn join(
    stream: TcpStream,
    peer: SocketAddr,
    peers: &Peers,
    shared: &Arc<Shared>,
    only: bool,
) -> io::Result<()> {
    // So that each one is sent at once.
    stream.set_nodelay(true)?;
    stream.set_write_timeout(Some(Duration::from_secs(20)))?;
    lock(peers).push((peer, stream.try_clone()?));
    let (mut stream, peers, shared) = (stream, Arc::clone(peers), Arc::clone(shared));
    thread::spawn(move || {
        let mut buffer = vec![0; 16 * 1024];
        while !shared.stops() {
            match stream.read(&mut buffer) {
                Ok(0) => {
                    shared.add(What::Note, format!("{peer} has closed the connection"), b"");
                    break;
                }
                Ok(read) => shared.add(What::Received, peer, &buffer[..read]),
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(error) => {
                    if !shared.stops() {
                        shared.add(What::Error, format!("{peer}: {error}"), b"");
                    }
                    break;
                }
            }
            let answer = lock(&shared.answer).clone();
            if let Some(answer) = answer
                && stream.write_all(&answer).is_ok()
            {
                shared.add(What::Sent, peer, &answer);
            }
        }
        lock(&peers).retain(|(other, _)| *other != peer);
        if only {
            shared.stop.store(true, Ordering::Relaxed);
        }
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_and_writes_data() {
        let all: Vec<u8> = (0..=255).chain("grün \u{85}€\\x41".bytes()).collect();
        assert_eq!(read_text(&write_text(&all)), Ok(all.clone()));
        assert_eq!(read_hex(&write_hex(&all)), Ok(all));
        assert_eq!(read_text(r"a\r\n\x41\\"), Ok(b"a\r\nA\\".to_vec()));
        assert!(read_text(r"\q").is_err() && read_text(r"\x4").is_err());
        assert!(read_text("\\").is_err());
        for text in ["48 65", "4865", "0x48, 0x65", "48:65", "48-65\n"] {
            assert_eq!(read_hex(text), Ok(b"He".to_vec()), "{text}");
        }
        assert_eq!(read_hex("a 0B"), Ok(vec![10, 11]));
        assert!(read_hex("123").is_err() && read_hex("xy").is_err() && read_hex("0x").is_err());
        assert_eq!(
            dump(b"Hello\n"),
            format!("000000  {:<47}  Hello.", "48 65 6c 6c 6f 0a")
        );
        for (name, way, host, port, hex, data) in EXAMPLES {
            let packet = Packet {
                way,
                host: host.to_owned(),
                port,
                hex,
                data: data.to_owned(),
                ..Packet::default()
            };
            assert!(packet.bytes().is_ok_and(|b| !b.is_empty()), "{name}");
        }
        let wake = wake("00:11:22:33:44:55").unwrap();
        assert_eq!((wake.len(), wake[5], wake[101]), (102, 0xff, 0x55));
    }

    #[test]
    fn keeps_only_the_newest() {
        let mut log = Log::default();
        for _ in 0..2100 {
            log.add(What::Sent, String::new(), &[0; 10_000]);
        }
        assert!(log.entries.len() < 900 && log.kept <= 8 * 1024 * 1024);
        assert_eq!(log.first + log.entries.len() as u64, 2100);
        assert_eq!(log.sent, (2100, 21_000_000));
        log.clear();
        assert_eq!((log.first, log.kept, log.sent), (2100, 0, (0, 0)));
    }

    /// Waits until the log has something like this.
    fn wait_for(log: &Mutex<Log>, what: What, data: &[u8]) {
        for _ in 0..500 {
            let is_it = |entry: &Entry| entry.what == what && entry.data == data;
            let found = lock(log).entries.iter().any(is_it);
            if found {
                return;
            }
            thread::sleep(Duration::from_millis(10));
        }
        panic!("{what:?} {data:?} is not in {:?}", lock(log).entries);
    }

    fn talks(server: Way, client: Way, port: u16) {
        let packet = |way| Packet {
            way,
            host: "127.0.0.1".to_owned(),
            port,
            ..Packet::default()
        };
        let logs = [(); 2].map(|()| Arc::new(Mutex::new(Log::default())));
        let server = Talk::start(&packet(server), Arc::clone(&logs[0]), || {});
        server.answer_with(Some(b"pong".to_vec()));
        for _ in 0..500 {
            if server.state() != State::Opening {
                break;
            }
            thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(server.state(), State::Open, "{:?}", lock(&logs[0]).entries);
        let client = Talk::start(&packet(client), Arc::clone(&logs[1]), || {});
        client.send(b"ping".to_vec());
        wait_for(&logs[0], What::Received, b"ping");
        wait_for(&logs[1], What::Received, b"pong");
        server.answer_with(None);
        server.send(b"hello".to_vec());
        wait_for(&logs[1], What::Received, b"hello");
        client.repeat(b"tick".to_vec(), Duration::from_millis(1));
        wait_for(&logs[0], What::Received, b"tick");
        assert!(client.repeats());
    }

    #[test]
    fn talks_over_tcp_and_udp() {
        // Ports that are free now.
        let tcp = TcpListener::bind("127.0.0.1:0").unwrap().local_addr();
        talks(Way::TcpServer, Way::Tcp, tcp.unwrap().port());
        let udp = UdpSocket::bind("127.0.0.1:0").unwrap().local_addr();
        talks(Way::UdpServer, Way::Udp, udp.unwrap().port());
    }

    #[test]
    fn tells_what_is_wrong() {
        let free = TcpListener::bind("127.0.0.1:0").unwrap().local_addr();
        let packet = Packet {
            host: "127.0.0.1".to_owned(),
            port: free.unwrap().port(),
            ..Packet::default()
        };
        let log = Arc::new(Mutex::new(Log::default()));
        let talk = Talk::start(&packet, Arc::clone(&log), || {});
        for _ in 0..1000 {
            if talk.state() == State::Ended {
                break;
            }
            thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(talk.state(), State::Ended);
        assert_eq!(lock(&log).entries[0].what, What::Error);
    }
}
