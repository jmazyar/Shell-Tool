//! Tests with real servers. `.github/scripts/test-servers.sh` starts them.
//! Without them, these tests do nothing.

use shell_core::archive::Format;
use shell_core::ask::{Answer, Asker, Question};
use shell_core::capture::{self, Capture, State, Store};
use shell_core::files::{Entry, Files, Local, join, remove_all, sort, write_safely};
use shell_core::link::{Hosts, Link};
use shell_core::profile::{Kind, Profile};
use shell_core::root;
use shell_core::screen::Screen;
use shell_core::session::{Input, Output, start};
use shell_core::system;
use shell_core::transfer::{How, Request, Transfer};
use std::io::{Read, Write};
use std::net::TcpStream;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use std::{env, fs, io, thread};

fn servers() -> Option<String> {
    let found = env::var("SERVERS").ok();
    assert!(found.is_some() || env::var("CI").is_err() || env::var("NO_SERVERS").is_ok());
    found
}

fn profile(kind: Kind, port: u16) -> Profile {
    Profile {
        kind,
        port,
        host: "127.0.0.1".to_owned(),
        user: "shelltool".to_owned(),
        password: "right-password".to_owned(),
        agent: false,
        ..Profile::default()
    }
}

/// Answers questions with these values, and trusts all servers. Keeps the
/// titles of the questions.
fn asker(values: &[&str]) -> (Asker, Arc<Mutex<Vec<String>>>) {
    let asked = Arc::new(Mutex::new(Vec::new()));
    let seen = Arc::clone(&asked);
    let values = Mutex::new(
        values
            .iter()
            .rev()
            .map(ToString::to_string)
            .collect::<Vec<_>>(),
    );
    let asker: Asker = Arc::new(move |question: Question| {
        seen.lock().unwrap().push(match question.fields.first() {
            Some(field) => field.label.clone(),
            None => question.title.clone(),
        });
        if question.fields.is_empty() {
            return (!question.warning).then(|| Answer {
                values: Vec::new(),
                choice: 0,
            });
        }
        let value = values.lock().unwrap().pop()?;
        Some(Answer {
            values: vec![value],
            choice: 0,
        })
    });
    (asker, asked)
}

fn link(profile: Profile) -> Arc<Link> {
    Link::new(profile, None, asker(&[]).0, Hosts::default())
}

/// An empty folder on the other side.
fn folder(files: &mut dyn Files, name: &str) -> String {
    let home = files.full("").unwrap();
    let path = join(&home, &format!("test {name}"));
    if let Ok(entry) = files.look(&path) {
        remove_all(files, &path, &entry, &mut |_| true).unwrap();
    }
    files.make_folder(&path).unwrap();
    path
}

/// What every kind of files must be able to do.
fn exercise(kind: Kind, port: u16) {
    if servers().is_none() {
        return;
    }
    let link = link(profile(kind, port));
    let mut files = link.files().unwrap();
    let files = files.as_mut();
    let at = folder(files, kind.name());
    let inner = join(&at, "Größe 订单 'x'");
    files.make_folder(&inner).unwrap();
    assert!(files.make_folder(&inner).is_err());
    let path = join(&inner, "a file.bin");
    let bytes: Vec<u8> = (0..3_000_001_u32).map(|n| (n % 251) as u8).collect();
    let size = bytes.len() as u64;
    for _ in 0..2 {
        write_safely(files, &path, size, Some(0o640), &mut &bytes[..]).unwrap();
    }
    let mut back = Vec::new();
    files.read(&path, size, &mut back).unwrap();
    assert!(back == bytes, "{} bytes came back", back.len());
    files
        .write(&join(&inner, "-empty"), 0, &mut &[][..])
        .unwrap();
    let mut found = files.list(&inner).unwrap();
    sort(&mut found);
    let names: Vec<_> = found.iter().map(|e| (e.name.as_str(), e.size)).collect();
    assert_eq!(names, [("-empty", 0), ("a file.bin", size)]);
    let now = std::time::SystemTime::now();
    let now = now.duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() as i64;
    let modified = found[1].modified.unwrap();
    assert!((now - modified).abs() < 90_000, "{found:?}");
    if let Some(mode) = found[1].mode {
        assert_eq!(mode & 0o777, 0o640);
    }
    let new = join(&inner, "b");
    files.rename(&path, &new).unwrap();
    let error = files.rename(&new, &join(&inner, "-empty")).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
    assert!(files.look(&path).is_err());
    assert!(files.read(&path, 1, &mut Vec::new()).is_err());
    assert!(files.list(&join(&inner, "missing")).is_err());
    // It still works after errors.
    let entry = files.look(&at).unwrap();
    assert!(entry.folder);
    remove_all(files, &at, &entry, &mut |_| true).unwrap();
    assert!(files.look(&at).is_err());
}

#[test]
fn sftp() {
    exercise(Kind::Sftp, 2222);
}

#[test]
fn scp() {
    exercise(Kind::Scp, 2222);
}

#[test]
fn ftp() {
    exercise(Kind::Ftp, 2121);
}

#[test]
fn ftps() {
    exercise(Kind::Ftps, 2122);
}

#[test]
fn ftps_from_the_start() {
    exercise(Kind::Ftps, 990);
}

#[test]
fn signs_in_with_keys() {
    let Some(servers) = servers() else {
        return;
    };
    for (key, answers) in [
        ("plain", &[][..]),
        ("rsa", &[]),
        ("locked", &["wrong", "open sesame"]),
    ] {
        let (asker, asked) = asker(answers);
        let profile = Profile {
            password: String::new(),
            key: format!("{servers}/{key}"),
            ..profile(Kind::Ssh, 2222)
        };
        let link = Link::new(profile, None, asker, Hosts::default());
        let connection = link.ssh();
        let connection = connection.unwrap_or_else(|e| panic!("{key}: {e} {asked:?}"));
        let done = connection.run("whoami").unwrap();
        assert_eq!(done.worked().unwrap(), b"shelltool\n");
        assert_eq!(asked.lock().unwrap().len(), 1 + answers.len(), "{key}");
    }
}

#[test]
fn asks_for_passwords() {
    if servers().is_none() {
        return;
    }
    let empty = |port| Profile {
        user: String::new(),
        password: String::new(),
        ..profile(Kind::Ssh, port)
    };
    let (ask, asked) = asker(&["shelltool", "wrong", "right-password"]);
    let one = Link::new(empty(2222), None, ask, Hosts::default());
    one.ssh().unwrap();
    let labels = asked.lock().unwrap().clone();
    assert_eq!(labels[..2], ["User name", "Do you trust this server?"]);
    assert_eq!(labels[2..], ["Password", "Password"]);
    assert_eq!(one.known().password, "right-password");
    // The other server asks questions of its own.
    let (ask, _) = asker(&["shelltool", "right-password"]);
    Link::new(empty(2223), None, ask, Hosts::default())
        .ssh()
        .unwrap();
    // Nothing is tried forever.
    let (ask, _) = asker(&["shelltool", "a", "b", "c", "d", "e", "f"]);
    let error = Link::new(empty(2222), None, ask, Hosts::default())
        .ssh()
        .err()
        .unwrap();
    assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
    let (ask, _) = asker(&["shelltool"]);
    let error = Link::new(empty(2222), None, ask, Hosts::default())
        .ssh()
        .err()
        .unwrap();
    assert_eq!(error.kind(), io::ErrorKind::Interrupted);
}

#[test]
fn refuses_a_changed_key() {
    if servers().is_none() {
        return;
    }
    let hosts = Hosts::default();
    let (ask, asked) = asker(&[]);
    Link::new(profile(Kind::Ssh, 2222), None, ask, Arc::clone(&hosts))
        .ssh()
        .unwrap();
    assert_eq!(asked.lock().unwrap().len(), 1);
    // Now it is known.
    let (ask, asked) = asker(&[]);
    Link::new(profile(Kind::Ssh, 2222), None, ask, Arc::clone(&hosts))
        .ssh()
        .unwrap();
    assert_eq!(asked.lock().unwrap().len(), 0);
    let other = "ssh-ed25519 AAAA".to_owned();
    hosts
        .lock()
        .unwrap()
        .insert("127.0.0.1:2222".to_owned(), other);
    let (ask, asked) = asker(&[]);
    let link = Link::new(profile(Kind::Ssh, 2222), None, ask, hosts);
    assert!(link.ssh().is_err());
    assert_eq!(
        *asked.lock().unwrap(),
        ["The key of this server has changed"]
    );
}

#[test]
fn goes_through_another_server() {
    if servers().is_none() {
        return;
    }
    let first = link(profile(Kind::Ssh, 2222));
    let hosts = Hosts::default();
    let second = Link::new(profile(Kind::Scp, 2223), Some(first), asker(&[]).0, hosts);
    let done = second
        .ssh()
        .unwrap()
        .run("echo $SSH_CONNECTION; exit 3")
        .unwrap();
    assert_eq!(done.status, Some(3));
    assert!(
        String::from_utf8_lossy(&done.output)
            .trim()
            .ends_with("2223")
    );
    assert!(second.files().unwrap().list("/etc").unwrap().len() > 10);
}

#[test]
fn forwards_ports() {
    if servers().is_none() {
        return;
    }
    let forwarding = Profile {
        forwards: "42222:127.0.0.1:2223\nsocks 41080\n1:localhost:1".to_owned(),
        ..profile(Kind::Ssh, 2222)
    };
    let link = link(forwarding);
    let connection = link.ssh().unwrap();
    assert!(connection.notes[0].starts_with("Forwarding 127.0.0.1:42222"));
    let hello = |mut stream: TcpStream| {
        let mut start = [0; 4];
        stream.read_exact(&mut start).unwrap();
        assert_eq!(&start, b"SSH-");
    };
    hello(TcpStream::connect("127.0.0.1:42222").unwrap());
    let mut stream = TcpStream::connect("127.0.0.1:41080").unwrap();
    stream.write_all(&[5, 1, 0]).unwrap();
    stream.read_exact(&mut [0; 2]).unwrap();
    stream
        .write_all(b"\x05\x01\x00\x03\x09localhost\x08\xaf")
        .unwrap();
    let mut reply = [0; 10];
    stream.read_exact(&mut reply).unwrap();
    assert_eq!(reply[1], 0);
    hello(stream);
    // The ports are free again afterwards.
    drop((connection, link));
    thread::sleep(Duration::from_millis(500));
    assert!(TcpStream::connect("127.0.0.1:42222").is_err());
}

/// Types into a terminal, and waits for each answer.
fn talk(profile: Profile, talk: &[(&str, &str)]) {
    let screen = Arc::new(Mutex::new(Screen::new((100, 30), 1000)));
    let ended = Arc::new(Mutex::new(None));
    let (to, end) = (Arc::clone(&screen), Arc::clone(&ended));
    let input = start(
        link(profile),
        (100, 30),
        true,
        Arc::new(move |output| match output {
            Output::Connected(_) => {}
            Output::Data(data) => to.lock().unwrap().write(data),
            Output::Ended(error) => *end.lock().unwrap() = Some(error),
        }),
    );
    screen.lock().unwrap().connect(Some(input.clone()));
    let since = Instant::now();
    let wait = |what: &str, done: &dyn Fn() -> bool| {
        while !done() {
            assert!(
                since.elapsed() < Duration::from_secs(40),
                "waited for {what:?}: {:?} {}",
                ended.lock().unwrap(),
                screen.lock().unwrap().text()
            );
            thread::sleep(Duration::from_millis(20));
        }
    };
    for (typed, answer) in talk {
        if !typed.is_empty() {
            input.send(Input::Data(typed.as_bytes().to_vec())).unwrap();
        }
        wait(answer, &|| screen.lock().unwrap().text().contains(answer));
    }
    input.send(Input::Resize(77, 20)).unwrap();
    if talk.last().unwrap().1 != "echo" {
        input
            .send(Input::Data(b"clear; stty size; exit\r".to_vec()))
            .unwrap();
        wait("the size", &|| {
            screen.lock().unwrap().text().contains("20 77")
        });
        wait("the end", &|| ended.lock().unwrap().is_some());
    } else {
        drop(input);
        screen.lock().unwrap().connect(None);
        wait("the end", &|| ended.lock().unwrap().is_some());
    }
    assert_eq!(*ended.lock().unwrap(), Some(None));
}

#[test]
fn has_a_terminal_over_ssh() {
    if servers().is_some() {
        let profile = Profile {
            command: "echo started-$((40 + 2))".to_owned(),
            ..profile(Kind::Ssh, 2222)
        };
        talk(
            profile,
            &[("", "started-42"), ("echo Grü$((1+1))ße\r", "Grü2ße")],
        );
    }
}

#[test]
fn has_a_terminal_over_telnet() {
    if servers().is_some() {
        talk(
            profile(Kind::Telnet, 2323),
            &[
                ("", "login:"),
                ("shelltool\r", "Password:"),
                ("right-password\r", "$"),
                ("echo a$((40 + 2))b\r", "a42b"),
            ],
        );
    }
}

#[test]
fn has_a_terminal_on_a_serial_port() {
    if let Some(servers) = servers() {
        let profile = Profile {
            host: format!("{servers}/serial"),
            ..profile(Kind::Serial, 0)
        };
        talk(profile, &[("an echo", "echo")]);
    }
}

#[cfg(unix)]
#[test]
fn local_shells_keep_no_history() {
    let home = env::temp_dir().join(format!("shell-tool-home-{}", std::process::id()));
    for shell in ["bash", "zsh", "fish"] {
        let installed = std::process::Command::new(shell)
            .arg("-c")
            .arg("true")
            .status();
        if installed.is_err() {
            continue;
        }
        let _ = fs::remove_dir_all(&home);
        fs::create_dir_all(&home).unwrap();
        fs::write(
            home.join(".zshrc"),
            "HISTFILE=~/.zsh_history\nSAVEHIST=100\nHISTSIZE=100\n",
        )
        .unwrap();
        // SAFETY: only this test uses the variables.
        unsafe {
            env::set_var("HOME", &home);
            env::set_var("XDG_DATA_HOME", &home);
        }
        let profile = Profile {
            command: shell.to_owned(),
            ..profile(Kind::Local, 0)
        };
        talk(
            profile,
            &[(
                "echo secret-$(math 40+2 2>/dev/null || echo 42)\r",
                "secret-42",
            )],
        );
        let mut open = vec![home.clone()];
        while let Some(folder) = open.pop() {
            for found in fs::read_dir(folder).unwrap() {
                let path = found.unwrap().path();
                if path.is_dir() {
                    open.push(path);
                } else {
                    let text = fs::read(&path).unwrap();
                    let text = String::from_utf8_lossy(&text);
                    assert!(
                        !text.contains("secret-"),
                        "{shell} wrote {}",
                        path.display()
                    );
                }
            }
        }
    }
    let _ = fs::remove_dir_all(&home);
}

fn run(request: Request) -> Result<String, String> {
    let transfer = Transfer::start(request, || {});
    let since = Instant::now();
    loop {
        if let Some(result) = transfer.result() {
            return result;
        }
        assert!(
            since.elapsed() < Duration::from_secs(60),
            "{:?}",
            transfer.progress()
        );
        thread::sleep(Duration::from_millis(5));
    }
}

/// Copies folders between this computer and servers, and between servers, and
/// packs and unpacks them there.
#[test]
fn copies_between_all_places() {
    if servers().is_none() {
        return;
    }
    let local = env::temp_dir().join(format!("shell-tool-places-{}", std::process::id()));
    let _ = fs::remove_dir_all(&local);
    fs::create_dir_all(local.join("start/tree/deep er")).unwrap();
    fs::write(local.join("start/tree/deep er/big"), vec![9; 2_000_000]).unwrap();
    fs::write(local.join("start/tree/-x"), "small").unwrap();
    let mut from = (Link::local(asker(&[]).0), Local::text(&local.join("start")));
    let places = [
        (Kind::Sftp, 2222),
        (Kind::Ftp, 2121),
        (Kind::Scp, 2223),
        (Kind::Ftps, 2122),
    ];
    let request = |from: &(Arc<Link>, String), to: &(Arc<Link>, String), items, how| Request {
        from: Arc::clone(&from.0),
        to: Arc::clone(&to.0),
        items,
        from_folder: from.1.clone(),
        to_folder: to.1.clone(),
        how,
        only_new: false,
    };
    let list =
        |at: &(Arc<Link>, String)| -> Vec<Entry> { at.0.files().unwrap().list(&at.1).unwrap() };
    for (kind, port) in places {
        let link = link(profile(kind, port));
        let path = folder(
            link.files().unwrap().as_mut(),
            &format!("place {}", kind.name()),
        );
        let to = (link, path);
        let items: Vec<_> = list(&from)
            .into_iter()
            .filter(|entry| entry.folder)
            .collect();
        assert_eq!(
            run(request(&from, &to, items.clone(), How::Copy)).unwrap(),
            "Done"
        );
        for format in [Format::TarGz, Format::Zip] {
            // Packed on its way to this computer, and unpacked here.
            let here = local.join(format!("{}{}", kind.name(), format.ending()));
            fs::create_dir(&here).unwrap();
            let here = (Link::local(asker(&[]).0), Local::text(&here));
            run(request(&to, &here, items.clone(), How::Pack(format))).unwrap();
            run(request(&here, &here, list(&here), How::Unpack)).unwrap();
            let big = fs::read(Local::path(&join(&here.1, "tree/deep er/big"))).unwrap();
            assert_eq!(big.len(), 2_000_000);
            // Packed on the server, and unpacked there.
            run(request(&to, &to, items.clone(), How::Pack(format))).unwrap();
            let archives: Vec<_> = list(&to)
                .into_iter()
                .filter(|entry| !entry.folder)
                .collect();
            assert!(archives[0].size < 100_000, "{archives:?}");
            let unpacked = run(request(&to, &to, archives.clone(), How::Unpack));
            assert_eq!(unpacked.is_ok(), kind.is_ssh(), "{unpacked:?}");
            run(request(&to, &to, archives, How::Delete)).unwrap();
        }
        from = to;
    }
    let mut files = from.0.files().unwrap();
    let mut back = Vec::new();
    let path = join(&from.1, "tree/deep er/big");
    files.read(&path, 2_000_000, &mut back).unwrap();
    assert!(back == vec![9; 2_000_000]);
    fs::remove_dir_all(&local).unwrap();
}

/// Copies through a connection that breaks in the middle of a file.
#[test]
fn goes_on_after_a_lost_connection() {
    if servers().is_none() {
        return;
    }
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let count = Arc::new(Mutex::new(0));
    let seen = Arc::clone(&count);
    thread::spawn(move || {
        for client in listener.incoming() {
            let (mut client, mut server) = (
                client.unwrap(),
                TcpStream::connect("127.0.0.1:2222").unwrap(),
            );
            let first = {
                let mut count = seen.lock().unwrap();
                *count += 1;
                *count == 1
            };
            let (mut to_client, mut from_server) =
                (client.try_clone().unwrap(), server.try_clone().unwrap());
            thread::spawn(move || {
                let _ = io::copy(&mut from_server, &mut to_client);
                let _ = to_client.shutdown(std::net::Shutdown::Both);
            });
            thread::spawn(move || {
                let most = if first { 2_000_000 } else { u64::MAX };
                let _ = io::copy(&mut (&mut client).take(most), &mut server);
                let _ = client.shutdown(std::net::Shutdown::Both);
                let _ = server.shutdown(std::net::Shutdown::Both);
            });
        }
    });
    let local = env::temp_dir().join(format!("shell-tool-lost-{}", std::process::id()));
    let _ = fs::remove_dir_all(&local);
    fs::create_dir_all(&local).unwrap();
    let data: Vec<_> = (0..6_000_000_u32).map(|n| (n % 251) as u8).collect();
    fs::write(local.join("big"), &data).unwrap();
    let there = link(profile(Kind::Sftp, port));
    let path = folder(there.files().unwrap().as_mut(), "lost");
    let here = Link::local(asker(&[]).0);
    let request = |only_new| Request {
        from: Arc::clone(&here),
        to: Arc::clone(&there),
        items: Local.list(&Local::text(&local)).unwrap(),
        from_folder: Local::text(&local),
        to_folder: path.clone(),
        how: How::Copy,
        only_new,
    };
    assert_eq!(run(request(false)).unwrap(), "Done");
    assert!(*count.lock().unwrap() > 1);
    let mut back = Vec::new();
    there
        .files()
        .unwrap()
        .read(&join(&path, "big"), 6_000_000, &mut back)
        .unwrap();
    assert!(back == data);
    // Now it is the same, until it changes.
    assert_eq!(
        run(request(true)).unwrap(),
        "Done. One file was the same already."
    );
    fs::write(local.join("big"), &data[1..]).unwrap();
    assert_eq!(run(request(true)).unwrap(), "Done");
    fs::remove_dir_all(&local).unwrap();
}

#[test]
fn shows_what_a_server_does() {
    if servers().is_none() {
        return;
    }
    let link = link(profile(Kind::Ssh, 2222));
    let found = system::overview(&link).unwrap();
    assert!(
        found.memory > 0 && found.uptime > 0 && !found.disks.is_empty(),
        "{found:?}"
    );
    let processes = system::processes(&link, None).unwrap();
    assert!(
        processes
            .all
            .iter()
            .any(|process| process.command.contains("sshd"))
    );
    let ports = system::ports(&link).unwrap();
    assert!(
        ports
            .iter()
            .any(|port| port.number == 2222 && port.is_inside()),
        "{ports:?}"
    );
    // There may be no systemd here, which must be said and not hidden.
    if let Err(error) = system::services(&link) {
        assert!(!error.to_string().is_empty());
    }
    assert!(system::log_files(&link).is_ok());
}

#[test]
fn watches_packets_of_a_server() {
    if servers().is_none() {
        return;
    }
    let link = Link::new(
        profile(Kind::Ssh, 2222),
        None,
        asker(&["right-password"]).0,
        Hosts::default(),
    );
    let found = capture::look(&link).unwrap();
    assert!(found.cards.iter().any(|card| card == "lo"), "{found:?}");
    for card in ["lo", "any"] {
        let store = Arc::new(Mutex::new(Store::default()));
        let capture = Capture::start(
            Arc::clone(&link),
            card.to_owned(),
            String::new(),
            Arc::clone(&store),
            || {},
        );
        let socket = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        let end = Instant::now() + Duration::from_secs(20);
        let seen = || {
            let store = store.lock().unwrap();
            let mut entries = store.entries.iter();
            entries.any(|entry| entry.seen.to == "127.0.0.1:9")
        };
        while !seen() {
            let (state, message) = (capture.state(), capture.message());
            assert!(Instant::now() < end, "{state:?} {message:?}");
            socket.send_to(b"hello", "127.0.0.1:9").unwrap();
            thread::sleep(Duration::from_millis(100));
        }
        // Our own connection would never be quiet.
        let count = || store.lock().unwrap().entries.len();
        let before = count();
        thread::sleep(Duration::from_secs(1));
        assert!(count() < before + 500, "{before} {}", count());
        capture.stop();
        while capture.state() != State::Ended {
            assert!(Instant::now() < end + Duration::from_secs(10));
            thread::sleep(Duration::from_millis(50));
        }
        assert_eq!(capture.message(), None);
    }
    // None is left behind.
    let left = link.sh("pgrep -x tcpdump", b"").unwrap();
    assert!(left.output.is_empty(), "{left:?}");
    // What `tcpdump` says about a mistake is passed on.
    let capture = Capture::start(link, "lo".into(), "port of".into(), Arc::default(), || {});
    let end = Instant::now() + Duration::from_secs(20);
    while capture.state() != State::Ended {
        assert!(Instant::now() < end);
        thread::sleep(Duration::from_millis(50));
    }
    let message = capture.message();
    assert!(message.is_some_and(|text| !text.contains("has ended")));
}

#[test]
fn edits_files_of_root() {
    if servers().is_none() {
        return;
    }
    let (asker, asked) = asker(&["wrong", "right-password"]);
    let link = Link::new(profile(Kind::Ssh, 2222), None, asker, Hosts::default());
    let path = "/etc/shelltool-test";
    let text = "right-password\nä 'b' \"c\" $d\n".repeat(20_000);
    assert!(write_safely(link.files().unwrap().as_mut(), path, 1, None, &mut &b"x"[..]).is_err());
    let written = root::write(&link, path, text.as_bytes(), None).unwrap();
    let (entry, bytes) = root::read(&link, path, 2_000_000).unwrap();
    assert!(entry == written && bytes == text.as_bytes());
    let changed = root::write(&link, path, b"short", Some(&entry)).unwrap();
    assert_eq!(changed.size, 5);
    let late = root::write(&link, path, b"", Some(&entry)).unwrap_err();
    assert_eq!(late.kind(), io::ErrorKind::ResourceBusy);
    // Only the wrong password is asked for again.
    let asked = asked.lock().unwrap();
    let count = asked.iter().filter(|label| label.contains("sudo")).count();
    assert_eq!(count, 2, "{asked:?}");
}
