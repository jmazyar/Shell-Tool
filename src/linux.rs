//! Puts together commands that are hard to remember.

use crate::files::quoted;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Task {
    Find,
    Search,
    Pack,
    Copy,
    Rights,
    Plan,
}

impl Task {
    pub const ALL: [Self; 6] = [
        Self::Find,
        Self::Search,
        Self::Pack,
        Self::Copy,
        Self::Rights,
        Self::Plan,
    ];

    pub fn title(self) -> &'static str {
        match self {
            Self::Find => "Find files",
            Self::Search => "Search in files",
            Self::Pack => "Pack and unpack",
            Self::Copy => "Copy and back up",
            Self::Rights => "Permissions",
            Self::Plan => "Planned job",
        }
    }

    /// The program behind it.
    pub fn program(self) -> &'static str {
        match self {
            Self::Find => "find",
            Self::Search => "grep",
            Self::Pack => "tar, zip",
            Self::Copy => "rsync",
            Self::Rights => "chmod, chown",
            Self::Plan => "cron",
        }
    }
}

pub const TYPES: &[&str] = &["Files and folders", "Only files", "Only folders"];
pub const THEN: &[&str] = &["List them", "List with size and time", "Delete them"];
pub const PACK: &[&str] = &["Pack", "Unpack", "List what is in it"];
pub const EVERY: &[&str] = &[
    "Minutes",
    "Hour",
    "Day",
    "Week",
    "Month",
    "Start of the computer",
];
pub const DAYS: &[&str] = &[
    "Monday",
    "Tuesday",
    "Wednesday",
    "Thursday",
    "Friday",
    "Saturday",
    "Sunday",
];

/// What is filled in. Texts, because they are typed.
#[derive(Clone, Debug)]
pub struct Linux {
    pub task: Task,
    /// With `sudo` before it.
    pub root: bool,
    pub folder: String,
    pub name: String,
    pub types: String,
    pub larger: String,
    pub changed: String,
    pub older: String,
    pub then: String,
    pub text: String,
    pub any_case: bool,
    pub whole_words: bool,
    pub plain_text: bool,
    pub only_names: bool,
    pub pack: String,
    pub archive: String,
    pub items: String,
    pub skip: String,
    pub from: String,
    pub to: String,
    pub port: String,
    pub equal: bool,
    pub try_first: bool,
    pub compress: bool,
    pub contents: bool,
    pub path: String,
    /// Read, write, and use, for the owner, the group, and others.
    pub rights: [bool; 9],
    pub inside: bool,
    pub owner: String,
    pub every: String,
    pub minutes: String,
    pub time: String,
    pub day: String,
    pub date: String,
    pub command: String,
    pub log: String,
}

impl Default for Linux {
    fn default() -> Self {
        let text = |text: &str| text.to_owned();
        let rights = [true, true, false, true, false, false, true, false, false];
        Self {
            task: Task::Find,
            root: false,
            folder: text("."),
            name: String::new(),
            types: text(TYPES[0]),
            larger: String::new(),
            changed: String::new(),
            older: String::new(),
            then: text(THEN[0]),
            text: String::new(),
            any_case: true,
            whole_words: false,
            plain_text: true,
            only_names: false,
            pack: text(PACK[0]),
            archive: text("backup.tar.gz"),
            items: String::new(),
            skip: String::new(),
            from: String::new(),
            to: String::new(),
            port: String::new(),
            equal: false,
            try_first: true,
            compress: false,
            contents: true,
            path: String::new(),
            rights,
            inside: false,
            owner: String::new(),
            every: text(EVERY[2]),
            minutes: text("15"),
            time: text("03:00"),
            day: text(DAYS[0]),
            date: text("1"),
            command: String::new(),
            log: String::new(),
        }
    }
}

/// Quotes a path, but not the `~` that stands for the home folder.
fn path(text: &str) -> String {
    let text = text.trim();
    match text.strip_prefix("~/") {
        Some("") => "~/".to_owned(),
        Some(rest) => format!("~/{}", quoted(rest)),
        None if text == "~" => text.to_owned(),
        // Otherwise it would be an option.
        None if text.starts_with('-') => quoted(&format!("./{text}")),
        None => quoted(text),
    }
}

/// `user@host:folder` as a whole, with a `~` that the other side fills in.
fn place(text: &str) -> String {
    match text.trim().split_once(':') {
        Some((host, folder)) if !host.contains('/') => format!("{}:{}", quoted(host), path(folder)),
        _ => path(text),
    }
}

fn number(text: &str, least: u32, most: u32) -> Option<u32> {
    let number = text.trim().parse().ok()?;
    (least..=most).contains(&number).then_some(number)
}

/// Lines, or one line of names.
fn list(text: &str) -> impl Iterator<Item = &str> {
    text.lines().map(str::trim).filter(|line| !line.is_empty())
}

impl Linux {
    fn is(&self, value: &str, all: &[&str], index: usize) -> bool {
        value == all[index]
    }

    /// Whether it deletes or replaces something.
    pub fn is_careful(&self) -> bool {
        match self.task {
            Task::Find => self.is(&self.then, THEN, 2),
            Task::Copy => self.equal && !self.try_first,
            Task::Rights => self.inside,
            _ => false,
        }
    }

    /// The number for `chmod`.
    pub fn mode(&self) -> String {
        let digit = |three: &[bool]| three.iter().fold(0, |sum, on| sum * 2 + u8::from(*on));
        self.rights
            .chunks(3)
            .map(|three| digit(three).to_string())
            .collect()
    }

    /// The command, or what is missing or wrong.
    pub fn write(&self) -> Result<String, &'static str> {
        let command = match self.task {
            Task::Find => self.find(),
            Task::Search => self.search(),
            Task::Pack => self.pack(),
            Task::Copy => self.copy(),
            Task::Rights => self.rights(),
            Task::Plan => return self.plan(),
        }?;
        if self.root {
            return Ok(command
                .split(" && ")
                .map(|part| format!("sudo {part}"))
                .collect::<Vec<_>>()
                .join(" && "));
        }
        Ok(command)
    }

    fn find(&self) -> Result<String, &'static str> {
        let folder = if self.folder.trim().is_empty() {
            "."
        } else {
            &self.folder
        };
        let mut command = format!("find {}", path(folder));
        let delete = self.is(&self.then, THEN, 2);
        if self.is(&self.types, TYPES, 1) || delete {
            command += " -type f";
        } else if self.is(&self.types, TYPES, 2) {
            command += " -type d";
        }
        let mut limited = false;
        if !self.name.trim().is_empty() {
            command += &format!(" -iname {}", quoted(self.name.trim()));
            limited = true;
        }
        if !self.larger.trim().is_empty() {
            let size = number(&self.larger, 0, 100_000_000).ok_or("The size is a number of MB.")?;
            command += &format!(" -size +{size}M");
            limited = true;
        }
        for (text, sign) in [(&self.changed, '-'), (&self.older, '+')] {
            if !text.trim().is_empty() {
                let days = number(text, 1, 100_000).ok_or("The age is a number of days.")?;
                command += &format!(" -mtime {sign}{days}");
                limited = true;
            }
        }
        if delete {
            if !limited {
                return Err("Say which files to delete: with a name, a size, or an age.");
            }
            command += " -delete";
        } else if self.is(&self.then, THEN, 1) {
            command += " -exec ls -lhd {} +";
        }
        Ok(command)
    }

    fn search(&self) -> Result<String, &'static str> {
        if self.text.is_empty() {
            return Err("Enter the text to look for.");
        }
        let mut letters = "-r".to_owned();
        for (on, letter) in [
            (!self.only_names, 'n'),
            (self.any_case, 'i'),
            (self.whole_words, 'w'),
            (self.only_names, 'l'),
            (self.plain_text, 'F'),
        ] {
            if on {
                letters.push(letter);
            }
        }
        let mut command = format!("grep {letters}");
        if !self.name.trim().is_empty() {
            command += &format!(" --include={}", quoted(self.name.trim()));
        }
        for skip in list(&self.skip) {
            command += &format!(" --exclude-dir={}", quoted(skip));
        }
        let folder = if self.folder.trim().is_empty() {
            "."
        } else {
            &self.folder
        };
        Ok(format!(
            "{command} -e {} {}",
            quoted(&self.text),
            path(folder)
        ))
    }

    fn pack(&self) -> Result<String, &'static str> {
        if self.archive.trim().is_empty() {
            return Err("Enter the name of the archive.");
        }
        let archive = path(&self.archive);
        let zip = self.archive.trim().to_lowercase().ends_with(".zip");
        if self.is(&self.pack, PACK, 2) {
            return Ok(if zip {
                format!("unzip -l {archive}")
            } else {
                format!("tar -tvf {archive}")
            });
        }
        if self.is(&self.pack, PACK, 1) {
            let folder = self.to.trim();
            if folder.is_empty() {
                return Ok(if zip {
                    format!("unzip {archive}")
                } else {
                    format!("tar -xf {archive}")
                });
            }
            let folder = path(folder);
            return Ok(if zip {
                format!("unzip {archive} -d {folder}")
            } else {
                format!("mkdir -p {folder} && tar -xf {archive} -C {folder}")
            });
        }
        let items: Vec<_> = list(&self.items).map(path).collect();
        if items.is_empty() {
            return Err("Enter the files or folders to pack, one in each line.");
        }
        let items = items.join(" ");
        if zip {
            let skip: String = list(&self.skip)
                .map(|skip| format!(" {}", quoted(&format!("*{skip}*"))))
                .collect();
            let skip = if skip.is_empty() {
                skip
            } else {
                format!(" -x{skip}")
            };
            return Ok(format!("zip -r {archive} {items}{skip}"));
        }
        // `a` finds the kind of compression by the name.
        let skip: String = list(&self.skip)
            .map(|skip| format!(" --exclude={}", quoted(skip)))
            .collect();
        Ok(format!("tar{skip} -caf {archive} {items}"))
    }

    fn copy(&self) -> Result<String, &'static str> {
        if self.from.trim().is_empty() || self.to.trim().is_empty() {
            return Err("Enter from where and to where to copy.");
        }
        let mut command = "rsync -avh".to_owned();
        if self.compress {
            command.push('z');
        }
        command += " --progress";
        if self.try_first {
            command += " --dry-run";
        }
        if self.equal {
            command += " --delete";
        }
        for skip in list(&self.skip) {
            command += &format!(" --exclude={}", quoted(skip));
        }
        if !self.port.trim().is_empty() {
            let port = number(&self.port, 1, 65535).ok_or("The port is a number up to 65535.")?;
            command += &format!(" -e 'ssh -p {port}'");
        }
        let mut from = self.from.trim().trim_end_matches('/').to_owned();
        if self.contents || from.is_empty() {
            from.push('/');
        }
        Ok(format!("{command} {} {}", place(&from), place(&self.to)))
    }

    fn rights(&self) -> Result<String, &'static str> {
        if self.path.trim().is_empty() {
            return Err("Enter a file or folder.");
        }
        if self.inside
            && matches!(
                self.path.trim().trim_end_matches('/'),
                "" | "/etc" | "/usr" | "/var" | "/bin" | "/lib"
            )
        {
            return Err("This would break the system.");
        }
        let at = path(&self.path);
        let owner = self.owner.trim();
        let mode = if self.inside {
            // Folders need the right to be used wherever they can be read.
            // Files keep theirs.
            let three = |rights: &[bool]| -> String {
                let letters = [
                    (rights[0], 'r'),
                    (rights[1], 'w'),
                    (rights[0] || rights[2], 'X'),
                ];
                letters
                    .iter()
                    .filter(|(on, _)| *on)
                    .map(|(_, letter)| letter)
                    .collect()
            };
            let who = ["u", "g", "o"].iter().zip(self.rights.chunks(3));
            let parts: Vec<_> = who
                .map(|(who, rights)| format!("{who}={}", three(rights)))
                .collect();
            format!("chmod -R {} {at}", parts.join(","))
        } else {
            format!("chmod {} {at}", self.mode())
        };
        if owner.is_empty() {
            return Ok(mode);
        }
        let deep = if self.inside { " -R" } else { "" };
        Ok(format!("chown{deep} {} {at} && {mode}", quoted(owner)))
    }

    /// The five parts of a line for cron.
    fn times(&self) -> Result<String, &'static str> {
        let wrong = "The time is like 03:00.";
        let (hour, minute) = self.time.split_once(':').ok_or(wrong)?;
        let clock = number(hour, 0, 23).zip(number(minute, 0, 59));
        Ok(match EVERY.iter().position(|every| *every == self.every) {
            Some(0) => {
                // Others would start again with each hour, at uneven times.
                let minutes = number(&self.minutes, 1, 30).filter(|minutes| 60 % minutes == 0);
                format!(
                    "*/{} * * * *",
                    minutes.ok_or(
                        "The minutes must be a part of an hour, such as 5, 10, 15, or 30."
                    )?
                )
            }
            Some(1) => "0 * * * *".to_owned(),
            Some(5) => "@reboot".to_owned(),
            every => {
                let (hour, minute) = clock.ok_or(wrong)?;
                match every {
                    Some(3) => {
                        let day = DAYS.iter().position(|day| *day == self.day).unwrap_or(0) + 1;
                        format!("{minute} {hour} * * {}", day % 7)
                    }
                    Some(4) => {
                        let date = number(&self.date, 1, 28)
                            .ok_or("The day is a number up to 28, which every month has.")?;
                        format!("{minute} {hour} {date} * *")
                    }
                    _ => format!("{minute} {hour} * * *"),
                }
            }
        })
    }

    /// The line for the table of cron.
    pub fn cron_line(&self) -> Result<String, &'static str> {
        let command = self.command.trim();
        if command.is_empty() {
            return Err("Enter the command to run.");
        }
        if command.contains('\n') {
            return Err("The command must be one line. Put more of them in a script.");
        }
        let mut line = format!("{} {command}", self.times()?);
        if !self.log.trim().is_empty() {
            line += &format!(" >> {} 2>&1", path(&self.log));
        }
        // A bare one is the end of the line for cron.
        Ok(line.replace('%', "\\%"))
    }

    fn plan(&self) -> Result<String, &'static str> {
        let line = quoted(&self.cron_line()?);
        let sudo = if self.root { "sudo " } else { "" };
        // The other jobs stay.
        Ok(format!(
            "({sudo}crontab -l 2>/dev/null; printf '%s\\n' {line}) | {sudo}crontab -"
        ))
    }

    /// What to know about the command.
    pub fn about(&self) -> &'static str {
        match self.task {
            Task::Find if self.is_careful() => {
                "This deletes at once, and without asking. List them first."
            }
            Task::Find => {
                "In a name, * stands for any text, as in *.log. Capital letters do not matter."
            }
            Task::Search if self.plain_text => "The text is taken as it is.",
            Task::Search => "The text is a pattern: . is any character, and .* any text.",
            Task::Pack => {
                "The end of the name says how it is packed: .tar.gz, .tar.xz, .tar.zst, or .zip."
            }
            Task::Copy if self.try_first => {
                "This only shows what it would do. Take that out when it looks right."
            }
            Task::Copy if self.equal => {
                "This deletes everything in the target that is not in the source."
            }
            Task::Copy => {
                "Only what differs is copied. One side can be another computer, as user@host:folder."
            }
            Task::Rights if self.inside => {
                "Files can only be run if they could be before. Folders can be opened by all who can read them."
            }
            Task::Rights => "To open a folder, the right to run is needed.",
            Task::Plan => {
                "This adds a line to the planned jobs of the user. crontab -l lists them, and crontab -e changes them."
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn with(task: Task, change: impl FnOnce(&mut Linux)) -> Result<String, &'static str> {
        let mut linux = Linux {
            task,
            ..Linux::default()
        };
        change(&mut linux);
        linux.write()
    }

    #[test]
    fn writes_commands() {
        let find = with(Task::Find, |l| {
            l.folder = "~/my files".into();
            l.name = "*.log".into();
            l.older = "30".into();
            l.then = THEN[2].into();
        });
        assert_eq!(
            find.unwrap(),
            "find ~/'my files' -type f -iname '*.log' -mtime +30 -delete"
        );
        assert!(with(Task::Find, |l| l.then = THEN[2].into()).is_err());
        let copy = with(Task::Copy, |l| {
            l.from = "/srv/data".into();
            l.to = "me@box:~/copy of it".into();
            l.equal = true;
            l.port = "2222".into();
        });
        assert_eq!(
            copy.unwrap(),
            "rsync -avh --progress --dry-run --delete -e 'ssh -p 2222' /srv/data/ me@box:~/'copy of it'"
        );
        let rights = with(Task::Rights, |l| {
            l.path = "/srv/www".into();
            l.owner = "www-data:".into();
            l.inside = true;
            l.root = true;
        });
        assert_eq!(
            rights.unwrap(),
            "sudo chown -R www-data: /srv/www && sudo chmod -R u=rwX,g=rX,o=rX /srv/www"
        );
        assert_eq!(
            with(Task::Rights, |l| l.path = "-x".into()).unwrap(),
            "chmod 644 ./-x"
        );
        let system = |l: &mut Linux| (l.path, l.inside) = ("/etc/".into(), true);
        assert!(with(Task::Rights, system).is_err());
    }

    #[test]
    fn plans_jobs() {
        let line = |change: &dyn Fn(&mut Linux)| {
            let mut linux = Linux {
                command: "date +%F".into(),
                ..Linux::default()
            };
            change(&mut linux);
            linux.cron_line()
        };
        assert_eq!(line(&|_| {}).unwrap(), "0 3 * * * date +\\%F");
        assert_eq!(
            line(&|l| l.every = EVERY[0].into()).unwrap(),
            "*/15 * * * * date +\\%F"
        );
        let sunday = |l: &mut Linux| (l.every, l.day) = (EVERY[3].into(), DAYS[6].into());
        assert_eq!(line(&sunday).unwrap(), "0 3 * * 0 date +\\%F");
        assert_eq!(
            line(&|l| l.every = EVERY[5].into()).unwrap(),
            "@reboot date +\\%F"
        );
        assert!(line(&|l| l.time = "25:00".into()).is_err());
        assert!(line(&|l| (l.every, l.minutes) = (EVERY[0].into(), "7".into())).is_err());
    }

    /// Runs them on files with difficult names.
    #[cfg(target_os = "linux")]
    #[test]
    fn commands_work() {
        let folder = tempfile::tempdir().unwrap();
        let at = folder.path();
        std::fs::create_dir_all(at.join("it's/sub dir")).unwrap();
        std::fs::write(at.join("it's/a $HOME.txt"), "one\nTwo 'x'\n").unwrap();
        std::fs::write(at.join("it's/sub dir/b.log"), "three\n").unwrap();
        let run = |command: Result<String, &'static str>| {
            let command = command.unwrap();
            let done = std::process::Command::new("sh")
                .args(["-c", &command])
                .current_dir(at)
                .output()
                .unwrap();
            let error = String::from_utf8_lossy(&done.stderr).into_owned();
            assert!(done.status.success(), "{command}: {error}");
            String::from_utf8(done.stdout).unwrap()
        };
        let found = run(with(Task::Find, |l| {
            l.folder = "it's".into();
            l.name = "*$home*".into();
        }));
        assert_eq!(found, "it's/a $HOME.txt\n");
        let found = run(with(Task::Search, |l| l.text = "two 'X'".into()));
        assert_eq!(found, "./it's/a $HOME.txt:2:Two 'x'\n");
        run(with(Task::Pack, |l| {
            l.items = "it's\n".into();
            l.skip = "*.log".into();
        }));
        run(with(Task::Pack, |l| {
            l.pack = PACK[1].into();
            l.to = "new one".into();
        }));
        assert!(at.join("new one/it's/a $HOME.txt").exists());
        assert!(!at.join("new one/it's/sub dir/b.log").exists());
        run(with(Task::Rights, |l| {
            l.path = "it's".into();
            l.inside = true;
            l.rights = [true, true, false, false, false, false, false, false, false];
        }));
        use std::os::unix::fs::PermissionsExt;
        let mode = |path: &str| {
            std::fs::metadata(at.join(path))
                .unwrap()
                .permissions()
                .mode()
                & 0o777
        };
        assert_eq!(
            (mode("it's/sub dir"), mode("it's/a $HOME.txt")),
            (0o700, 0o600)
        );
        run(with(Task::Find, |l| {
            l.name = "*.log".into();
            l.then = THEN[2].into();
        }));
        assert!(!at.join("it's/sub dir/b.log").exists());
    }
}
