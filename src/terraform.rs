//! Writes a server or a container for Terraform.

use std::fmt::Write;

pub const PROVIDERS: &[&str] = &["AWS", "Azure", "Google Cloud", "Hetzner Cloud", "Docker"];
pub const STATES: &[&str] = &["On this computer", "S3 bucket"];

#[derive(Clone, Debug, PartialEq)]
pub struct Project {
    pub provider: String,
    pub name: String,
    pub region: String,
    pub size: String,
    pub image: String,
    /// The path of the public key for SSH.
    pub key: String,
    /// Who can use SSH, such as `203.0.113.7/32`.
    pub admin: String,
    pub ports: String,
    pub state: String,
    pub bucket: String,
}

impl Default for Project {
    fn default() -> Self {
        let s = str::to_owned;
        let mut project = Self {
            provider: s("AWS"),
            name: s("web"),
            region: String::new(),
            size: String::new(),
            image: String::new(),
            key: s("~/.ssh/id_ed25519.pub"),
            admin: String::new(),
            ports: s("80, 443"),
            state: s(STATES[0]),
            bucket: String::new(),
        };
        project.suggest();
        project
    }
}

/// Text in quotes, without anything that is filled in.
fn quoted(text: &str) -> String {
    let text = text
        .trim()
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('\n', "\\n");
    format!("\"{}\"", text.replace("${", "$${").replace("%{", "%%{"))
}

impl Project {
    /// Fills in values that fit the provider.
    pub fn suggest(&mut self) {
        let (region, size, image) = match self.provider.as_str() {
            "AWS" => ("eu-central-1", "t3.micro", ""),
            "Azure" => ("westeurope", "Standard_B1s", ""),
            "Google Cloud" => ("europe-west3", "e2-micro", ""),
            "Hetzner Cloud" => ("nbg1", "cx23", "ubuntu-24.04"),
            _ => ("", "", "nginx:alpine"),
        };
        self.region = region.to_owned();
        self.size = size.to_owned();
        self.image = image.to_owned();
    }

    pub fn is_docker(&self) -> bool {
        self.provider == "Docker"
    }

    fn ports(&self) -> Vec<u16> {
        let parts = self.ports.split([',', ' ', '\n']);
        parts.filter_map(|part| part.trim().parse().ok()).collect()
    }

    pub fn problems(&self) -> Vec<String> {
        let mut problems = Vec::new();
        let fits = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-';
        let name = self.name.trim();
        if !name.starts_with(|c: char| c.is_ascii_lowercase()) || !name.chars().all(fits) {
            problems.push(
                "The name can only have small letters, digits, and -, and starts with a letter."
                    .to_owned(),
            );
        }
        let parts = self
            .ports
            .split([',', ' ', '\n'])
            .filter(|part| !part.trim().is_empty());
        if parts.count() != self.ports().len() {
            problems.push("Write ports as numbers, such as 80, 443".to_owned());
        }
        if !self.is_docker() && !self.admin.contains('/') {
            problems.push(
                "Say who can use SSH, such as 203.0.113.7/32 for a single address.".to_owned(),
            );
        }
        if self.state == STATES[1] && self.bucket.trim().is_empty() {
            problems.push("Enter the name of the S3 bucket.".to_owned());
        }
        problems
    }

    pub fn write(&self) -> String {
        let mut out = String::new();
        let (source, version, local) = match self.provider.as_str() {
            "AWS" => ("hashicorp/aws", "~> 6.0", "aws"),
            "Azure" => ("hashicorp/azurerm", "~> 4.0", "azurerm"),
            "Google Cloud" => ("hashicorp/google", "~> 7.0", "google"),
            "Hetzner Cloud" => ("hetznercloud/hcloud", "~> 1.50", "hcloud"),
            _ => ("kreuzwerker/docker", "~> 3.0", "docker"),
        };
        let backend = if self.state == STATES[1] {
            format!(
                "\n  backend \"s3\" {{\n    bucket       = {}\n    key          = {}\n    region       = {}\n    encrypt      = true\n    use_lockfile = true\n  }}\n",
                quoted(&self.bucket),
                quoted(&format!("{}/terraform.tfstate", self.name.trim())),
                quoted(if self.provider == "AWS" {
                    &self.region
                } else {
                    "eu-central-1"
                }),
            )
        } else {
            String::new()
        };
        let _ = write!(
            out,
            "terraform {{\n  required_version = \">= 1.6\"\n\n  required_providers {{\n    {local} = {{\n      source  = \"{source}\"\n      version = \"{version}\"\n    }}\n  }}\n{backend}}}\n\n"
        );
        out.push_str(&match self.provider.as_str() {
            "AWS" => self.aws(),
            "Azure" => self.azure(),
            "Google Cloud" => self.google(),
            "Hetzner Cloud" => self.hetzner(),
            _ => self.docker(),
        });
        out
    }

    fn fill(&self, template: &str) -> String {
        let ports: Vec<_> = self.ports().iter().map(ToString::to_string).collect();
        let strings: Vec<_> = ports.iter().map(|port| format!("\"{port}\"")).collect();
        template
            .replace("@name", self.name.trim())
            .replace("@region", &quoted(&self.region))
            .replace("@size", &quoted(&self.size))
            .replace("@image", &quoted(&self.image))
            .replace("@key", &quoted(&self.key))
            .replace("@admin", &quoted(&self.admin))
            .replace("@ports", &ports.join(", "))
            .replace("@texts", &strings.join(", "))
    }

    fn aws(&self) -> String {
        self.fill(
            r#"provider "aws" {
  region = @region
}

# The newest Ubuntu 24.04.
data "aws_ami" "ubuntu" {
  most_recent = true
  owners      = ["099720109477"]

  filter {
    name   = "name"
    values = ["ubuntu/images/hvm-ssd-gp3/ubuntu-noble-24.04-amd64-server-*"]
  }
}

resource "aws_key_pair" "admin" {
  key_name   = "@name"
  public_key = file(pathexpand(@key))
}

resource "aws_security_group" "server" {
  name        = "@name"
  description = "SSH for the admin, and open ports for all"
}

resource "aws_vpc_security_group_ingress_rule" "ssh" {
  security_group_id = aws_security_group.server.id
  cidr_ipv4         = @admin
  ip_protocol       = "tcp"
  from_port         = 22
  to_port           = 22
}

resource "aws_vpc_security_group_ingress_rule" "open" {
  for_each = toset([@texts])

  security_group_id = aws_security_group.server.id
  cidr_ipv4         = "0.0.0.0/0"
  ip_protocol       = "tcp"
  from_port         = tonumber(each.value)
  to_port           = tonumber(each.value)
}

resource "aws_vpc_security_group_egress_rule" "all" {
  security_group_id = aws_security_group.server.id
  cidr_ipv4         = "0.0.0.0/0"
  ip_protocol       = "-1"
}

resource "aws_instance" "server" {
  ami                    = data.aws_ami.ubuntu.id
  instance_type          = @size
  key_name               = aws_key_pair.admin.key_name
  vpc_security_group_ids = [aws_security_group.server.id]

  metadata_options {
    http_tokens = "required"
  }

  root_block_device {
    volume_size = 20
    encrypted   = true
  }

  tags = {
    Name = "@name"
  }

  # A newer Ubuntu is no reason to replace the server.
  lifecycle {
    ignore_changes = [ami]
  }
}

output "address" {
  value = aws_instance.server.public_ip
}

output "ssh" {
  value = "ssh ubuntu@${aws_instance.server.public_ip}"
}
"#,
        )
    }

    fn azure(&self) -> String {
        self.fill(
            r#"variable "subscription_id" {
  description = "The Azure subscription to use"
  type        = string
}

provider "azurerm" {
  features {}
  subscription_id = var.subscription_id
}

resource "azurerm_resource_group" "main" {
  name     = "@name"
  location = @region
}

resource "azurerm_virtual_network" "main" {
  name                = "@name"
  address_space       = ["10.0.0.0/16"]
  location            = azurerm_resource_group.main.location
  resource_group_name = azurerm_resource_group.main.name
}

resource "azurerm_subnet" "main" {
  name                 = "@name"
  resource_group_name  = azurerm_resource_group.main.name
  virtual_network_name = azurerm_virtual_network.main.name
  address_prefixes     = ["10.0.1.0/24"]
}

resource "azurerm_public_ip" "main" {
  name                = "@name"
  location            = azurerm_resource_group.main.location
  resource_group_name = azurerm_resource_group.main.name
  allocation_method   = "Static"
}

resource "azurerm_network_security_group" "main" {
  name                = "@name"
  location            = azurerm_resource_group.main.location
  resource_group_name = azurerm_resource_group.main.name

  security_rule {
    name                       = "ssh"
    priority                   = 100
    direction                  = "Inbound"
    access                     = "Allow"
    protocol                   = "Tcp"
    source_port_range          = "*"
    destination_port_range     = "22"
    source_address_prefix      = @admin
    destination_address_prefix = "*"
  }

  dynamic "security_rule" {
    for_each = { for index, port in [@ports] : tostring(port) => index }
    content {
      name                       = "port-${security_rule.key}"
      priority                   = 200 + security_rule.value
      direction                  = "Inbound"
      access                     = "Allow"
      protocol                   = "Tcp"
      source_port_range          = "*"
      destination_port_range     = security_rule.key
      source_address_prefix      = "*"
      destination_address_prefix = "*"
    }
  }
}

resource "azurerm_network_interface" "main" {
  name                = "@name"
  location            = azurerm_resource_group.main.location
  resource_group_name = azurerm_resource_group.main.name

  ip_configuration {
    name                          = "main"
    subnet_id                     = azurerm_subnet.main.id
    private_ip_address_allocation = "Dynamic"
    public_ip_address_id          = azurerm_public_ip.main.id
  }
}

resource "azurerm_network_interface_security_group_association" "main" {
  network_interface_id      = azurerm_network_interface.main.id
  network_security_group_id = azurerm_network_security_group.main.id
}

resource "azurerm_linux_virtual_machine" "server" {
  name                  = "@name"
  location              = azurerm_resource_group.main.location
  resource_group_name   = azurerm_resource_group.main.name
  size                  = @size
  admin_username        = "azure"
  network_interface_ids = [azurerm_network_interface.main.id]

  admin_ssh_key {
    username   = "azure"
    public_key = file(pathexpand(@key))
  }

  os_disk {
    caching              = "ReadWrite"
    storage_account_type = "StandardSSD_LRS"
  }

  source_image_reference {
    publisher = "Canonical"
    offer     = "ubuntu-24_04-lts"
    sku       = "server"
    version   = "latest"
  }
}

output "ssh" {
  value = "ssh azure@${azurerm_public_ip.main.ip_address}"
}
"#,
        )
    }

    fn google(&self) -> String {
        self.fill(
            r#"variable "project" {
  description = "The ID of the Google Cloud project"
  type        = string
}

provider "google" {
  project = var.project
  region  = @region
}

resource "google_compute_network" "main" {
  name                    = "@name"
  auto_create_subnetworks = true
}

resource "google_compute_firewall" "ssh" {
  name          = "@name-ssh"
  network       = google_compute_network.main.name
  source_ranges = [@admin]

  allow {
    protocol = "tcp"
    ports    = ["22"]
  }
}

resource "google_compute_firewall" "open" {
  count = length([@texts]) > 0 ? 1 : 0

  name          = "@name-open"
  network       = google_compute_network.main.name
  source_ranges = ["0.0.0.0/0"]

  allow {
    protocol = "tcp"
    ports    = [@texts]
  }
}

data "google_compute_zones" "available" {
  region = @region
}

resource "google_compute_instance" "server" {
  name         = "@name"
  machine_type = @size
  zone         = data.google_compute_zones.available.names[0]

  boot_disk {
    initialize_params {
      image = "ubuntu-os-cloud/ubuntu-2404-lts-amd64"
      size  = 20
    }
  }

  network_interface {
    network = google_compute_network.main.name
    # An address from outside.
    access_config {}
  }

  metadata = {
    ssh-keys = "ubuntu:${file(pathexpand(@key))}"
  }
}

output "ssh" {
  value = "ssh ubuntu@${google_compute_instance.server.network_interface[0].access_config[0].nat_ip}"
}
"#,
        )
    }

    fn hetzner(&self) -> String {
        self.fill(
            r#"variable "hcloud_token" {
  description = "The API token, given as TF_VAR_hcloud_token"
  type        = string
  sensitive   = true
}

provider "hcloud" {
  token = var.hcloud_token
}

resource "hcloud_ssh_key" "admin" {
  name       = "@name"
  public_key = file(pathexpand(@key))
}

resource "hcloud_firewall" "server" {
  name = "@name"

  rule {
    direction  = "in"
    protocol   = "tcp"
    port       = "22"
    source_ips = [@admin]
  }

  dynamic "rule" {
    for_each = [@texts]
    content {
      direction  = "in"
      protocol   = "tcp"
      port       = rule.value
      source_ips = ["0.0.0.0/0", "::/0"]
    }
  }
}

resource "hcloud_server" "server" {
  name         = "@name"
  server_type  = @size
  image        = @image
  location     = @region
  ssh_keys     = [hcloud_ssh_key.admin.id]
  firewall_ids = [hcloud_firewall.server.id]
}

output "ssh" {
  value = "ssh root@${hcloud_server.server.ipv4_address}"
}
"#,
        )
    }

    fn docker(&self) -> String {
        let mut ports = String::new();
        for port in self.ports() {
            let _ = write!(
                ports,
                "\n  ports {{\n    internal = {port}\n    external = {port}\n  }}\n"
            );
        }
        self.fill(
            r#"provider "docker" {}

resource "docker_image" "app" {
  name = @image
}

resource "docker_container" "app" {
  name    = "@name"
  image   = docker_image.app.image_id
  restart = "unless-stopped"
#ports}
"#,
        )
        .replace("#ports", &ports)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::assist::{FileKind, check};

    #[test]
    fn writes_all_providers() {
        for provider in PROVIDERS {
            let mut project = Project {
                provider: (*provider).to_owned(),
                admin: "203.0.113.7/32".to_owned(),
                ..Project::default()
            };
            project.suggest();
            assert_eq!(project.problems(), [""; 0]);
            let text = project.write();
            assert!(!text.contains('@') || text.contains("ssh "), "{text}");
            assert_eq!(check(FileKind::Terraform, &text), []);
            if let Ok(folder) = std::env::var("RECIPES") {
                let name = provider.to_lowercase().replace(' ', "-");
                let folder = format!("{folder}/terraform-{name}");
                std::fs::create_dir_all(&folder).unwrap();
                std::fs::write(format!("{folder}/main.tf"), &text).unwrap();
            }
        }
    }

    #[test]
    fn quotes_text() {
        assert_eq!(quoted(" a\"${b}\\ "), r#""a\"$${b}\\""#);
        let project = Project {
            ports: "80, x".to_owned(),
            ..Project::default()
        };
        assert_eq!(project.problems().len(), 2);
    }
}
