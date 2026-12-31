//! What a Linux computer is doing: load, processes, services, logs, ports, and
//! containers. Only reads, with what is there anyway, so that nothing has to
//! be installed on a server.

use crate::files::quoted;
use crate::link::Link;
use crate::profile::Kind;
use std::collections::{BTreeMap, HashMap};
use std::io;

/// Begins a part of the output.
const PART: &str = "@@shell-tool ";

const OVERVIEW: &str = r#"
part() { echo "@@shell-tool $1"; }
part system; [ -r /etc/os-release ] && . /etc/os-release; echo "$PRETTY_NAME"; uname -r; hostname 2>/dev/null || cat /proc/sys/kernel/hostname
part uptime; cat /proc/uptime /proc/loadavg
part cpu; grep '^cpu' /proc/stat
part memory; cat /proc/meminfo
part disks; df -kP 2>/dev/null
part network; cat /proc/net/dev
part failed; systemctl --failed --no-legend --plain --no-pager 2>/dev/null
part users; who 2>/dev/null
part restart; [ -e /var/run/reboot-required ] && echo yes
:"#;

const PROCESSES: &str = r#"
part() { echo "@@shell-tool $1"; }
part cpu; grep '^cpu' /proc/stat
part memory; grep MemTotal /proc/meminfo; getconf PAGESIZE 2>/dev/null || echo 4096
part stat; cat /proc/[0-9]*/stat 2>/dev/null
part names; ps -ww -eo pid,user:32,args 2>/dev/null || ps -o pid,user,args
:"#;

const SERVICES: &str =
    "command -v systemctl >/dev/null || { echo 'This computer has no systemd.' >&2; exit 1; }
systemctl list-units --type=service --all --no-legend --plain --no-pager";

const PORTS: &str = "ss -tulpn 2>/dev/null || netstat -tulpn 2>/dev/null || { echo 'There is neither ss nor netstat.' >&2; exit 1; }";

const CONTAINERS: &str = r#"
for tool in docker podman; do command -v $tool >/dev/null && break; tool=; done
[ -n "$tool" ] || { echo 'There is no Docker or Podman.' >&2; exit 1; }
echo $tool; exec $tool ps -a --format '{{.Names}}	{{.Image}}	{{.State}}	{{.Status}}	{{.Ports}}'"#;

/// The files in the folder for logs that the user can read.
const LOG_FILES: &str = "find /var/log -maxdepth 2 -type f -readable -size +0 ! -name '*.gz' ! -name '*.xz' ! -name '*.[0-9]' ! -name '*.journal' 2>/dev/null | sort | head -n 200";

/// Runs a script where the terminal of the link is.
fn run(link: &Link, script: &str) -> io::Result<String> {
    // The same words everywhere, whatever the language of the user is.
    let script = format!("export LC_ALL=C\n{script}");
    let output = if link.profile.kind.is_ssh() {
        // The shell of the user may be another one.
        let done = link
            .ssh()?
            .run(&format!("exec sh -c {}", quoted(&script)))?;
        done.worked()?
    } else {
        let done = std::process::Command::new("sh")
            .args(["-c", &script])
            .output()?;
        if !done.status.success() {
            let text = String::from_utf8_lossy(&done.stderr);
            return Err(io::Error::other(text.trim().to_owned()));
        }
        done.stdout
    };
    Ok(String::from_utf8_lossy(&output).into_owned())
}

/// Whether there can be something to show.
pub fn fits(link: &Link) -> bool {
    link.profile.kind.is_ssh() || link.profile.kind == Kind::Local && cfg!(target_os = "linux")
}

fn parts(text: &str) -> HashMap<&str, Vec<&str>> {
    let mut parts: HashMap<_, Vec<_>> = HashMap::new();
    let mut name = "";
    for line in text.lines() {
        match line.strip_prefix(PART) {
            Some(next) => name = next,
            None => parts.entry(name).or_default().push(line),
        }
    }
    parts
}

fn not_linux() -> io::Error {
    io::Error::other("This works with Linux only.")
}

/// How much the processors had to do since the start.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Work {
    pub busy: u64,
    pub all: u64,
}

impl Work {
    fn read(line: &str) -> Self {
        let numbers: Vec<u64> = line
            .split_whitespace()
            .skip(1)
            .filter_map(|n| n.parse().ok())
            .collect();
        // The last two, for guests, are in the first ones already.
        let all: u64 = numbers.iter().take(8).sum();
        let idle: u64 = numbers.iter().skip(3).take(2).sum();
        Self {
            busy: all - idle,
            all,
        }
    }

    /// The part that was busy since `before`, from 0 to 1.
    pub fn since(self, before: Self) -> f32 {
        let all = self.all.saturating_sub(before.all);
        let busy = self.busy.saturating_sub(before.busy);
        if all == 0 {
            0.0
        } else {
            (busy as f64 / all as f64) as f32
        }
    }
}

fn processors(lines: &[&str]) -> io::Result<(Work, usize)> {
    let first = lines.first().ok_or_else(not_linux)?;
    Ok((Work::read(first), lines.len().saturating_sub(1).max(1)))
}

#[derive(Debug, PartialEq)]
pub struct Disk {
    pub place: String,
    pub device: String,
    pub all: u64,
    pub free: u64,
    /// From 0 to 1, as `df` counts it.
    pub used: f32,
}

#[derive(Debug, Default)]
pub struct Overview {
    pub name: String,
    pub system: String,
    pub kernel: String,
    /// In seconds.
    pub uptime: u64,
    pub load: String,
    pub work: Work,
    pub processors: usize,
    pub memory: u64,
    /// What programs could still get.
    pub free_memory: u64,
    pub swap: u64,
    pub free_swap: u64,
    pub disks: Vec<Disk>,
    /// Bytes that came and went, by network card.
    pub network: BTreeMap<String, (u64, u64)>,
    pub failed: Vec<String>,
    pub users: Vec<String>,
    pub restart: bool,
}

pub fn overview(link: &Link) -> io::Result<Overview> {
    read_overview(&run(link, OVERVIEW)?)
}

fn read_overview(text: &str) -> io::Result<Overview> {
    let parts = parts(text);
    let part = |name: &str| parts.get(name).map(Vec::as_slice).unwrap_or_default();
    let line = |name: &str, index: usize| part(name).get(index).copied().unwrap_or_default();
    let (work, processors) = processors(part("cpu"))?;
    let memory = |name: &str| -> Option<u64> {
        let line = part("memory")
            .iter()
            .find_map(|line| line.strip_prefix(name)?.strip_prefix(':'))?;
        Some(line.split_whitespace().next()?.parse::<u64>().ok()? * 1024)
    };
    let old_free = || Some(memory("MemFree")? + memory("Cached").unwrap_or(0));
    let load: Vec<_> = line("uptime", 1).split(' ').take(3).collect();
    let mut disks: Vec<Disk> = Vec::new();
    for line in part("disks").iter().skip(1) {
        let Some(disk) = read_disk(line) else {
            continue;
        };
        // The same one can be in many places.
        if !disks.iter().any(|other| other.device == disk.device) {
            disks.push(disk);
        }
    }
    let network = part("network").iter().skip(2).filter_map(|line| {
        let (name, numbers) = line.split_once(':')?;
        let numbers: Vec<u64> = numbers
            .split_whitespace()
            .filter_map(|n| n.parse().ok())
            .collect();
        let name = name.trim();
        (name != "lo").then_some((name.to_owned(), (*numbers.first()?, *numbers.get(8)?)))
    });
    let first = |line: &&str| {
        line.split_whitespace()
            .find(|word| word.contains('.'))
            .map(str::to_owned)
    };
    Ok(Overview {
        system: line("system", 0).to_owned(),
        kernel: line("system", 1).to_owned(),
        name: line("system", 2).to_owned(),
        uptime: line("uptime", 0)
            .split('.')
            .next()
            .and_then(|n| n.parse().ok())
            .unwrap_or(0),
        load: load.join("  "),
        work,
        processors,
        memory: memory("MemTotal").unwrap_or(0),
        free_memory: memory("MemAvailable").or_else(old_free).unwrap_or(0),
        swap: memory("SwapTotal").unwrap_or(0),
        free_swap: memory("SwapFree").unwrap_or(0),
        disks,
        network: network.collect(),
        failed: part("failed").iter().filter_map(first).collect(),
        users: part("users").iter().map(ToString::to_string).collect(),
        restart: !part("restart").is_empty(),
    })
}

/// None for what is not on a disk.
fn read_disk(line: &str) -> Option<Disk> {
    // The place is the rest, and can have spaces.
    let at = line.find(" /")?;
    let (numbers, place) = (&line[..at], line[at + 1..].trim());
    let mut words = numbers.split_whitespace().rev();
    let used: f32 = words.next()?.strip_suffix('%')?.parse().ok()?;
    let free: u64 = words.next()?.parse().ok()?;
    let taken: u64 = words.next()?.parse().ok()?;
    let all: u64 = words.next()?.parse().ok()?;
    let mut device: Vec<_> = words.collect();
    device.reverse();
    let device = device.join(" ");
    let real =
        device.starts_with("/dev/") && !device.starts_with("/dev/loop") || device.contains(':');
    (all > 0 && (real || place == "/")).then(|| Disk {
        place: place.to_owned(),
        device,
        all: (free + taken).max(all) * 1024,
        free: free * 1024,
        used: used / 100.0,
    })
}

#[derive(Clone, Debug, PartialEq)]
pub struct Process {
    pub pid: u32,
    pub user: String,
    pub command: String,
    /// R runs, S sleeps, D waits for a disk, Z has ended, T is stopped.
    pub state: char,
    pub memory: u64,
    /// The time on processors since its start.
    ticks: u64,
    /// The part of one processor since the last time, from 0.
    pub load: f32,
}

#[derive(Debug, Default)]
pub struct Processes {
    pub all: Vec<Process>,
    pub memory: u64,
    work: Work,
    processors: usize,
}

/// `before` is what this returned the last time, to tell what is busy now.
pub fn processes(link: &Link, before: Option<&Processes>) -> io::Result<Processes> {
    let mut found = read_processes(&run(link, PROCESSES)?)?;
    if let Some(before) = before {
        found.compare(before);
    }
    Ok(found)
}

impl Processes {
    fn compare(&mut self, before: &Self) {
        let ticks = self.work.all.saturating_sub(before.work.all);
        if ticks == 0 {
            return;
        }
        let old: HashMap<_, _> = before
            .all
            .iter()
            .map(|process| (process.pid, process.ticks))
            .collect();
        for process in &mut self.all {
            // A new process can have the number of an old one.
            let since = process
                .ticks
                .checked_sub(old.get(&process.pid).copied().unwrap_or(0));
            let part = since.unwrap_or(process.ticks) as f64 / ticks as f64;
            process.load = (part * self.processors as f64) as f32;
        }
    }
}

fn read_processes(text: &str) -> io::Result<Processes> {
    let parts = parts(text);
    let part = |name: &str| parts.get(name).map(Vec::as_slice).unwrap_or_default();
    let (work, processors) = processors(part("cpu"))?;
    let memory = part("memory");
    let number = |index: usize| {
        memory
            .get(index)?
            .split_whitespace()
            .find_map(|word| word.parse::<u64>().ok())
    };
    let page = number(1).unwrap_or(4096);
    let mut names = HashMap::new();
    for line in part("names") {
        let mut words = line.trim_start().splitn(2, char::is_whitespace);
        let pid = words.next().and_then(|pid| pid.parse::<u32>().ok());
        let rest = words
            .next()
            .unwrap_or_default()
            .trim_start()
            .split_once(char::is_whitespace);
        if let (Some(pid), Some((user, command))) = (pid, rest) {
            names.insert(pid, (user, command.trim()));
        }
    }
    let mut all = Vec::new();
    for line in part("stat") {
        // The name is in brackets, and can have all characters in it.
        let (Some(start), Some(end)) = (line.find('('), line.rfind(')')) else {
            continue;
        };
        let Ok(pid) = line[..start].trim().parse::<u32>() else {
            continue;
        };
        let words: Vec<_> = line[end + 1..].split_whitespace().collect();
        let number = |index: usize| {
            words
                .get(index)
                .and_then(|n| n.parse::<u64>().ok())
                .unwrap_or(0)
        };
        // What has ended since is not in both.
        let Some((user, command)) = names.get(&pid) else {
            continue;
        };
        all.push(Process {
            pid,
            user: (*user).to_owned(),
            command: (*command).to_owned(),
            state: words
                .first()
                .and_then(|word| word.chars().next())
                .unwrap_or('?'),
            memory: number(21) * page,
            ticks: number(11) + number(12),
            load: 0.0,
        });
    }
    Ok(Processes {
        all,
        memory: number(0).unwrap_or(0) * 1024,
        work,
        processors,
    })
}

#[derive(Clone, Debug, PartialEq)]
pub struct Service {
    pub name: String,
    /// Such as `active`, `inactive`, or `failed`.
    pub active: String,
    /// Such as `running` or `exited`.
    pub state: String,
    pub about: String,
}

pub fn services(link: &Link) -> io::Result<Vec<Service>> {
    Ok(read_services(&run(link, SERVICES)?))
}

fn read_services(text: &str) -> Vec<Service> {
    let mut services: Vec<_> = text
        .lines()
        .filter_map(|line| {
            // Older versions mark failed ones in front.
            let mut words = line.trim_start_matches(['●', '*', ' ']).split_whitespace();
            let (name, load) = (words.next()?, words.next()?);
            let (active, state) = (words.next()?, words.next()?);
            // Something else only mentions these.
            (load != "not-found").then(|| Service {
                name: name.strip_suffix(".service").unwrap_or(name).to_owned(),
                active: active.to_owned(),
                state: state.to_owned(),
                about: words.collect::<Vec<_>>().join(" "),
            })
        })
        .collect();
    let rank = |service: &Service| match (service.active.as_str(), service.state.as_str()) {
        ("failed", _) => 0,
        ("activating" | "deactivating" | "reloading", _) => 1,
        (_, "running") => 2,
        ("active", _) => 3,
        _ => 4,
    };
    services.sort_by(|a, b| (rank(a), &a.name).cmp(&(rank(b), &b.name)));
    services
}

#[derive(Clone, Debug, PartialEq)]
pub struct Line {
    /// In seconds since 1970. None in files, which have it in the text.
    pub time: Option<i64>,
    /// 0 to 3 are errors, 4 is a warning, and 7 is only for programmers.
    pub level: u8,
    pub from: String,
    pub text: String,
}

/// Which lines of the logs to get.
#[derive(Clone, Debug, PartialEq)]
pub struct Wanted {
    /// A service, or empty.
    pub service: String,
    /// A file, or empty for the journal.
    pub file: String,
    pub kernel: bool,
    /// Only this level and what is worse.
    pub level: u8,
    pub count: u32,
}

impl Default for Wanted {
    fn default() -> Self {
        Self {
            service: String::new(),
            file: String::new(),
            kernel: false,
            level: 7,
            count: 300,
        }
    }
}

impl Wanted {
    fn script(&self) -> String {
        if !self.file.is_empty() {
            return format!("tail -n {} {}", self.count, quoted(&self.file));
        }
        let mut command = format!(
            "journalctl -n {} --no-pager -o json --output-fields=MESSAGE,PRIORITY,SYSLOG_IDENTIFIER",
            self.count
        );
        command += &self.filters();
        // Many systems have both. Without systemd, there are only files.
        let plain = "for file in /var/log/syslog /var/log/messages; do [ -r $file ] && exec tail";
        format!(
            "command -v journalctl >/dev/null && exec {command}\n{plain} -n {} $file; done\n\
             echo 'There is no journal here, and no log that you may read.' >&2; exit 1",
            self.count
        )
    }

    fn filters(&self) -> String {
        let mut filters = String::new();
        if self.kernel {
            filters += " -k";
        }
        if !self.service.is_empty() {
            filters += &format!(" -u {}", quoted(&self.service));
        }
        if self.level < 7 {
            filters += &format!(" -p {}", self.level);
        }
        filters
    }

    /// A command that shows new lines as they come.
    pub fn follow(&self) -> String {
        if self.file.is_empty() {
            format!("journalctl -f{}", self.filters())
        } else {
            format!("tail -F {}", quoted(&self.file))
        }
    }
}

pub fn logs(link: &Link, wanted: &Wanted) -> io::Result<Vec<Line>> {
    Ok(run(link, &wanted.script())?
        .lines()
        .filter_map(read_line)
        .collect())
}

fn read_line(line: &str) -> Option<Line> {
    if line.trim().is_empty() {
        return None;
    }
    let found = line
        .starts_with('{')
        .then(|| serde_json::from_str::<serde_json::Value>(line).ok());
    let Some(Some(entry)) = found else {
        let lower = line.to_lowercase();
        let has = |words: &[&str]| words.iter().any(|word| lower.contains(word));
        // Only a guess, for the color.
        let level = if has(&["error", "fatal", "critical", "panic"]) {
            3
        } else if has(&["warn"]) {
            4
        } else {
            6
        };
        return Some(Line {
            time: None,
            level,
            from: String::new(),
            text: line.to_owned(),
        });
    };
    let text = |name: &str| entry[name].as_str().unwrap_or_default();
    // Texts that are not UTF-8 are a list of numbers.
    let message = match &entry["MESSAGE"] {
        serde_json::Value::Array(bytes) => {
            let bytes: Vec<_> = bytes
                .iter()
                .filter_map(|byte| Some(byte.as_u64()? as u8))
                .collect();
            String::from_utf8_lossy(&bytes).into_owned()
        }
        _ => text("MESSAGE").to_owned(),
    };
    Some(Line {
        time: text("__REALTIME_TIMESTAMP")
            .parse::<i64>()
            .ok()
            .map(|time| time / 1_000_000),
        level: text("PRIORITY").parse().unwrap_or(6),
        from: text("SYSLOG_IDENTIFIER").to_owned(),
        text: message,
    })
}

pub fn log_files(link: &Link) -> io::Result<Vec<String>> {
    Ok(run(link, LOG_FILES)?.lines().map(str::to_owned).collect())
}

#[derive(Clone, Debug, PartialEq)]
pub struct Port {
    pub number: u16,
    /// `tcp` or `udp`.
    pub kind: String,
    /// Where it can be reached.
    pub address: String,
    /// Only known for programs of the user, unless that is root.
    pub program: String,
    pub pid: Option<u32>,
}

impl Port {
    /// Whether only this computer can reach it.
    pub fn is_inside(&self) -> bool {
        let address = self.address.split('%').next().unwrap_or_default();
        address.starts_with("127.") || matches!(address, "::1" | "localhost")
    }
}

pub fn ports(link: &Link) -> io::Result<Vec<Port>> {
    Ok(read_ports(&run(link, PORTS)?))
}

fn read_ports(text: &str) -> Vec<Port> {
    let mut ports: Vec<_> = text
        .lines()
        .filter_map(|line| {
            let words: Vec<_> = line.split_whitespace().collect();
            let kind = words
                .first()
                .filter(|kind| kind.starts_with("tcp") || kind.starts_with("udp"))?;
            // In `ss` there is a column more before the address than in `netstat`.
            let is_ss = !words.get(1)?.chars().all(|c| c.is_ascii_digit());
            let (address, number) = words.get(if is_ss { 4 } else { 3 })?.rsplit_once(':')?;
            let last = words.last()?;
            let (program, pid) = if is_ss {
                let name = line
                    .split_once("((\"")
                    .and_then(|(_, rest)| rest.split('"').next());
                let pid = line
                    .split_once("pid=")
                    .and_then(|(_, rest)| rest.split(',').next());
                (name.unwrap_or_default(), pid)
            } else {
                last.split_once('/')
                    .map_or(("", None), |(pid, name)| (name, Some(pid)))
            };
            Some(Port {
                number: number.parse().ok()?,
                kind: kind.trim_end_matches('6').to_owned(),
                address: address.trim_matches(['[', ']']).to_owned(),
                program: program.to_owned(),
                pid: pid.and_then(|pid| pid.parse().ok()),
            })
        })
        .collect();
    ports.sort_by(|a, b| (a.number, &a.kind, &a.address).cmp(&(b.number, &b.kind, &b.address)));
    ports.dedup();
    ports
}

#[derive(Clone, Debug, PartialEq)]
pub struct Container {
    pub name: String,
    pub image: String,
    pub running: bool,
    /// Such as `Up 2 hours`.
    pub state: String,
    pub ports: String,
}

/// The program they are from, and the containers.
pub fn containers(link: &Link) -> io::Result<(String, Vec<Container>)> {
    let text = run(link, CONTAINERS)?;
    let (tool, list) = text.split_once('\n').unwrap_or((&text, ""));
    Ok((tool.to_owned(), read_containers(list)))
}

fn read_containers(text: &str) -> Vec<Container> {
    let mut containers: Vec<_> = text
        .lines()
        .filter_map(|line| {
            let mut words = line.split('\t').map(str::to_owned);
            Some(Container {
                name: words.next()?,
                image: words.next()?,
                running: words.next()? == "running",
                state: words.next()?,
                ports: words.next().unwrap_or_default(),
            })
        })
        .collect();
    containers.sort_by(|a, b| (!a.running, &a.name).cmp(&(!b.running, &b.name)));
    containers
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_processes() {
        let text = |ticks: u32, all: u32| {
            format!(
                "@@shell-tool cpu\ncpu  {all} 0 0 1000 0 0 0 0 0 0\ncpu0 1\ncpu1 1\n@@shell-tool memory\n\
                 MemTotal:   2048 kB\n4096\n@@shell-tool stat\n\
                 7 (a (b) c) R 1 7 7 0 -1 0 0 0 0 0 {ticks} 5 0 0 20 0 1 0 99 1000 10 0\n\
                 @@shell-tool names\n    PID USER     COMMAND\n      7 root     a  --with  args\n"
            )
        };
        let before = read_processes(&text(10, 1000)).unwrap();
        let mut now = read_processes(&text(60, 1100)).unwrap();
        now.compare(&before);
        let process = &now.all[0];
        assert_eq!(
            (process.pid, process.state, process.memory),
            (7, 'R', 40960)
        );
        assert_eq!(
            (process.user.as_str(), process.command.as_str()),
            ("root", "a  --with  args")
        );
        // Half of the time of two processors.
        assert_eq!(process.load, 1.0);
        assert!(read_processes("").is_err());
    }

    #[test]
    fn reads_disks() {
        let disk = read_disk("/dev/sda1   1000  400  500  45% /mnt/my disk").unwrap();
        assert_eq!(
            (disk.place.as_str(), disk.free, disk.used),
            ("/mnt/my disk", 512_000, 0.45)
        );
        assert!(read_disk("tmpfs 1000 0 1000 0% /run").is_none());
        assert!(read_disk("overlay 1000 0 1000 0% /").is_some());
        assert!(read_disk("box:/data 1000 0 1000 0% /data").is_some());
    }

    #[test]
    fn reads_services_and_ports() {
        let text = "cron.service loaded active running Regular jobs\n\
                    ● web.service loaded failed failed My site\n\
                    gone.service not-found inactive dead gone.service\n";
        let services = read_services(text);
        assert_eq!(services.len(), 2);
        assert_eq!(
            (services[0].name.as_str(), services[0].about.as_str()),
            ("web", "My site")
        );
        let ss = "Netid State Recv-Q Send-Q Local Address:Port Peer Address:PortProcess\n\
                  tcp LISTEN 0 128 0.0.0.0:22 0.0.0.0:* users:((\"sshd\",pid=9,fd=3))\n\
                  udp UNCONN 0 0 127.0.0.53%lo:53 0.0.0.0:*\n\
                  tcp LISTEN 0 128 [::1]:631 [::]:*\n";
        let ports = read_ports(ss);
        assert_eq!(
            (ports[0].number, ports[0].program.as_str(), ports[0].pid),
            (22, "sshd", Some(9))
        );
        assert!(!ports[0].is_inside() && ports[1].is_inside() && ports[2].is_inside());
        let netstat = "Proto Recv-Q Send-Q Local Address Foreign Address State PID/Program name\n\
                       tcp6 0 0 :::80 :::* LISTEN 12/nginx\n\
                       udp 0 0 0.0.0.0:68 0.0.0.0:* -\n";
        let ports = read_ports(netstat);
        assert_eq!(
            (ports[1].number, ports[1].program.as_str(), ports[1].pid),
            (80, "nginx", Some(12))
        );
        assert_eq!((ports[0].number, ports[0].kind.as_str()), (68, "udp"));
    }

    #[test]
    fn reads_logs() {
        let line = r#"{"__REALTIME_TIMESTAMP":"1798680072398295","PRIORITY":"3","SYSLOG_IDENTIFIER":"app","MESSAGE":[104,105]}"#;
        let line = read_line(line).unwrap();
        assert_eq!((line.time, line.level), (Some(1_798_680_072), 3));
        assert_eq!((line.from.as_str(), line.text.as_str()), ("app", "hi"));
        assert_eq!(read_line("Jan 1 box app: Warning: x").unwrap().level, 4);
        let wanted = Wanted {
            service: "a b".into(),
            level: 3,
            ..Wanted::default()
        };
        assert_eq!(wanted.follow(), "journalctl -f -u 'a b' -p 3");
    }

    /// This computer, as far as it has these.
    #[cfg(target_os = "linux")]
    #[test]
    fn reads_this_computer() {
        let link = Link::local(std::sync::Arc::new(|_| None));
        let found = overview(&link).unwrap();
        assert!(
            found.memory > found.free_memory && found.free_memory > 0,
            "{found:?}"
        );
        assert!(
            found.processors > 0 && !found.kernel.is_empty() && !found.disks.is_empty(),
            "{found:?}"
        );
        let before = processes(&link, None).unwrap();
        let now = processes(&link, Some(&before)).unwrap();
        let own = now
            .all
            .iter()
            .find(|process| process.pid == std::process::id());
        assert!(own.is_some_and(|own| own.memory > 0), "{now:?}");
    }
}
