//! Writes files for Docker Compose.

use crate::yaml::{Writer, lines, pairs, quoted, text};
use std::collections::BTreeSet;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Service {
    pub name: String,
    pub image: String,
    /// These have one value in each line.
    pub ports: String,
    pub volumes: String,
    pub environment: String,
    pub command: String,
    /// A command that works when the service does.
    pub health: String,
    /// The names of services that start first.
    pub needs: String,
    pub memory: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Stack {
    pub name: String,
    pub services: Vec<Service>,
}

/// Services that are used often: name, image, ports, volumes, variables,
/// command, health check, and what else they need.
type Preset = [&'static str; 8];

pub const PRESETS: &[(&str, Preset)] = &[
    ("Empty service", ["app", "", "", "", "", "", "", ""]),
    (
        "nginx",
        [
            "web",
            "nginx:alpine",
            "8080:80",
            "./html:/usr/share/nginx/html:ro",
            "",
            "",
            "wget -qO- http://127.0.0.1/ || exit 1",
            "",
        ],
    ),
    (
        "Caddy",
        [
            "caddy",
            "caddy:2-alpine",
            "80:80\n443:443",
            "./Caddyfile:/etc/caddy/Caddyfile:ro\ncaddy-data:/data",
            "",
            "",
            "",
            "",
        ],
    ),
    (
        "Traefik",
        [
            "traefik",
            "traefik:v3",
            "80:80\n443:443",
            "/var/run/docker.sock:/var/run/docker.sock:ro\nletsencrypt:/letsencrypt",
            "",
            "--providers.docker=true --providers.docker.exposedbydefault=false --entrypoints.web.address=:80 --entrypoints.websecure.address=:443",
            "",
            "",
        ],
    ),
    (
        "PostgreSQL",
        [
            "postgres",
            "postgres:17-alpine",
            "",
            "postgres-data:/var/lib/postgresql/data",
            "POSTGRES_DB=app\nPOSTGRES_USER=app\nPOSTGRES_PASSWORD=${POSTGRES_PASSWORD:?}",
            "",
            "pg_isready -U app -d app",
            "",
        ],
    ),
    (
        "MariaDB",
        [
            "mariadb",
            "mariadb:11",
            "",
            "mariadb-data:/var/lib/mysql",
            "MARIADB_DATABASE=app\nMARIADB_USER=app\nMARIADB_PASSWORD=${MARIADB_PASSWORD:?}\nMARIADB_RANDOM_ROOT_PASSWORD=1",
            "",
            "healthcheck.sh --connect --innodb_initialized",
            "",
        ],
    ),
    (
        "MySQL",
        [
            "mysql",
            "mysql:8.4",
            "",
            "mysql-data:/var/lib/mysql",
            "MYSQL_DATABASE=app\nMYSQL_USER=app\nMYSQL_PASSWORD=${MYSQL_PASSWORD:?}\nMYSQL_RANDOM_ROOT_PASSWORD=1",
            "",
            "mysqladmin ping -h 127.0.0.1 --silent",
            "",
        ],
    ),
    (
        "Redis",
        [
            "redis",
            "redis:8-alpine",
            "",
            "redis-data:/data",
            "",
            "redis-server --appendonly yes",
            "redis-cli ping | grep -q PONG",
            "",
        ],
    ),
    (
        "MongoDB",
        [
            "mongodb",
            "mongo:8",
            "",
            "mongodb-data:/data/db",
            "MONGO_INITDB_ROOT_USERNAME=root\nMONGO_INITDB_ROOT_PASSWORD=${MONGO_PASSWORD:?}",
            "",
            "mongosh --quiet --eval 'db.adminCommand(\"ping\").ok' | grep -q 1",
            "",
        ],
    ),
    (
        "RabbitMQ",
        [
            "rabbitmq",
            "rabbitmq:4-management-alpine",
            "127.0.0.1:15672:15672",
            "rabbitmq-data:/var/lib/rabbitmq",
            "RABBITMQ_DEFAULT_USER=app\nRABBITMQ_DEFAULT_PASS=${RABBITMQ_PASSWORD:?}",
            "",
            "rabbitmq-diagnostics -q ping",
            "",
        ],
    ),
    (
        "Adminer",
        [
            "adminer",
            "adminer:latest",
            "127.0.0.1:8081:8080",
            "",
            "",
            "",
            "",
            "",
        ],
    ),
    (
        "WordPress",
        [
            "wordpress",
            "wordpress:latest",
            "8080:80",
            "wordpress-data:/var/www/html",
            "WORDPRESS_DB_HOST=mariadb\nWORDPRESS_DB_NAME=app\nWORDPRESS_DB_USER=app\nWORDPRESS_DB_PASSWORD=${MARIADB_PASSWORD:?}",
            "",
            "",
            "mariadb",
        ],
    ),
    (
        "Nextcloud",
        [
            "nextcloud",
            "nextcloud:stable",
            "8080:80",
            "nextcloud-data:/var/www/html",
            "POSTGRES_HOST=postgres\nPOSTGRES_DB=app\nPOSTGRES_USER=app\nPOSTGRES_PASSWORD=${POSTGRES_PASSWORD:?}\nREDIS_HOST=redis",
            "",
            "",
            "postgres\nredis",
        ],
    ),
    (
        "Gitea",
        [
            "gitea",
            "gitea/gitea:latest",
            "3000:3000\n2222:22",
            "gitea-data:/data",
            "",
            "",
            "",
            "",
        ],
    ),
    (
        "Prometheus",
        [
            "prometheus",
            "prom/prometheus:latest",
            "127.0.0.1:9090:9090",
            "./prometheus.yml:/etc/prometheus/prometheus.yml:ro\nprometheus-data:/prometheus",
            "",
            "",
            "",
            "",
        ],
    ),
    (
        "Grafana",
        [
            "grafana",
            "grafana/grafana:latest",
            "3000:3000",
            "grafana-data:/var/lib/grafana",
            "GF_SECURITY_ADMIN_PASSWORD=${GRAFANA_PASSWORD:?}",
            "",
            "",
            "",
        ],
    ),
    (
        "Uptime Kuma",
        [
            "uptime-kuma",
            "louislam/uptime-kuma:1",
            "3001:3001",
            "uptime-kuma-data:/app/data",
            "",
            "",
            "",
            "",
        ],
    ),
    (
        "Portainer",
        [
            "portainer",
            "portainer/portainer-ce:lts",
            "9443:9443",
            "/var/run/docker.sock:/var/run/docker.sock\nportainer-data:/data",
            "",
            "",
            "",
            "",
        ],
    ),
];

impl Stack {
    /// Adds a service, and those that it needs and that are missing.
    pub fn add(&mut self, title: &str) {
        let Some((_, preset)) = PRESETS.iter().find(|(name, _)| *name == title) else {
            return;
        };
        let [
            name,
            image,
            ports,
            volumes,
            environment,
            command,
            health,
            needs,
        ] = preset.map(str::to_owned);
        for need in lines(&needs) {
            if self.services.iter().all(|service| service.name != need) {
                let found = PRESETS.iter().find(|(_, preset)| preset[0] == need);
                if let Some((title, _)) = found {
                    self.add(title);
                }
            }
        }
        let mut own = name.clone();
        let mut number = 2;
        while self.services.iter().any(|service| service.name == own) {
            own = format!("{name}-{number}");
            number += 1;
        }
        self.services.push(Service {
            name: own,
            image,
            ports,
            volumes,
            environment,
            command,
            health,
            needs,
            memory: String::new(),
        });
    }

    /// What does not fit together.
    pub fn problems(&self) -> Vec<String> {
        let mut problems = Vec::new();
        let mut names = BTreeSet::new();
        let mut ports = BTreeSet::new();
        for service in &self.services {
            let name = &service.name;
            let fits = |c: char| c.is_ascii_alphanumeric() || "._-".contains(c);
            if name.is_empty() || !name.chars().all(fits) {
                problems.push(format!(
                    "The name {name:?} can only have letters, digits, and . _ -"
                ));
            }
            if !names.insert(name) {
                problems.push(format!("There are two services named {name}."));
            }
            if service.image.trim().is_empty() {
                problems.push(format!("{name} has no image."));
            }
            for port in lines(&service.ports) {
                let outside = port.rsplit_once(':').map_or(port, |(outside, _)| outside);
                if port.contains(':') && !ports.insert(outside) {
                    problems.push(format!("Port {outside} is used twice."));
                }
            }
            for need in lines(&service.needs) {
                if self.services.iter().all(|other| other.name != need) {
                    problems.push(format!("{name} needs {need}, which is not there."));
                }
            }
        }
        problems
    }

    pub fn write(&self) -> String {
        let mut out = Writer::default();
        out.value(0, "name", self.name.trim());
        out.line(0, "services:");
        let mut volumes = BTreeSet::new();
        for service in &self.services {
            out.line(1, format!("{}:", text(&service.name)));
            out.value(2, "image", service.image.trim());
            out.line(2, "restart: unless-stopped");
            // Ports are always in quotes: some would be read as a time.
            list(&mut out, "ports", lines(&service.ports).map(quoted));
            list(&mut out, "volumes", lines(&service.volumes).map(text));
            for volume in lines(&service.volumes) {
                let from = volume.split(':').next().unwrap_or_default();
                if volume.contains(':') && !from.starts_with(['/', '.', '~', '$']) {
                    volumes.insert(from);
                }
            }
            let mut first = true;
            for (name, value) in pairs(&service.environment) {
                if first {
                    out.line(2, "environment:");
                    first = false;
                }
                out.line(3, format!("{}: {}", text(name), quoted(value)));
            }
            out.value(2, "command", service.command.trim());
            let mut first = true;
            for need in lines(&service.needs) {
                if first {
                    out.line(2, "depends_on:");
                    first = false;
                }
                let other = self.services.iter().find(|other| other.name == need);
                let healthy = other.is_some_and(|other| !other.health.trim().is_empty());
                let state = if healthy {
                    "service_healthy"
                } else {
                    "service_started"
                };
                out.line(3, format!("{}:", text(need)));
                out.line(4, format!("condition: {state}"));
            }
            if !service.health.trim().is_empty() {
                // A dollar would be a variable of Compose.
                let test = quoted(&service.health.trim().replace('$', "$$"));
                out.line(2, "healthcheck:");
                out.line(3, format!("test: [\"CMD-SHELL\", {test}]"));
                out.line(3, "interval: 10s");
                out.line(3, "timeout: 5s");
                out.line(3, "retries: 5");
                out.line(3, "start_period: 30s");
            }
            if !service.memory.trim().is_empty() {
                out.line(2, "deploy:");
                out.line(3, "resources:");
                out.line(4, "limits:");
                out.value(5, "memory", service.memory.trim());
            }
        }
        if !volumes.is_empty() {
            out.blank();
            out.line(0, "volumes:");
            for volume in volumes {
                out.line(1, format!("{}:", text(volume)));
            }
        }
        out.finish()
    }

    /// The variables that a `.env` file next to it must have.
    pub fn variables(&self) -> Vec<String> {
        let mut names = BTreeSet::new();
        for service in &self.services {
            for (_, value) in pairs(&service.environment) {
                for part in value.split("${").skip(1) {
                    let end = part.find(|c: char| !c.is_ascii_alphanumeric() && c != '_');
                    names.insert(part[..end.unwrap_or(part.len())].to_owned());
                }
            }
        }
        names.into_iter().filter(|name| !name.is_empty()).collect()
    }
}

fn list(out: &mut Writer, key: &str, values: impl Iterator<Item = String>) {
    for (index, value) in values.enumerate() {
        if index == 0 {
            out.line(2, format!("{key}:"));
        }
        out.line(3, format!("- {value}"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use yaml_rust2::YamlLoader;

    /// Every service that can be added.
    pub fn everything() -> Stack {
        let mut stack = Stack::default();
        for (title, _) in &PRESETS[1..] {
            stack.add(title);
        }
        stack
    }

    #[test]
    fn writes_all_services() {
        let stack = everything();
        let text = stack.write();
        let file = &YamlLoader::load_from_str(&text).unwrap()[0];
        let services = file["services"].as_hash().unwrap();
        assert_eq!(services.len(), PRESETS.len() - 1);
        assert_eq!(
            file["services"]["nextcloud"]["depends_on"]["postgres"]["condition"].as_str(),
            Some("service_healthy")
        );
        assert!(file["volumes"].as_hash().unwrap().len() > 8);
        assert!(stack.variables().contains(&"POSTGRES_PASSWORD".to_owned()));
        // The examples use some ports twice, and say so.
        assert!(
            stack
                .problems()
                .iter()
                .all(|problem| problem.contains("Port"))
        );
    }

    #[test]
    fn adds_what_is_needed() {
        let mut stack = Stack::default();
        stack.add("WordPress");
        stack.add("WordPress");
        let names: Vec<_> = stack.services.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, ["mariadb", "wordpress", "wordpress-2"]);
        assert_eq!(stack.problems(), ["Port 8080 is used twice."]);
        stack.services.remove(0);
        assert!(stack.problems()[0].contains("needs mariadb"));
    }

    /// Writes the file for the check with Docker itself, in the workflow.
    #[test]
    fn writes_an_example() {
        if let Ok(folder) = std::env::var("RECIPES") {
            std::fs::write(format!("{folder}/compose.yaml"), everything().write()).unwrap();
        }
    }
}
