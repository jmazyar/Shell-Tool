//! What a terminal is connected to: SSH, Telnet, a serial port, or a program
//! on this computer.

use crate::link::Link;
use crate::local;
use crate::profile::Kind;
use std::io::{self, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::Duration;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};

pub enum Input {
    Data(Vec<u8>),
    /// Columns and rows.
    Resize(u16, u16),
}

/// Closing it ends the session.
pub type Inputs = UnboundedReceiver<Input>;

pub enum Output<'a> {
    /// It is connected. Lines to show first.
    Connected(&'a [String]),
    Data(&'a [u8]),
    /// It has ended, perhaps with an error.
    Ended(Option<String>),
}

pub type Sink = Arc<dyn Fn(Output<'_>) + Send + Sync>;

/// Connects in the background. Dropping what it returns ends the session.
pub fn start(
    link: Arc<Link>,
    size: (u16, u16),
    private: bool,
    sink: Sink,
) -> UnboundedSender<Input> {
    let (sender, inputs) = unbounded_channel();
    thread::spawn(move || {
        let result = run(&link, size, private, inputs, &sink);
        sink(Output::Ended(result.err().map(|error| error.to_string())));
    });
    sender
}

fn run(
    link: &Link,
    size: (u16, u16),
    private: bool,
    inputs: Inputs,
    sink: &Sink,
) -> io::Result<()> {
    let profile = &link.profile;
    match profile.kind {
        Kind::Ssh | Kind::Sftp | Kind::Scp => {
            let connection = link.ssh()?;
            sink(Output::Connected(&connection.notes));
            connection.shell(size, &profile.command, inputs, sink)
        }
        Kind::Telnet => telnet(link, size, inputs, sink),
        Kind::Serial => serial(link, inputs, sink),
        Kind::Local => local::run(
            &profile.command,
            &profile.folder,
            size,
            private,
            inputs,
            sink,
        ),
        Kind::Ftp | Kind::Ftps => Err(io::ErrorKind::Unsupported.into()),
    }
}

/// Typed once the session is there.
fn first_line(link: &Link) -> Option<Vec<u8>> {
    let command = link.profile.command.trim_end();
    (!command.is_empty()).then(|| format!("{}\r", command.replace('\n', "\r")).into_bytes())
}

const IAC: u8 = 255;
const DONT: u8 = 254;
const DO: u8 = 253;
const WONT: u8 = 252;
const WILL: u8 = 251;
const SB: u8 = 250;
const SE: u8 = 240;
const ECHO: u8 = 1;
const GO_AHEAD: u8 = 3;
const TYPE: u8 = 24;
const SIZE: u8 = 31;

/// Takes the commands of Telnet out of what the server sends.
#[derive(Default)]
struct Telnet {
    /// A command that is not complete yet.
    command: Vec<u8>,
    size: (u16, u16),
    /// Whether the server wants to know the size of the window.
    wants_size: bool,
    /// Options that were agreed on, so that nobody answers forever.
    agreed: Vec<(u8, u8)>,
}

impl Telnet {
    fn size_message(&self) -> Vec<u8> {
        let mut message = vec![IAC, SB, SIZE];
        for byte in [self.size.0.to_be_bytes(), self.size.1.to_be_bytes()].concat() {
            message.push(byte);
            if byte == IAC {
                message.push(IAC);
            }
        }
        message.extend([IAC, SE]);
        message
    }

    /// Returns the text, and what to answer.
    fn take(&mut self, data: &[u8]) -> (Vec<u8>, Vec<u8>) {
        let (mut text, mut answer) = (Vec::new(), Vec::new());
        for &byte in data {
            if self.command.is_empty() {
                if byte == IAC {
                    self.command.push(byte);
                } else {
                    text.push(byte);
                }
                continue;
            }
            self.command.push(byte);
            match self.command[..] {
                [_, IAC] => {
                    text.push(IAC);
                    self.command.clear();
                }
                [_, WILL | WONT | DO | DONT] => {}
                [_, verb @ (WILL | WONT | DO | DONT), option] => {
                    self.negotiate(verb, option, &mut answer);
                    self.command.clear();
                }
                [_, SB, .., IAC, SE] => {
                    if self.command[2..4] == [TYPE, 1] {
                        answer.extend([IAC, SB, TYPE, 0]);
                        answer.extend(b"xterm-256color");
                        answer.extend([IAC, SE]);
                    }
                    self.command.clear();
                }
                // Longer than anything that makes sense.
                [_, SB, ..] if self.command.len() > 4096 => self.command.clear(),
                [_, SB, ..] => {}
                _ => self.command.clear(),
            }
        }
        (text, answer)
    }

    fn negotiate(&mut self, verb: u8, option: u8, answer: &mut Vec<u8>) {
        let reply = match (verb, option) {
            (WILL, ECHO | GO_AHEAD) => DO,
            (WILL, _) => DONT,
            (DO, TYPE | SIZE | GO_AHEAD) => WILL,
            (DO, _) => WONT,
            (WONT, _) => DONT,
            _ => WONT,
        };
        self.wants_size |= (verb, option) == (DO, SIZE);
        if self.agreed.contains(&(reply, option)) {
            return;
        }
        let side = |reply: u8| matches!(reply, DO | DONT);
        self.agreed
            .retain(|(r, o)| *o != option || side(*r) != side(reply));
        self.agreed.push((reply, option));
        answer.extend([IAC, reply, option]);
        if (verb, option) == (DO, SIZE) {
            answer.extend(self.size_message());
        }
    }

    /// Makes typed text ready for the server.
    fn escaped(data: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(data.len());
        for &byte in data {
            out.push(byte);
            match byte {
                IAC => out.push(IAC),
                b'\r' => out.push(0),
                _ => {}
            }
        }
        out
    }
}

fn telnet(link: &Link, size: (u16, u16), mut inputs: Inputs, sink: &Sink) -> io::Result<()> {
    let profile = &link.profile;
    let mut stream = Err(io::Error::other("The host was not found."));
    for address in (profile.host.trim(), profile.port).to_socket_addrs()? {
        stream = TcpStream::connect_timeout(&address, Duration::from_secs(20));
        if stream.is_ok() {
            break;
        }
    }
    let mut stream = stream?;
    stream.set_nodelay(true)?;
    sink(Output::Connected(&[]));
    let shared = Arc::new(std::sync::Mutex::new(Telnet {
        size,
        ..Telnet::default()
    }));
    if let Some(line) = first_line(link) {
        stream.write_all(&Telnet::escaped(&line))?;
    }
    let (mut to, state) = (stream.try_clone()?, Arc::clone(&shared));
    thread::spawn(move || {
        while let Some(input) = inputs.blocking_recv() {
            let data = match input {
                Input::Data(data) => Telnet::escaped(&data),
                Input::Resize(columns, rows) => {
                    let mut state = crate::link::lock(&state);
                    state.size = (columns, rows);
                    if !state.wants_size {
                        continue;
                    }
                    state.size_message()
                }
            };
            if to.write_all(&data).is_err() {
                break;
            }
        }
        // Ends the reading, too.
        let _ = to.shutdown(std::net::Shutdown::Both);
    });
    let mut buffer = [0; 16 * 1024];
    loop {
        let read = stream.read(&mut buffer)?;
        if read == 0 {
            return Ok(());
        }
        let (text, answer) = crate::link::lock(&shared).take(&buffer[..read]);
        if !answer.is_empty() {
            stream.write_all(&answer)?;
        }
        if !text.is_empty() {
            sink(Output::Data(&text));
        }
    }
}

/// The serial ports of this computer.
pub fn serial_ports() -> Vec<String> {
    let ports = serialport::available_ports().unwrap_or_default();
    ports.into_iter().map(|port| port.port_name).collect()
}

fn serial(link: &Link, mut inputs: Inputs, sink: &Sink) -> io::Result<()> {
    let profile = &link.profile;
    let mut port = serialport::new(profile.host.trim(), profile.baud)
        .timeout(Duration::from_millis(100))
        .open()
        .map_err(io::Error::from)?;
    sink(Output::Connected(&[]));
    let mut to = port.try_clone().map_err(io::Error::from)?;
    if let Some(line) = first_line(link) {
        to.write_all(&line)?;
    }
    let ended = Arc::new(AtomicBool::new(false));
    let end = Arc::clone(&ended);
    thread::spawn(move || {
        while let Some(input) = inputs.blocking_recv() {
            // A serial port does not know the size of the window.
            if let Input::Data(data) = input {
                let mut rest = &data[..];
                while !rest.is_empty() {
                    match to.write(rest) {
                        Ok(written) => rest = &rest[written..],
                        // The device is not ready yet.
                        Err(error) if error.kind() == io::ErrorKind::TimedOut => {}
                        Err(_) => return,
                    }
                    if inputs.is_closed() {
                        break;
                    }
                }
            }
        }
        end.store(true, Ordering::Relaxed);
    });
    let mut buffer = [0; 4096];
    while !ended.load(Ordering::Relaxed) {
        match port.read(&mut buffer) {
            Ok(0) => return Err(io::Error::other("The device was removed.")),
            Ok(read) => sink(Output::Data(&buffer[..read])),
            Err(error) if error.kind() == io::ErrorKind::TimedOut => {}
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn speaks_telnet() {
        let mut telnet = Telnet {
            size: (80, 255),
            ..Telnet::default()
        };
        // In two parts, with a command across them.
        let (text, answer) = telnet.take(&[b'a', IAC, DO]);
        assert_eq!((&text[..], &answer[..]), (&b"a"[..], &[][..]));
        let (text, answer) = telnet.take(&[SIZE, b'b', IAC, IAC, IAC, WILL, ECHO, IAC, DO, 99]);
        assert_eq!(text, [b'b', IAC]);
        let size = [IAC, SB, SIZE, 0, 80, 0, IAC, IAC, IAC, SE];
        let wanted = [
            &[IAC, WILL, SIZE][..],
            &size,
            &[IAC, DO, ECHO, IAC, WONT, 99],
        ]
        .concat();
        assert_eq!(answer, wanted);
        // It agreed already.
        assert!(telnet.take(&[IAC, WILL, ECHO]).1.is_empty());
        let (_, answer) = telnet.take(&[IAC, SB, TYPE, 1, IAC, SE]);
        assert_eq!(&answer[4..18], b"xterm-256color");
        assert_eq!(Telnet::escaped(b"a\r\xff"), b"a\r\0\xff\xff");
    }
}
