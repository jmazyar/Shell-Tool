//! Writes manifests for Kubernetes.

use crate::yaml::{Writer, lines, pairs, quoted, text};

pub const KINDS: &[&str] = &["Deployment", "StatefulSet", "DaemonSet", "CronJob", "Job"];
pub const SERVICES: &[&str] = &["None", "ClusterIP", "NodePort", "LoadBalancer"];

#[derive(Clone, Debug, PartialEq)]
pub struct App {
    pub kind: String,
    pub name: String,
    pub namespace: String,
    pub make_namespace: bool,
    pub image: String,
    pub command: String,
    pub replicas: String,
    pub schedule: String,
    pub port: String,
    pub service: String,
    /// `NAME=value` in each line.
    pub settings: String,
    pub secrets: String,
    pub cpu: String,
    pub memory: String,
    pub most_memory: String,
    /// The path of a page that works when the app does.
    pub probe: String,
    pub domain: String,
    pub ingress_class: String,
    pub tls: bool,
    pub disk: String,
    pub disk_folder: String,
    pub most_replicas: String,
}

impl Default for App {
    fn default() -> Self {
        let s = str::to_owned;
        Self {
            kind: s("Deployment"),
            name: s("app"),
            namespace: String::new(),
            make_namespace: false,
            image: s("nginx:alpine"),
            command: String::new(),
            replicas: s("2"),
            schedule: s("0 3 * * *"),
            port: s("80"),
            service: s("ClusterIP"),
            settings: String::new(),
            secrets: String::new(),
            cpu: s("100m"),
            memory: s("128Mi"),
            most_memory: s("256Mi"),
            probe: s("/"),
            domain: String::new(),
            ingress_class: s("nginx"),
            tls: false,
            disk: String::new(),
            disk_folder: s("/data"),
            most_replicas: String::new(),
        }
    }
}

impl App {
    /// Whether it runs all the time.
    pub fn stays(&self) -> bool {
        !matches!(self.kind.as_str(), "CronJob" | "Job")
    }

    fn has_replicas(&self) -> bool {
        matches!(self.kind.as_str(), "Deployment" | "StatefulSet")
    }

    fn has_service(&self) -> bool {
        self.stays() && !self.port.trim().is_empty() && self.service != "None"
    }

    fn scales(&self) -> bool {
        self.has_replicas() && !self.most_replicas.trim().is_empty()
    }

    pub fn problems(&self) -> Vec<String> {
        let mut problems = Vec::new();
        let label = |name: &str| {
            let fits = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-';
            (1..=63).contains(&name.len())
                && name.chars().all(fits)
                && !name.starts_with('-')
                && !name.ends_with('-')
        };
        let number = |text: &str| text.trim().parse::<u32>().ok();
        if !label(self.name.trim()) {
            problems.push("The name can only have small letters, digits, and - inside.".to_owned());
        }
        if !self.namespace.trim().is_empty() && !label(self.namespace.trim()) {
            problems.push(
                "The namespace can only have small letters, digits, and - inside.".to_owned(),
            );
        }
        if self.image.trim().is_empty() {
            problems.push("There is no image.".to_owned());
        }
        if self.has_replicas() && number(&self.replicas).is_none() {
            problems.push("The number of pods is not a number.".to_owned());
        }
        if self.scales() && number(&self.most_replicas) < number(&self.replicas) {
            problems.push("The most pods are fewer than the usual number.".to_owned());
        }
        let port = self.port.trim();
        if self.stays() && !port.is_empty() && port.parse::<u16>().is_err() {
            problems.push("The port is not a number up to 65535.".to_owned());
        }
        if !self.domain.trim().is_empty() && !self.has_service() {
            problems.push("A domain needs a port and a service.".to_owned());
        }
        if self.kind == "CronJob" && self.schedule.split_whitespace().count() != 5 {
            problems.push("A schedule has five parts, such as 0 3 * * *".to_owned());
        }
        if self.kind == "Deployment"
            && !self.disk.trim().is_empty()
            && number(&self.replicas) != Some(1)
        {
            problems.push("Most disks work with one pod only. Use 1, or a StatefulSet.".to_owned());
        }
        problems
    }

    pub fn write(&self) -> String {
        let mut parts = Vec::new();
        if self.make_namespace && !self.namespace.trim().is_empty() {
            let mut out = Writer::default();
            out.line(0, "apiVersion: v1");
            out.line(0, "kind: Namespace");
            out.line(0, "metadata:");
            out.value(1, "name", self.namespace.trim());
            parts.push(out.finish());
        }
        let has = |text: &str| lines(text).next().is_some();
        if has(&self.settings) {
            let mut out = self.start("v1", "ConfigMap");
            out.line(0, "data:");
            for (name, value) in pairs(&self.settings) {
                out.line(1, format!("{}: {}", text(name), quoted(value)));
            }
            parts.push(out.finish());
        }
        if has(&self.secrets) {
            let mut out = self.start("v1", "Secret");
            out.line(0, "type: Opaque");
            out.line(0, "stringData:");
            for (name, value) in pairs(&self.secrets) {
                out.line(1, format!("{}: {}", text(name), quoted(value)));
            }
            parts.push(out.finish());
        }
        let disk = !self.disk.trim().is_empty();
        if disk && self.kind != "StatefulSet" {
            let mut out = self.start("v1", "PersistentVolumeClaim");
            out.line(0, "spec:");
            self.claim(&mut out, 1);
            parts.push(out.finish());
        }
        parts.push(self.workload());
        if self.has_service() {
            let mut out = self.start("v1", "Service");
            out.line(0, "spec:");
            out.line(1, format!("type: {}", self.service));
            out.line(1, "selector:");
            self.label(&mut out, 2);
            out.line(1, "ports:");
            out.line(2, "- name: http");
            out.line(3, "port: 80");
            out.line(3, "targetPort: http");
            parts.push(out.finish());
        }
        if self.has_service() && !self.domain.trim().is_empty() {
            parts.push(self.ingress());
        }
        if self.scales() {
            let mut out = self.start("autoscaling/v2", "HorizontalPodAutoscaler");
            out.line(0, "spec:");
            out.line(1, "scaleTargetRef:");
            out.line(2, "apiVersion: apps/v1");
            out.line(2, format!("kind: {}", self.kind));
            out.value(2, "name", self.name.trim());
            out.line(1, format!("minReplicas: {}", self.replicas.trim()));
            out.line(1, format!("maxReplicas: {}", self.most_replicas.trim()));
            out.line(1, "metrics:");
            out.line(2, "- type: Resource");
            out.line(3, "resource:");
            out.line(4, "name: cpu");
            out.line(4, "target:");
            out.line(5, "type: Utilization");
            out.line(5, "averageUtilization: 70");
            parts.push(out.finish());
        }
        parts.join("---\n")
    }

    fn start(&self, version: &str, kind: &str) -> Writer {
        let mut out = Writer::default();
        out.line(0, format!("apiVersion: {version}"));
        out.line(0, format!("kind: {kind}"));
        out.line(0, "metadata:");
        out.value(1, "name", self.name.trim());
        out.value(1, "namespace", self.namespace.trim());
        out.line(1, "labels:");
        self.label(&mut out, 2);
        out
    }

    fn label(&self, out: &mut Writer, depth: usize) {
        out.value(depth, "app.kubernetes.io/name", self.name.trim());
    }

    fn claim(&self, out: &mut Writer, depth: usize) {
        out.line(depth, "accessModes: [\"ReadWriteOnce\"]");
        out.line(depth, "resources:");
        out.line(depth + 1, "requests:");
        out.value(depth + 2, "storage", self.disk.trim());
    }

    fn workload(&self) -> String {
        let version = if self.stays() { "apps/v1" } else { "batch/v1" };
        let mut out = self.start(version, &self.kind);
        out.line(0, "spec:");
        if self.stays() {
            // With automatic scaling, the number is not fixed.
            if self.has_replicas() && !self.scales() {
                out.line(1, format!("replicas: {}", self.replicas.trim()));
            }
            if self.kind == "StatefulSet" {
                out.value(1, "serviceName", self.name.trim());
            }
            out.line(1, "selector:");
            out.line(2, "matchLabels:");
            self.label(&mut out, 3);
            self.pod(&mut out, 1);
        } else if self.kind == "CronJob" {
            out.line(1, format!("schedule: {}", quoted(self.schedule.trim())));
            out.line(1, "concurrencyPolicy: Forbid");
            out.line(1, "jobTemplate:");
            out.line(2, "spec:");
            out.line(3, "backoffLimit: 2");
            self.pod(&mut out, 3);
        } else {
            out.line(1, "backoffLimit: 2");
            self.pod(&mut out, 1);
        }
        if self.kind == "StatefulSet" && !self.disk.trim().is_empty() {
            out.line(1, "volumeClaimTemplates:");
            out.line(2, "- metadata:");
            out.line(4, "name: data");
            out.line(3, "spec:");
            self.claim(&mut out, 4);
        }
        out.finish()
    }

    fn pod(&self, out: &mut Writer, depth: usize) {
        out.line(depth, "template:");
        out.line(depth + 1, "metadata:");
        out.line(depth + 2, "labels:");
        self.label(out, depth + 3);
        out.line(depth + 1, "spec:");
        if !self.stays() {
            out.line(depth + 2, "restartPolicy: Never");
        }
        out.line(depth + 2, "containers:");
        out.line(depth + 3, format!("- name: {}", text(self.name.trim())));
        let d = depth + 4;
        out.value(d, "image", self.image.trim());
        if !self.command.trim().is_empty() {
            let command = quoted(self.command.trim());
            out.line(d, format!("command: [\"sh\", \"-c\", {command}]"));
        }
        let port = self.port.trim();
        if self.stays() && !port.is_empty() {
            out.line(d, "ports:");
            out.line(d + 1, "- name: http");
            out.line(d + 2, format!("containerPort: {port}"));
        }
        let settings = lines(&self.settings).next().is_some();
        let secrets = lines(&self.secrets).next().is_some();
        if settings || secrets {
            out.line(d, "envFrom:");
            for (there, kind) in [(settings, "configMapRef"), (secrets, "secretRef")] {
                if there {
                    out.line(d + 1, format!("- {kind}:"));
                    out.value(d + 3, "name", self.name.trim());
                }
            }
        }
        let (cpu, memory, most) = (self.cpu.trim(), self.memory.trim(), self.most_memory.trim());
        if [cpu, memory, most].iter().any(|value| !value.is_empty()) {
            out.line(d, "resources:");
            if !cpu.is_empty() || !memory.is_empty() {
                out.line(d + 1, "requests:");
                out.value(d + 2, "cpu", cpu);
                out.value(d + 2, "memory", memory);
            }
            if !most.is_empty() {
                out.line(d + 1, "limits:");
                out.value(d + 2, "memory", most);
            }
        }
        let probe = self.probe.trim();
        if self.stays() && !port.is_empty() && !probe.is_empty() {
            for (name, wait) in [("readinessProbe", 5), ("livenessProbe", 20)] {
                out.line(d, format!("{name}:"));
                out.line(d + 1, "httpGet:");
                out.value(d + 2, "path", probe);
                out.line(d + 2, "port: http");
                out.line(d + 1, format!("initialDelaySeconds: {wait}"));
                out.line(d + 1, "periodSeconds: 10");
            }
        }
        if !self.disk.trim().is_empty() {
            out.line(d, "volumeMounts:");
            out.line(d + 1, "- name: data");
            out.value(d + 2, "mountPath", self.disk_folder.trim());
            if self.kind != "StatefulSet" {
                out.line(depth + 2, "volumes:");
                out.line(depth + 3, "- name: data");
                out.line(depth + 4, "persistentVolumeClaim:");
                out.value(depth + 5, "claimName", self.name.trim());
            }
        }
    }

    fn ingress(&self) -> String {
        let domain = text(self.domain.trim());
        let mut out = self.start("networking.k8s.io/v1", "Ingress");
        out.line(0, "spec:");
        out.value(1, "ingressClassName", self.ingress_class.trim());
        if self.tls {
            out.line(1, "tls:");
            out.line(2, format!("- hosts: [{domain}]"));
            out.line(3, format!("secretName: {}-tls", self.name.trim()));
        }
        out.line(1, "rules:");
        out.line(2, format!("- host: {domain}"));
        out.line(3, "http:");
        out.line(4, "paths:");
        out.line(5, "- path: /");
        out.line(6, "pathType: Prefix");
        out.line(6, "backend:");
        out.line(7, "service:");
        out.value(8, "name", self.name.trim());
        out.line(8, "port:");
        out.line(9, "name: http");
        out.finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use yaml_rust2::YamlLoader;

    fn full(kind: &str) -> App {
        App {
            kind: kind.to_owned(),
            namespace: "shop".to_owned(),
            make_namespace: true,
            settings: "MODE=production\nNUMBER=1".to_owned(),
            secrets: "PASSWORD=a: \"b\"".to_owned(),
            command: "echo \"hi\" && sleep 5".to_owned(),
            domain: "shop.example.com".to_owned(),
            tls: true,
            disk: "10Gi".to_owned(),
            most_replicas: "5".to_owned(),
            ..App::default()
        }
    }

    #[test]
    fn writes_all_kinds() {
        for kind in KINDS {
            let text = full(kind).write();
            let files = YamlLoader::load_from_str(&text).unwrap();
            let kinds: Vec<_> = files.iter().map(|f| f["kind"].as_str().unwrap()).collect();
            assert!(kinds.contains(kind) && kinds[0] == "Namespace", "{kinds:?}");
            assert_eq!(kinds.contains(&"Ingress"), full(kind).stays());
            let secret = files
                .iter()
                .find(|f| f["kind"].as_str() == Some("Secret"))
                .unwrap();
            assert_eq!(secret["stringData"]["PASSWORD"].as_str(), Some("a: \"b\""));
            if let Ok(folder) = std::env::var("RECIPES") {
                std::fs::write(format!("{folder}/kubernetes-{kind}.yaml"), &text).unwrap();
            }
        }
        assert!(App::default().problems().is_empty());
    }

    #[test]
    fn says_what_does_not_fit() {
        let app = App {
            name: "My App".to_owned(),
            domain: "x.example".to_owned(),
            port: String::new(),
            ..App::default()
        };
        assert_eq!(app.problems().len(), 2);
    }
}
