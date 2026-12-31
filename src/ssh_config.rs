//! Reads the connections in `~/.ssh/config`. The file is never changed.

use crate::profile::{Kind, Profile};

/// The connections in the text. Those that go through another one are given
/// its number in this list, from 1, as the `jump`.
pub fn read(text: &str) -> Vec<Profile> {
    let mut profiles: Vec<Profile> = Vec::new();
    let mut jumps: Vec<String> = Vec::new();
    // Settings for all hosts, which come last and fill what is missing.
    let mut general = Profile::default();
    // Those that the lines are for. Without any, they are for all.
    let mut current = Vec::new();
    let mut skip = false;
    for line in text.lines().map(str::trim) {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((key, value)) = line.split_once(|c: char| c.is_whitespace() || c == '=') else {
            continue;
        };
        let value = value.trim_start_matches(|c: char| c.is_whitespace() || c == '=');
        let plain = value.trim_matches('"').to_owned();
        match key.to_ascii_lowercase().as_str() {
            "host" => {
                current.clear();
                let names: Vec<_> = value
                    .split_whitespace()
                    .map(|n| n.trim_matches('"'))
                    .collect();
                skip = !names.contains(&"*");
                for name in names.iter().filter(|name| !name.contains(['*', '?', '!'])) {
                    skip = false;
                    current.push(profiles.len());
                    jumps.push(String::new());
                    profiles.push(Profile {
                        id: profiles.len() as u64 + 1,
                        name: (*name).to_owned(),
                        kind: Kind::Ssh,
                        port: 0,
                        ..Profile::default()
                    });
                }
                continue;
            }
            "match" => {
                current.clear();
                skip = true;
                continue;
            }
            _ if skip => continue,
            _ => {}
        }
        let set = |profile: &mut Profile, jump: Option<&mut String>| {
            // The first value counts, as in OpenSSH.
            let put = |field: &mut String| {
                if field.is_empty() {
                    field.clone_from(&plain);
                }
            };
            match key.to_ascii_lowercase().as_str() {
                "hostname" => put(&mut profile.host),
                "user" => put(&mut profile.user),
                "identityfile" => put(&mut profile.key),
                "port" if profile.port == 0 => profile.port = plain.parse().unwrap_or(0),
                "proxyjump" if plain != "none" => {
                    if let Some(jump) = jump {
                        put(jump);
                    }
                }
                "localforward" => {
                    let mut parts = plain.split_whitespace();
                    if let (Some(from), Some(to)) = (parts.next(), parts.next()) {
                        profile.forwards.push_str(&format!("{from}:{to}\n"));
                    }
                }
                "dynamicforward" => profile.forwards.push_str(&format!("socks {plain}\n")),
                _ => {}
            }
        };
        if current.is_empty() {
            if general.port == 22 {
                general.port = 0;
            }
            set(&mut general, None);
        }
        for &index in &current {
            set(&mut profiles[index], Some(&mut jumps[index]));
        }
    }
    let numbers: Vec<_> = profiles.iter().map(|p| (p.name.clone(), p.id)).collect();
    for (profile, jump) in profiles.iter_mut().zip(jumps) {
        let fill = |field: &mut String, other: &String| {
            if field.is_empty() {
                field.clone_from(other);
            }
        };
        fill(&mut profile.user, &general.user);
        fill(&mut profile.key, &general.key);
        if profile.host.is_empty() {
            profile.host.clone_from(&profile.name);
        }
        profile.host = profile.host.replace("%h", &profile.name);
        if profile.port == 0 {
            profile.port = if general.port == 0 { 22 } else { general.port };
        }
        // Ones that this app does not know are left out.
        if crate::ssh::forwards(&profile.forwards).is_err() {
            profile.forwards.clear();
        }
        let known = numbers.iter().find(|(name, _)| *name == jump);
        profile.jump = known.map(|(_, id)| *id).filter(|id| *id != profile.id);
    }
    profiles
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_connections() {
        let text = "\
# mine
Host bastion
  HostName=bastion.example
  Port 2222
Host web db *.internal
  HostName %h.internal
  User deploy
  ProxyJump bastion
  LocalForward 8080 localhost:80
Match user x
  User wrong
Host *
  User me
  IdentityFile ~/.ssh/id_ed25519
";
        let profiles = read(text);
        let names: Vec<_> = profiles.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, ["bastion", "web", "db"]);
        assert_eq!((profiles[0].port, profiles[0].user.as_str()), (2222, "me"));
        assert_eq!(profiles[1].host, "web.internal");
        assert_eq!(
            (profiles[1].jump, profiles[1].user.as_str()),
            (Some(1), "deploy")
        );
        assert_eq!(profiles[1].forwards, "8080:localhost:80\n");
        assert_eq!(
            (profiles[2].port, profiles[2].key.as_str()),
            (22, "~/.ssh/id_ed25519")
        );
    }
}
