//! Writes a playbook that sets up servers with Ansible.

use crate::yaml::{Writer, lines, pairs, quoted, text};

pub const STATES: &[&str] = &["Install", "Bring to the newest version", "Remove"];

#[derive(Clone, Debug, PartialEq)]
pub struct Playbook {
    pub name: String,
    /// A group or a host of the inventory.
    pub hosts: String,
    pub root: bool,
    /// Bring all packages up to date.
    pub update: bool,
    pub packages: String,
    /// What to do with the packages.
    pub packages_state: String,
    /// Such as `app=ssh-ed25519 AAAA…`, one in each line.
    pub users: String,
    pub folders: String,
    /// Such as `files/app.conf=/etc/app/app.conf`.
    pub files: String,
    /// Such as `https://…/app.git=/opt/app`.
    pub repositories: String,
    pub services: String,
    pub commands: String,
    /// Those to open in the firewall. Without any, it is left alone.
    pub ports: String,
}

impl Default for Playbook {
    fn default() -> Self {
        let s = str::to_owned;
        Self {
            name: s("Set up the servers"),
            hosts: s("all"),
            root: true,
            update: false,
            packages: s("nginx"),
            packages_state: s(STATES[0]),
            users: String::new(),
            folders: String::new(),
            files: String::new(),
            repositories: String::new(),
            services: s("nginx"),
            commands: String::new(),
            ports: String::new(),
        }
    }
}

/// The task for one line of a field.
fn task(out: &mut Writer, name: &str, module: &str) {
    out.blank();
    out.line(2, format!("- name: {}", text(name)));
    out.line(3, format!("{module}:"));
}

/// Such as `80` or `60000:61000/udp`, as a port and its protocol.
fn port(line: &str) -> Option<(&str, &str)> {
    let (port, protocol) = line.split_once('/').unwrap_or((line, "tcp"));
    let fits = |port: &str| port.parse::<u16>().is_ok_and(|port| port > 0);
    let fine = port.splitn(2, ':').all(fits) && matches!(protocol, "tcp" | "udp");
    fine.then_some((port, protocol))
}

impl Playbook {
    fn ports(&self) -> impl Iterator<Item = &str> {
        let parts = self.ports.split([',', ' ', '\n']);
        parts.map(str::trim).filter(|part| !part.is_empty())
    }

    pub fn problems(&self) -> Vec<String> {
        let mut problems = Vec::new();
        if self.hosts.trim().is_empty() {
            problems.push("Enter a group or a host of the inventory, or all.".to_owned());
        }
        for (label, field) in [("Files", &self.files), ("Repositories", &self.repositories)] {
            if pairs(field).any(|(from, to)| from.is_empty() || !to.starts_with('/')) {
                problems.push(format!(
                    "{label}: write where from and where to, such as from=/full/path"
                ));
            }
        }
        if lines(&self.folders).any(|folder| !folder.starts_with('/')) {
            problems.push("Folders need their full path, such as /opt/app".to_owned());
        }
        if pairs(&self.users).any(|(name, key)| {
            name.is_empty() || name.contains(' ') || !key.is_empty() && !key.contains(' ')
        }) {
            problems.push("Users: write name=public key, or only the name".to_owned());
        }
        if self.ports().any(|line| port(line).is_none()) {
            problems.push("Write ports as numbers, such as 80, 443, 53/udp".to_owned());
        }
        let changes = self.update
            || [
                &self.packages,
                &self.users,
                &self.folders,
                &self.files,
                &self.repositories,
                &self.services,
                &self.commands,
                &self.ports,
            ]
            .iter()
            .any(|field| !field.trim().is_empty());
        if !changes {
            problems.push("There is nothing to do yet.".to_owned());
        }
        problems
    }

    pub fn write(&self) -> String {
        let mut out = Writer::default();
        out.line(0, "---");
        let name = match self.name.trim() {
            "" => "Set up the servers",
            name => name,
        };
        out.line(0, format!("- name: {}", text(name)));
        out.line(1, format!("hosts: {}", text(self.hosts.trim())));
        if self.root {
            out.line(1, "become: true");
        }
        let mut tasks = Writer::default();
        self.packages(&mut tasks);
        self.users(&mut tasks);
        self.files(&mut tasks);
        self.services(&mut tasks);
        self.firewall(&mut tasks);
        let tasks = tasks.finish();
        let mut text = out.finish();
        if tasks.is_empty() {
            text.push_str("  tasks: []\n");
        } else {
            text.push_str("\n  tasks:\n");
            text.push_str(tasks.trim_start_matches('\n'));
        }
        text.push_str(&self.handlers());
        text
    }

    fn packages(&self, out: &mut Writer) {
        if self.update {
            task(
                out,
                "Bring all packages up to date on Debian and Ubuntu",
                "ansible.builtin.apt",
            );
            out.line(4, "update_cache: true");
            out.line(4, "upgrade: dist");
            out.line(3, "when: ansible_facts['os_family'] == \"Debian\"");
            task(
                out,
                "Bring all packages up to date on Red Hat and Fedora",
                "ansible.builtin.dnf",
            );
            out.line(4, "name: \"*\"");
            out.line(4, "state: latest");
            out.line(3, "when: ansible_facts['os_family'] == \"RedHat\"");
        }
        let mut packages = lines(&self.packages).peekable();
        if packages.peek().is_none() {
            return;
        }
        let state = STATES
            .iter()
            .position(|state| *state == self.packages_state)
            .unwrap_or(0);
        let install = state != 2;
        if install && !self.update {
            task(
                out,
                "Read the list of packages on Debian and Ubuntu",
                "ansible.builtin.apt",
            );
            out.line(4, "update_cache: true");
            out.line(4, "cache_valid_time: 3600");
            out.line(3, "when: ansible_facts['os_family'] == \"Debian\"");
        }
        let name = if install {
            "Install packages"
        } else {
            "Remove packages"
        };
        task(out, name, "ansible.builtin.package");
        out.line(4, "name:");
        for package in packages {
            out.line(5, format!("- {}", text(package)));
        }
        out.line(
            4,
            format!("state: {}", ["present", "latest", "absent"][state]),
        );
    }

    fn users(&self, out: &mut Writer) {
        for (name, key) in pairs(&self.users) {
            task(out, &format!("Add the user {name}"), "ansible.builtin.user");
            out.line(4, format!("name: {}", text(name)));
            out.line(4, "shell: /bin/bash");
            if !key.is_empty() {
                task(
                    out,
                    &format!("Let {name} sign in with a key"),
                    "ansible.posix.authorized_key",
                );
                out.line(4, format!("user: {}", text(name)));
                out.line(4, format!("key: {}", quoted(key)));
            }
        }
    }

    fn files(&self, out: &mut Writer) {
        for folder in lines(&self.folders) {
            task(
                out,
                &format!("Make the folder {folder}"),
                "ansible.builtin.file",
            );
            out.line(4, format!("path: {}", text(folder)));
            out.line(4, "state: directory");
            out.line(4, "mode: \"0755\"");
        }
        for (from, to) in pairs(&self.repositories) {
            task(out, &format!("Get the files of {to}"), "ansible.builtin.git");
            out.line(4, format!("repo: {}", text(from)));
            out.line(4, format!("dest: {}", text(to)));
            out.line(4, "version: HEAD");
        }
        for (from, to) in pairs(&self.files) {
            let (what, module) = if from.ends_with(".j2") {
                ("Fill in", "ansible.builtin.template")
            } else {
                ("Copy", "ansible.builtin.copy")
            };
            task(out, &format!("{what} {to}"), module);
            out.line(4, format!("src: {}", text(from)));
            out.line(4, format!("dest: {}", text(to)));
            out.line(4, "mode: \"0644\"");
            if lines(&self.services).next().is_some() {
                out.line(3, "notify: Restart the services");
            }
        }
    }

    fn services(&self, out: &mut Writer) {
        for command in lines(&self.commands) {
            task(out, &format!("Run {command}"), "ansible.builtin.shell");
            out.line(4, format!("cmd: {}", text(command)));
        }
        for service in lines(&self.services) {
            task(
                out,
                &format!("Start {service}, now and with the system"),
                "ansible.builtin.service",
            );
            out.line(4, format!("name: {}", text(service)));
            out.line(4, "state: started");
            out.line(4, "enabled: true");
        }
    }

    /// With `ufw`, so for Debian and Ubuntu.
    fn firewall(&self, out: &mut Writer) {
        let mut ports = self.ports().filter_map(port).peekable();
        if ports.peek().is_none() {
            return;
        }
        task(out, "Install the firewall", "ansible.builtin.package");
        out.line(4, "name: ufw");
        out.line(4, "state: present");
        // Before it is turned on, or nobody gets in again.
        task(out, "Keep SSH open", "community.general.ufw");
        out.line(4, "rule: allow");
        out.line(4, "port: \"{{ ansible_port | default(22) }}\"");
        out.line(4, "proto: tcp");
        for (port, protocol) in ports {
            task(
                out,
                &format!("Open port {port} for {protocol}"),
                "community.general.ufw",
            );
            out.line(4, "rule: allow");
            out.line(4, format!("port: {}", quoted(port)));
            out.line(4, format!("proto: {protocol}"));
        }
        task(out, "Turn the firewall on", "community.general.ufw");
        out.line(4, "state: enabled");
        out.line(4, "policy: deny");
        out.line(4, "direction: incoming");
    }

    fn handlers(&self) -> String {
        let mut services = lines(&self.services).peekable();
        if services.peek().is_none() || pairs(&self.files).next().is_none() {
            return String::new();
        }
        let mut out = Writer::default();
        out.blank();
        out.line(1, "handlers:");
        out.line(2, "- name: Restart the services");
        out.line(3, "ansible.builtin.service:");
        out.line(4, "name: \"{{ item }}\"");
        out.line(4, "state: restarted");
        out.line(3, "loop:");
        for service in services {
            out.line(4, format!("- {}", text(service)));
        }
        out.finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::assist::{FileKind, check};
    use yaml_rust2::YamlLoader;

    #[test]
    fn writes_a_playbook() {
        let s = str::to_owned;
        let playbook = Playbook {
            update: true,
            users: s("deploy=ssh-ed25519 AAAA me@pc\nguest"),
            folders: s("/opt/app"),
            files: s("files/app.conf=/etc/app.conf\nsite.j2=/etc/site"),
            repositories: s("https://example.com/app.git=/opt/app"),
            commands: s("echo \"a: b\" > /tmp/x"),
            ports: s("80, 443 60000:61000/udp"),
            ..Playbook::default()
        };
        assert_eq!(playbook.problems(), [""; 0]);
        let text = playbook.write();
        assert_eq!(FileKind::of("playbook.yml", &text), FileKind::Ansible);
        assert_eq!(check(FileKind::Ansible, &text), [], "{text}");
        let files = YamlLoader::load_from_str(&text).unwrap();
        let play = &files[0][0];
        let tasks = play["tasks"].as_vec().unwrap();
        // Packages 3, users 3, folder, repository, files 2, command, service,
        // and firewall 6.
        assert_eq!(tasks.len(), 18, "{text}");
        assert_eq!(
            tasks[10]["ansible.builtin.shell"]["cmd"].as_str(),
            Some("echo \"a: b\" > /tmp/x")
        );
        assert_eq!(play["handlers"].as_vec().map(Vec::len), Some(1));
        // The port of SSH is open before the rest is closed.
        assert!(text.find("Keep SSH open") < text.find("state: enabled"));
    }

    #[test]
    fn finds_problems() {
        let s = str::to_owned;
        let empty = Playbook {
            packages: String::new(),
            services: String::new(),
            ..Playbook::default()
        };
        assert_eq!(empty.problems().len(), 1);
        assert_eq!(check(FileKind::Ansible, &empty.write()), []);
        let wrong = Playbook {
            hosts: String::new(),
            files: s("app.conf"),
            folders: s("app"),
            users: s("a b"),
            ports: s("80, 70000"),
            ..Playbook::default()
        };
        assert_eq!(wrong.problems().len(), 5);
        assert_eq!(port("0"), None);
        assert_eq!(port("80:90:100"), None);
        assert_eq!(port("53/udp"), Some(("53", "udp")));
    }
}
