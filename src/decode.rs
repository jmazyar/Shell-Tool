//! Reads what is inside of network packets. They come from anywhere, so
//! nothing here trusts what they say about their own length.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};

/// One of the parts that a packet is made of, such as its IP header.
#[derive(Debug, PartialEq)]
pub struct Layer {
    pub title: String,
    pub fields: Vec<(&'static str, String)>,
}

/// What a packet is about.
#[derive(Debug, Default, PartialEq)]
pub struct Seen {
    pub from: String,
    pub to: String,
    pub protocol: &'static str,
    pub info: String,
    pub layers: Vec<Layer>,
}

impl Seen {
    fn layer(&mut self, title: impl Into<String>, fields: Vec<(&'static str, String)>) {
        self.layers.push(Layer {
            title: title.into(),
            fields,
        });
    }

    fn is(&mut self, protocol: &'static str, info: impl Into<String>) {
        self.protocol = protocol;
        self.info = info.into();
    }
}

/// How the first bytes of a packet are to be read. The numbers are those of
/// capture files.
pub mod link {
    /// macOS, for packets that stay on the computer. BSD numbers.
    pub const NULL: u32 = 0;
    pub const ETHERNET: u32 = 1;
    pub const RAW: u32 = 101;
    pub const LOOP: u32 = 108;
    /// All cards at once on Linux.
    pub const LINUX: u32 = 113;
    pub const LINUX_2: u32 = 276;
}

/// What can be told about a packet.
pub fn read(kind: u32, data: &[u8]) -> Seen {
    let mut seen = Seen::default();
    let whole = match kind {
        link::ETHERNET => ethernet(data, &mut seen),
        // Raw IP has other numbers on some systems.
        link::RAW | 12 | 14 | 228 | 229 => internet(data, &mut seen),
        link::NULL | link::LOOP => data.get(4..).and_then(|rest| internet(rest, &mut seen)),
        link::LINUX => linux(data, &mut seen),
        link::LINUX_2 => linux_2(data, &mut seen),
        _ => {
            seen.is("?", format!("Packets of the kind {kind} can't be read here"));
            Some(())
        }
    };
    if whole.is_none() {
        if seen.protocol.is_empty() {
            seen.protocol = "?";
        }
        if !seen.info.is_empty() {
            seen.info.push_str(", ");
        }
        seen.info.push_str("cut off or damaged");
    }
    seen
}

fn byte(data: &[u8], at: usize) -> Option<u8> {
    data.get(at).copied()
}

fn two(data: &[u8], at: usize) -> Option<u16> {
    let bytes = data.get(at..)?.first_chunk::<2>()?;
    Some(u16::from_be_bytes(*bytes))
}

fn four(data: &[u8], at: usize) -> Option<u32> {
    let bytes = data.get(at..)?.first_chunk::<4>()?;
    Some(u32::from_be_bytes(*bytes))
}

fn ip4(data: &[u8], at: usize) -> Option<Ipv4Addr> {
    Some(Ipv4Addr::from(*data.get(at..)?.first_chunk::<4>()?))
}

fn ip6(data: &[u8], at: usize) -> Option<Ipv6Addr> {
    Some(Ipv6Addr::from(*data.get(at..)?.first_chunk::<16>()?))
}

/// The address of a network card.
fn card(data: &[u8], at: usize) -> Option<String> {
    let bytes = data.get(at..)?.first_chunk::<6>()?;
    let numbers: Vec<_> = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
    Some(numbers.join(":"))
}

/// Text from a packet, without what could disturb the screen.
fn clean(data: &[u8], most: usize) -> String {
    let text = String::from_utf8_lossy(&data[..data.len().min(most)]);
    text.chars()
        .map(|c| if c.is_control() { '.' } else { c })
        .collect()
}

fn ethernet(data: &[u8], seen: &mut Seen) -> Option<()> {
    (seen.to, seen.from) = (card(data, 0)?, card(data, 6)?);
    let kind = two(data, 12)?;
    let fields = vec![
        ("From", seen.from.clone()),
        ("To", seen.to.clone()),
        ("Type", kind_text(kind)),
    ];
    seen.layer("Ethernet", fields);
    inside(kind, &data[14..], seen)
}

fn linux(data: &[u8], seen: &mut Seen) -> Option<()> {
    let kind = two(data, 14)?;
    seen.from = card(data, 6)?;
    let fields = vec![
        ("Direction", direction(two(data, 0)?).to_owned()),
        ("From", seen.from.clone()),
        ("Type", kind_text(kind)),
    ];
    seen.layer("Linux", fields);
    inside(kind, data.get(16..)?, seen)
}

fn linux_2(data: &[u8], seen: &mut Seen) -> Option<()> {
    let kind = two(data, 0)?;
    seen.from = card(data, 12)?;
    let fields = vec![
        ("Network card", format!("Number {}", four(data, 4)?)),
        ("Direction", direction(byte(data, 10)?.into()).to_owned()),
        ("From", seen.from.clone()),
        ("Type", kind_text(kind)),
    ];
    seen.layer("Linux", fields);
    inside(kind, data.get(20..)?, seen)
}

fn direction(number: u16) -> &'static str {
    match number {
        0 => "To this computer",
        1 => "To everyone",
        2 => "To a group",
        3 => "Between others",
        4 => "From this computer",
        _ => "Unknown",
    }
}

fn kind_text(kind: u16) -> String {
    let name = match kind {
        0..=1535 => return format!("{kind} bytes"),
        0x0800 => "IPv4",
        0x0806 => "ARP",
        0x86dd => "IPv6",
        0x8100 | 0x88a8 => "VLAN",
        0x8863 | 0x8864 => "PPPoE",
        0x888e => "802.1X",
        0x88cc => "LLDP",
        0x88f7 => "PTP",
        0x8892 => "PROFINET",
        0x88a4 => "EtherCAT",
        _ => return format!("0x{kind:04x}"),
    };
    format!("{name} (0x{kind:04x})")
}

fn inside(kind: u16, data: &[u8], seen: &mut Seen) -> Option<()> {
    match kind {
        0x0800 => ipv4(data, seen),
        0x86dd => ipv6(data, seen),
        0x0806 => arp(data, seen),
        // More of them than anyone uses could be made to fill the memory.
        0x8100 | 0x88a8 if seen.layers.len() > 8 => None,
        0x8100 | 0x88a8 => {
            let (tag, kind) = (two(data, 0)?, two(data, 2)?);
            let fields = vec![
                ("Number", (tag & 0xfff).to_string()),
                ("Priority", (tag >> 13).to_string()),
                ("Type", kind_text(kind)),
            ];
            seen.layer("VLAN", fields);
            inside(kind, &data[4..], seen)
        }
        // Without IP, as switches talk to each other.
        0..=1535 if data.starts_with(&[0x42, 0x42]) => {
            seen.is("STP", "Switches look for loops");
            Some(())
        }
        0..=1535 => {
            seen.is("LLC", format!("{kind} bytes"));
            Some(())
        }
        _ => {
            let name = match kind {
                0x8863 | 0x8864 => "PPPoE",
                0x888e => "802.1X",
                0x88cc => "LLDP",
                0x88f7 => "PTP",
                0x8892 => "PROFINET",
                0x88a4 => "EtherCAT",
                _ => "Ethernet",
            };
            seen.is(name, format!("{}, {} bytes", kind_text(kind), data.len()));
            Some(())
        }
    }
}

fn arp(data: &[u8], seen: &mut Seen) -> Option<()> {
    seen.protocol = "ARP";
    if (two(data, 2)?, byte(data, 4)?, byte(data, 5)?) != (0x0800, 6, 4) {
        return None;
    }
    let (sender, own) = (card(data, 8)?, ip4(data, 14)?);
    let (target, wanted) = (card(data, 18)?, ip4(data, 24)?);
    seen.info = match two(data, 6)? {
        1 if own == wanted => format!("{own} is at {sender}, says itself"),
        1 => format!("Who has {wanted}? Tell {own}"),
        2 => format!("{own} is at {sender}"),
        other => format!("Operation {other}"),
    };
    let fields = vec![
        ("Sender", format!("{own}, {sender}")),
        ("Target", format!("{wanted}, {target}")),
    ];
    seen.layer("ARP", fields);
    Some(())
}

fn internet(data: &[u8], seen: &mut Seen) -> Option<()> {
    match byte(data, 0)? >> 4 {
        4 => ipv4(data, seen),
        6 => ipv6(data, seen),
        _ => None,
    }
}

fn ipv4(data: &[u8], seen: &mut Seen) -> Option<()> {
    seen.protocol = "IPv4";
    let head = usize::from(byte(data, 0)? & 0xf) * 4;
    let length = usize::from(two(data, 2)?);
    let part = two(data, 6)?;
    let next = byte(data, 9)?;
    let (from, to) = (ip4(data, 12)?, ip4(data, 16)?);
    (seen.from, seen.to) = (from.to_string(), to.to_string());
    let offset = usize::from(part & 0x1fff) * 8;
    let mut fields = vec![
        ("From", seen.from.clone()),
        ("To", seen.to.clone()),
        ("Protocol", protocol_text(next)),
        ("Hops left (TTL)", byte(data, 8)?.to_string()),
        ("Length", format!("{length} bytes")),
        ("Number", two(data, 4)?.to_string()),
    ];
    if part & 0x4000 != 0 {
        fields.push(("Splitting", "Not allowed".to_owned()));
    } else if part & 0x3fff != 0 {
        fields.push(("Splitting", format!("A part, from byte {offset}")));
    }
    seen.layer("IPv4", fields);
    if head < 20 {
        return None;
    }
    // Short packets are filled up. With 0, the network card does the rest.
    let end = if length < head { data.len() } else { length };
    let rest = data.get(head..end.min(data.len()))?;
    if offset > 0 {
        seen.info = format!("A part of a packet, from byte {offset}");
        return Some(());
    }
    transport(next, from.into(), to.into(), rest, seen)
}

fn ipv6(data: &[u8], seen: &mut Seen) -> Option<()> {
    seen.protocol = "IPv6";
    let length = usize::from(two(data, 4)?);
    let mut next = byte(data, 6)?;
    let (from, to) = (ip6(data, 8)?, ip6(data, 24)?);
    (seen.from, seen.to) = (from.to_string(), to.to_string());
    let end = if length == 0 {
        data.len()
    } else {
        data.len().min(40 + length)
    };
    let mut rest = data.get(40..end)?;
    let hops = byte(data, 7)?;
    // Headers between IP and what is inside. Each one is shorter than the rest.
    let mut offset = 0;
    while let 0 | 43 | 44 | 51 | 60 = next {
        let size = match next {
            44 => 8,
            51 => (usize::from(byte(rest, 1)?) + 2) * 4,
            _ => (usize::from(byte(rest, 1)?) + 1) * 8,
        };
        if next == 44 {
            offset = usize::from(two(rest, 2)? & 0xfff8);
        }
        next = byte(rest, 0)?;
        rest = rest.get(size..)?;
        if offset > 0 {
            break;
        }
    }
    let fields = vec![
        ("From", seen.from.clone()),
        ("To", seen.to.clone()),
        ("Protocol", protocol_text(next)),
        ("Hops left", hops.to_string()),
        ("Length", format!("{length} bytes")),
    ];
    seen.layer("IPv6", fields);
    if offset > 0 {
        seen.info = format!("A part of a packet, from byte {offset}");
        return Some(());
    }
    transport(next, from.into(), to.into(), rest, seen)
}

fn protocol_name(number: u8) -> Option<&'static str> {
    Some(match number {
        1 => "ICMP",
        2 => "IGMP",
        4 => "IPv4",
        6 => "TCP",
        17 => "UDP",
        41 => "IPv6",
        47 => "GRE",
        50 => "ESP",
        58 => "ICMPv6",
        89 => "OSPF",
        112 => "VRRP",
        132 => "SCTP",
        _ => return None,
    })
}

fn protocol_text(number: u8) -> String {
    match protocol_name(number) {
        Some(name) => format!("{name} ({number})"),
        None => number.to_string(),
    }
}

fn transport(next: u8, from: IpAddr, to: IpAddr, data: &[u8], seen: &mut Seen) -> Option<()> {
    match next {
        1 => icmp(data, seen),
        58 => icmp6(data, seen),
        6 | 17 => {
            let (own, other) = (two(data, 0)?, two(data, 2)?);
            seen.from = SocketAddr::new(from, own).to_string();
            seen.to = SocketAddr::new(to, other).to_string();
            if next == 6 {
                tcp(own, other, data, seen)
            } else {
                udp(own, other, data, seen)
            }
        }
        _ => {
            let name = protocol_name(next).unwrap_or(seen.protocol);
            seen.is(name, format!("{}, {} bytes", protocol_text(next), data.len()));
            Some(())
        }
    }
}

fn icmp(data: &[u8], seen: &mut Seen) -> Option<()> {
    seen.protocol = "ICMP";
    let (kind, code) = (byte(data, 0)?, byte(data, 1)?);
    seen.info = match (kind, code) {
        (0, _) => format!("Answer to a ping, {}", ping(data)?),
        (8, _) => format!("Ping, {}", ping(data)?),
        (3, 0) => "The network can't be reached".to_owned(),
        (3, 1) => "The host can't be reached".to_owned(),
        (3, 3) => "Nobody listens on the port".to_owned(),
        (3, 4) => "The packet is too large, and may not be split".to_owned(),
        (3, 9 | 10 | 13) => "Not allowed by a firewall".to_owned(),
        (3, _) => format!("Can't be reached, code {code}"),
        (5, _) => "There is a better way".to_owned(),
        (11, _) => "Too many hops".to_owned(),
        _ => format!("Type {kind}, code {code}"),
    };
    let fields = vec![("Type", kind.to_string()), ("Code", code.to_string())];
    seen.layer("ICMP", fields);
    Some(())
}

fn ping(data: &[u8]) -> Option<String> {
    let (id, number) = (two(data, 4)?, two(data, 6)?);
    Some(format!("number {number} of {id}"))
}

fn icmp6(data: &[u8], seen: &mut Seen) -> Option<()> {
    seen.protocol = "ICMPv6";
    let (kind, code) = (byte(data, 0)?, byte(data, 1)?);
    seen.info = match kind {
        1 if code == 4 => "Nobody listens on the port".to_owned(),
        1 => format!("Can't be reached, code {code}"),
        2 => "The packet is too large".to_owned(),
        3 => "Too many hops".to_owned(),
        128 => format!("Ping, {}", ping(data)?),
        129 => format!("Answer to a ping, {}", ping(data)?),
        130..=132 | 143 => "Who is in a group".to_owned(),
        133 => "Looks for a router".to_owned(),
        134 => "A router tells about itself".to_owned(),
        135 => format!("Who has {}?", ip6(data, 8)?),
        136 => format!("{} is here", ip6(data, 8)?),
        _ => format!("Type {kind}, code {code}"),
    };
    let fields = vec![("Type", kind.to_string()), ("Code", code.to_string())];
    seen.layer("ICMPv6", fields);
    Some(())
}

fn tcp(own: u16, other: u16, data: &[u8], seen: &mut Seen) -> Option<()> {
    seen.protocol = "TCP";
    let head = usize::from(byte(data, 12)? >> 4) * 4;
    let bits = byte(data, 13)?;
    let names = ["FIN", "SYN", "RST", "PSH", "ACK", "URG", "ECE", "CWR"];
    let flags: Vec<_> = names
        .into_iter()
        .enumerate()
        .filter_map(|(bit, name)| ((bits >> bit) & 1 == 1).then_some(name))
        .collect();
    let flags = flags.join(", ");
    let (number, answer) = (four(data, 4)?, four(data, 8)?);
    let fields = vec![
        ("From port", own.to_string()),
        ("To port", other.to_string()),
        ("Flags", flags.clone()),
        ("Number", number.to_string()),
        ("Received up to", answer.to_string()),
        ("Window", two(data, 14)?.to_string()),
    ];
    seen.layer("TCP", fields);
    if head < 20 {
        return None;
    }
    let rest = data.get(head..)?;
    let meaning = match bits & 0b1_0111 {
        0b0_0010 => " Wants to connect.",
        0b1_0010 => " Accepts the connection.",
        0b0_0100 | 0b1_0100 => " Ends or refuses the connection.",
        0b1_0001 => " Has nothing more to send.",
        _ => "",
    };
    seen.info = format!("{flags}, {} bytes.{meaning}", rest.len());
    if rest.is_empty() {
        return Some(());
    }
    // If something is not as it should be, it is still TCP.
    if own == 53 || other == 53 {
        let _ = rest.get(2..).and_then(|rest| dns(rest, "DNS", seen));
    } else if tls(rest, seen).is_none() {
        let _ = http(rest, seen).or_else(|| ssh(rest, seen));
    }
    Some(())
}

fn udp(own: u16, other: u16, data: &[u8], seen: &mut Seen) -> Option<()> {
    let length = usize::from(two(data, 4)?);
    let fields = vec![
        ("From port", own.to_string()),
        ("To port", other.to_string()),
        ("Length", format!("{length} bytes")),
    ];
    seen.layer("UDP", fields);
    let rest = data.get(8..)?;
    let either = |port: u16| own == port || other == port;
    let bytes = format!("{} bytes", rest.len());
    seen.is("UDP", bytes.clone());
    if either(53) {
        let _ = dns(rest, "DNS", seen);
    } else if either(5353) {
        let _ = dns(rest, "mDNS", seen);
    } else if either(5355) {
        let _ = dns(rest, "LLMNR", seen);
    } else if either(67) || either(68) {
        let _ = dhcp(rest, seen);
    } else if either(123) && rest.len() >= 48 {
        let info = match rest[0] & 7 {
            3 => "Asks for the time",
            4 => "Tells the time",
            _ => "Compares the time",
        };
        seen.is("NTP", info);
    } else if either(443) {
        seen.is("QUIC", format!("{bytes}, encrypted"));
    } else if either(1900) && (http(rest, seen).is_some() || rest.starts_with(b"M-SEARCH")) {
        seen.protocol = "SSDP";
        if rest.starts_with(b"M-SEARCH") {
            seen.info = "Looks for devices".to_owned();
        }
    } else if either(514) && rest.starts_with(b"<") {
        seen.is("syslog", clean(rest, 200));
    } else if either(51820) {
        seen.is("WireGuard", format!("{bytes}, encrypted"));
    }
    Some(())
}

/// Reads a name, which can go on at another place of the message. Returns
/// where it ends, too.
fn dns_name(data: &[u8], start: usize) -> Option<(String, usize)> {
    let (mut at, mut end) = (start, None);
    let mut name = String::new();
    // Names that go in circles end, too.
    for _ in 0..128 {
        let size = usize::from(byte(data, at)?);
        match size >> 6 {
            0 if size == 0 => {
                if name.is_empty() {
                    name.push('.');
                }
                return Some((name, end.unwrap_or(at + 1)));
            }
            0 => {
                if !name.is_empty() {
                    name.push('.');
                }
                name.push_str(&clean(data.get(at + 1..at + 1 + size)?, 63));
                at += 1 + size;
            }
            3 => {
                end = end.or(Some(at + 2));
                at = usize::from(two(data, at)? & 0x3fff);
            }
            _ => return None,
        }
    }
    None
}

fn dns_kind(kind: u16) -> String {
    let name = match kind {
        1 => "A",
        2 => "NS",
        5 => "CNAME",
        6 => "SOA",
        12 => "PTR",
        15 => "MX",
        16 => "TXT",
        28 => "AAAA",
        33 => "SRV",
        41 => "OPT",
        43 => "DS",
        46 => "RRSIG",
        48 => "DNSKEY",
        64 => "SVCB",
        65 => "HTTPS",
        255 => "ANY",
        257 => "CAA",
        _ => return format!("type {kind}"),
    };
    name.to_owned()
}

fn dns(data: &[u8], title: &'static str, seen: &mut Seen) -> Option<()> {
    let flags = two(data, 2)?;
    let (questions, answers) = (two(data, 4)?, two(data, 6)?);
    let mut fields = vec![("Number", format!("0x{:04x}", two(data, 0)?))];
    let mut at = 12;
    let mut asked = Vec::new();
    for _ in 0..questions.min(20) {
        let (name, end) = dns_name(data, at)?;
        let text = format!("{} {name}", dns_kind(two(data, end)?));
        fields.push(("Question", text.clone()));
        asked.push(text);
        at = end + 4;
    }
    let mut found = Vec::new();
    for _ in 0..answers.min(50) {
        let (name, end) = dns_name(data, at)?;
        let kind = two(data, end)?;
        let seconds = four(data, end + 4)?;
        let size = usize::from(two(data, end + 8)?);
        let start = end + 10;
        let value = data.get(start..start + size)?;
        let text = match kind {
            1 => ip4(value, 0)?.to_string(),
            28 => ip6(value, 0)?.to_string(),
            2 | 5 | 12 => dns_name(data, start)?.0,
            15 => dns_name(data, start + 2)?.0,
            16 => clean(value.get(1..)?, 200),
            33 => format!("{}:{}", dns_name(data, start + 6)?.0, two(value, 4)?),
            _ => format!("{size} bytes"),
        };
        let kind = dns_kind(kind);
        fields.push(("Answer", format!("{name} {kind} {text}, for {seconds} s")));
        found.push(text);
        at = start + size;
    }
    let asked = asked.join(", ");
    let info = if flags & 0x8000 == 0 {
        format!("Asks for {asked}")
    } else {
        let result = match flags & 0xf {
            0 if found.is_empty() => "nothing found".to_owned(),
            0 => found.join(", "),
            2 => "the server failed".to_owned(),
            3 => "there is no such name".to_owned(),
            5 => "refused".to_owned(),
            other => format!("error {other}"),
        };
        if asked.is_empty() {
            format!("Tells {result}")
        } else {
            format!("{asked}: {result}")
        }
    };
    seen.is(title, info);
    seen.layer(title, fields);
    Some(())
}

fn dhcp(data: &[u8], seen: &mut Seen) -> Option<()> {
    if four(data, 236)? != 0x6382_5363 {
        return None;
    }
    let (given, client) = (ip4(data, 16)?, card(data, 28)?);
    let mut fields = vec![("Network card", client.clone())];
    if !given.is_unspecified() {
        fields.push(("Address", given.to_string()));
    }
    let addresses = |value: &[u8]| {
        let (all, _) = value.as_chunks::<4>();
        let all: Vec<_> = all.iter().map(|a| Ipv4Addr::from(*a).to_string()).collect();
        all.join(", ")
    };
    let mut info = String::new();
    let mut at = 240;
    while let Some(option) = byte(data, at).filter(|option| *option != 255) {
        if option == 0 {
            at += 1;
            continue;
        }
        let size = usize::from(byte(data, at + 1)?);
        let value = data.get(at + 2..at + 2 + size)?;
        match option {
            53 => {
                info = match byte(value, 0)? {
                    1 => format!("{client} looks for an address"),
                    2 => format!("Offers {given} to {client}"),
                    3 => format!("{client} wants the address"),
                    4 => format!("{client} does not want the address"),
                    5 => format!("{client} gets {given}"),
                    6 => format!("{client} does not get the address"),
                    7 => format!("{client} gives its address back"),
                    _ => format!("{client} asks for settings"),
                }
            }
            1 => fields.push(("Network mask", addresses(value))),
            3 => fields.push(("Router", addresses(value))),
            6 => fields.push(("Name servers", addresses(value))),
            12 => fields.push(("Name", clean(value, 100))),
            15 => fields.push(("Domain", clean(value, 100))),
            50 => fields.push(("Wanted address", addresses(value))),
            51 => fields.push(("Seconds", four(value, 0)?.to_string())),
            54 => fields.push(("Server", addresses(value))),
            _ => {}
        }
        at += 2 + size;
    }
    seen.is("DHCP", info);
    seen.layer("DHCP", fields);
    Some(())
}

fn http(data: &[u8], seen: &mut Seen) -> Option<()> {
    const STARTS: [&[u8]; 11] = [
        b"GET ",
        b"POST ",
        b"PUT ",
        b"HEAD ",
        b"DELETE ",
        b"OPTIONS ",
        b"PATCH ",
        b"CONNECT ",
        b"NOTIFY ",
        b"M-SEARCH ",
        b"HTTP/1.",
    ];
    if !STARTS.iter().any(|start| data.starts_with(start)) {
        return None;
    }
    let mut lines = data.split(|byte| *byte == b'\n');
    let first = clean(lines.next()?.trim_ascii_end(), 300);
    let mut fields = vec![("First line", first.clone())];
    let mut host = String::new();
    for line in lines.map(<[u8]>::trim_ascii_end).take(60) {
        if line.is_empty() {
            break;
        }
        if line.len() > 5 && line[..5].eq_ignore_ascii_case(b"host:") {
            host = format!(" from {}", clean(line[5..].trim_ascii(), 200));
        }
        fields.push(("Header", clean(line, 300)));
    }
    seen.is("HTTP", first + &host);
    seen.layer("HTTP", fields);
    Some(())
}

fn ssh(data: &[u8], seen: &mut Seen) -> Option<()> {
    if !data.starts_with(b"SSH-") {
        return None;
    }
    let line = data.split(|byte| *byte == b'\n').next()?;
    let line = clean(line.trim_ascii_end(), 200);
    seen.is("SSH", format!("Says hello as {line}"));
    seen.layer("SSH", vec![("Version", line)]);
    Some(())
}

fn tls(data: &[u8], seen: &mut Seen) -> Option<()> {
    let kind = byte(data, 0)?;
    if !(20..=23).contains(&kind) || byte(data, 1)? != 3 || byte(data, 2)? > 4 {
        return None;
    }
    let size = two(data, 3)?;
    let mut fields = vec![("Length", format!("{size} bytes"))];
    let info = match (kind, byte(data, 5)) {
        (20, _) => "From now on encrypted".to_owned(),
        (21, _) => "Says that something is wrong, or goodbye".to_owned(),
        (23, _) => format!("{size} bytes, encrypted"),
        (_, Some(1)) => match server_name(data.get(9..)?) {
            Some(name) => {
                fields.push(("Server name", name.clone()));
                format!("Says hello to {name}")
            }
            None => "Says hello".to_owned(),
        },
        (_, Some(2)) => "The server says hello".to_owned(),
        (_, Some(11)) => "The certificate of the server".to_owned(),
        _ => "Agrees on the encryption".to_owned(),
    };
    seen.is("TLS", info);
    seen.layer("TLS", fields);
    Some(())
}

/// The name of the server that a client wants to talk to.
fn server_name(hello: &[u8]) -> Option<String> {
    // After the version and 32 random bytes.
    let mut at = 34;
    at += 1 + usize::from(byte(hello, at)?);
    at += 2 + usize::from(two(hello, at)?);
    at += 1 + usize::from(byte(hello, at)?);
    // The size of all extensions.
    at += 2;
    loop {
        let (kind, size) = (two(hello, at)?, usize::from(two(hello, at + 2)?));
        if kind == 0 {
            let name = usize::from(two(hello, at + 7)?);
            return Some(clean(hello.get(at + 9..at + 9 + name)?, 255));
        }
        at += 4 + size;
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::packets::read_hex;

    /// Packs data in UDP or TCP, IPv4, and Ethernet.
    pub fn pack(tcp: bool, ports: (u16, u16), data: &[u8]) -> Vec<u8> {
        let mut inner = [ports.0.to_be_bytes(), ports.1.to_be_bytes()].concat();
        if tcp {
            inner.extend([0, 0, 0, 1, 0, 0, 0, 2, 0x50, 0x18, 1, 0, 0, 0, 0, 0]);
        } else {
            inner.extend((data.len() as u16 + 8).to_be_bytes());
            inner.extend([0, 0]);
        }
        inner.extend(data);
        let mut all: Vec<u8> = vec![2, 0, 0, 0, 0, 1, 2, 0, 0, 0, 0, 2, 8, 0, 0x45, 0];
        all.extend((inner.len() as u16 + 20).to_be_bytes());
        all.extend([0, 7, 0x40, 0, 64, if tcp { 6 } else { 17 }, 0, 0]);
        all.extend([10, 0, 0, 2, 10, 0, 0, 1]);
        all.extend(inner);
        all
    }

    fn examples() -> Vec<(Vec<u8>, &'static str, &'static str)> {
        let question = "12 34 01 00 00 01 00 00 00 00 00 00 \
                        07 65 78 61 6d 70 6c 65 03 63 6f 6d 00 00 01 00 01";
        let answer = "12 34 81 80 00 01 00 01 00 00 00 00 \
                      07 65 78 61 6d 70 6c 65 03 63 6f 6d 00 00 01 00 01 \
                      c0 0c 00 01 00 01 00 00 01 00 00 04 01 02 03 04";
        let arp = "ff ff ff ff ff ff 02 00 00 00 00 02 08 06 00 01 08 00 06 04 00 01 \
                   02 00 00 00 00 02 0a 00 00 02 00 00 00 00 00 00 0a 00 00 01";
        // The start of a TLS connection, with nothing but the name.
        let mut hello: Vec<u8> = vec![3, 3];
        hello.extend([7; 32]);
        hello.extend([0, 0, 2, 0x13, 1, 1, 0, 0, 13]);
        hello.extend([0, 0, 0, 9, 0, 7, 0, 0, 4]);
        hello.extend(b"a.de");
        let size = hello.len() as u8;
        let hello = [&[22, 3, 1, 0, size + 4, 1, 0, 0, size][..], hello.as_slice()].concat();
        let mut dhcp = vec![0_u8; 240];
        dhcp[16..20].copy_from_slice(&[10, 0, 0, 9]);
        dhcp[28..34].copy_from_slice(&[2, 0, 0, 0, 0, 5]);
        dhcp[236..].copy_from_slice(&[0x63, 0x82, 0x53, 0x63]);
        dhcp.extend([53, 1, 5, 3, 4, 10, 0, 0, 1, 255]);
        let read = |text: &str| read_hex(text).unwrap();
        vec![
            (
                pack(false, (5000, 53), &read(question)),
                "DNS",
                "Asks for A example.com",
            ),
            (
                pack(false, (53, 5000), &read(answer)),
                "DNS",
                "A example.com: 1.2.3.4",
            ),
            (read(arp), "ARP", "Who has 10.0.0.1? Tell 10.0.0.2"),
            (
                pack(true, (5000, 80), b"GET /x HTTP/1.1\r\nHost: a.de\r\n\r\n"),
                "HTTP",
                "GET /x HTTP/1.1 from a.de",
            ),
            (
                pack(true, (5000, 443), &hello),
                "TLS",
                "Says hello to a.de",
            ),
            (
                pack(true, (22, 5000), b"SSH-2.0-x\r\n"),
                "SSH",
                "Says hello as SSH-2.0-x",
            ),
            (pack(true, (1, 2), b""), "TCP", "PSH, ACK, 0 bytes."),
            (
                pack(false, (67, 68), &dhcp),
                "DHCP",
                "02:00:00:00:00:05 gets 10.0.0.9",
            ),
        ]
    }

    #[test]
    fn reads_packets() {
        for (data, protocol, info) in examples() {
            let seen = read(link::ETHERNET, &data);
            assert_eq!((seen.protocol, seen.info.as_str()), (protocol, info));
            assert!(seen.layers.len() >= 2);
        }
        let seen = read(link::ETHERNET, &pack(false, (5000, 9), b"x"));
        assert_eq!(
            (seen.from.as_str(), seen.to.as_str()),
            ("10.0.0.2:5000", "10.0.0.1:9")
        );
        let ping = "60 00 00 00 00 08 3a 40 \
                    00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 01 \
                    00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 01 \
                    80 00 00 00 00 05 00 02";
        let seen = read(link::RAW, &read_hex(ping).unwrap());
        assert_eq!((seen.protocol, seen.from.as_str()), ("ICMPv6", "::1"));
        assert_eq!(seen.info, "Ping, number 2 of 5");
    }

    #[test]
    fn survives_damaged_packets() {
        let kinds = [
            link::NULL,
            link::ETHERNET,
            link::RAW,
            link::LINUX,
            link::LINUX_2,
            999,
        ];
        for (data, ..) in examples() {
            for kind in kinds {
                for end in 0..=data.len() {
                    read(kind, &data[..end]);
                }
            }
            for at in 0..data.len() {
                for value in [0, 1, 0x3f, 0x7f, 0xc0, 0xff] {
                    let mut data = data.clone();
                    data[at] = value;
                    read(link::ETHERNET, &data);
                }
            }
        }
        // A name that points at itself.
        let circle = "00 00 01 00 00 01 00 00 00 00 00 00 c0 0c 00 01 00 01";
        let data = pack(false, (5000, 53), &read_hex(circle).unwrap());
        assert_eq!(read(link::ETHERNET, &data).protocol, "UDP");
    }
}
