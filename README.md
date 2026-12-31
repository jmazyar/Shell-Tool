<h1 align="center"><img src="assets/app_icon.png" width="40" align="absmiddle" alt=""> Shell Tool</h1>

<p align="center">
  Connects to servers and devices with a terminal and a file manager, and helps with Linux, Docker, Kubernetes, Terraform, and Ansible.<br>
  One file, no installer, and nothing left behind on the computer.
</p>

<p align="center">
  <a href="https://github.com/jmazyar/Shell-Tool/releases/latest"><img alt="Latest release" src="https://img.shields.io/github/release-date/jmazyar/Shell-Tool?label=latest%20release"></a>
  <a href="https://github.com/jmazyar/Shell-Tool/releases"><img alt="Downloads" src="https://img.shields.io/github/downloads/jmazyar/Shell-Tool/total?label=downloads&color=brightgreen"></a>
  <a href="https://www.rust-lang.org/"><img alt="Built with Rust" src="https://img.shields.io/badge/built%20with-Rust-CE422B?logo=rust&logoColor=white"></a>
  <a href="https://www.egui.rs/"><img alt="Built with egui" src="https://img.shields.io/badge/built%20with-egui-4B6EAF"></a>
</p>

<p align="center">
  <a href="#download"><img alt="Download" height="50" src="https://img.shields.io/badge/%E2%AC%87%20Download-16A34A?style=for-the-badge&logo=github&logoColor=white"></a>
</p>

<p align="center">
  <a href="https://github.com/sponsors/jmazyar"><img alt="Sponsor" src="https://img.shields.io/badge/Sponsor-EA4AAA?style=for-the-badge&logo=githubsponsors&logoColor=white"></a>
  <a href="https://paypal.me/JMazyar"><img alt="Donate with PayPal" src="https://img.shields.io/badge/PayPal-003087?style=for-the-badge&logo=paypal&logoColor=white"></a>
</p>

<p align="center">
  <img alt="A terminal on a server, with the saved connections beside it" src="assets/terminal.png" width="900">
</p>

> [!NOTE]
> This is an early version. Keep a copy of important files before you change them on a server.

## Contents

- [Features](#features)
- [Download](#download)
- [Updating](#updating)
- [Connecting](#connecting)
- [Working in the terminal](#working-in-the-terminal)
- [Copying files](#copying-files)
- [Seeing what a server does](#seeing-what-a-server-does)
- [Linux commands](#linux-commands)
- [Docker, Kubernetes, Terraform, and Ansible](#docker-kubernetes-terraform-and-ansible)
- [Sending packets](#sending-packets)
- [Watching packets](#watching-packets)
- [The editor](#the-editor)
- [Settings and passwords](#settings-and-passwords)
- [Color styles](#color-styles)
- [Keyboard shortcuts](#keyboard-shortcuts)
- [Good to know](#good-to-know)

## Features

- **Many kinds of connections** in tabs: SSH, SFTP, SCP, FTP, FTPS, Telnet, serial ports, and the shells of your own computer, with WSL.
- **A file manager with two sides.** Drag files and folders between your computer and a server, also from other programs. Download a folder as one compressed file.
- **The state of a server at a glance:** load, processes, services, logs, open ports, and containers. Nothing has to be installed on it.
- **More than 400 commands** to search, explained in a few words. Fill in the blanks and run them.
- **A packet sender** for TCP and UDP, to test servers and devices. It can also listen on a port and answer.
- **A packet viewer** for the network of your computer or a server, without a driver. Its files open in Wireshark.
- **Forms** that write files for Docker Compose, Kubernetes, Terraform, and Ansible, and put together commands such as `find`, `rsync`, and `chmod`.
- **An editor** for files on the server, with suggestions and checks for these files and others.
- **No traces.** Nothing is written to the computer until you save something. Local shells keep no history.
- **Portable.** No installer. If you want, the settings are kept in one file next to the app, encrypted with a master password.
- **Updates only when you ask.** **Help → About and updates** checks for a newer build and installs it with one click.
- **Seven color styles,** or light and dark as your system is.

## Download

| System | Download | For |
| --- | --- | --- |
| **Windows 10 and 11** | [x64](https://github.com/jmazyar/Shell-Tool/releases/latest/download/shell-tool-windows-x64.exe) | Most Windows PCs |
| **Windows 11 on ARM** | [ARM64](https://github.com/jmazyar/Shell-Tool/releases/latest/download/shell-tool-windows-arm64.exe) | Surface Pro X and other ARM devices |
| **Linux** | [x64](https://github.com/jmazyar/Shell-Tool/releases/latest/download/shell-tool-linux-x64.tar.gz) | Most Linux PCs |
| **Linux on ARM** | [ARM64](https://github.com/jmazyar/Shell-Tool/releases/latest/download/shell-tool-linux-arm64.tar.gz) | Raspberry Pi 4 and later, ARM laptops |
| **macOS 11 and later** | [Universal](https://github.com/jmazyar/Shell-Tool/releases/latest/download/shell-tool-macos-universal.zip) | Apple silicon and Intel Macs |

The links always give the newest files. If one does not work, the [newest release](https://github.com/jmazyar/Shell-Tool/releases/latest) has no file for that system.

- **Windows:** open the downloaded file. If SmartScreen shows a warning, because the file is new and unsigned, choose **More info**, then **Run anyway**.
- **Linux:** extract the archive and run `./shell-tool`.
- **macOS:** extract the ZIP file. The first time, Control-click the app and choose **Open**.

## Updating

Choose **Help → About and updates**, then **Check for updates**. If there is a newer build, **Update** downloads it, checks that it arrived complete, and puts it in place of the app. **Restart now** opens the new one.

- Apart from your connections, the app only goes online when you choose one of these buttons or open a link.
- The folder of the app must be writable.
- The check uses `curl`, which is part of Windows, macOS, and most Linux systems. Without it, download the new file from the table above.

## Connecting

Choose **New connection**, or type an address such as `me@server.example.com` in the field of the side panel and press **Enter**. Other kinds have their name in front, as in `sftp://me@server:2222` or `ftp://server`.

| Kind | Terminal | Files | For |
| --- | --- | --- | --- |
| **SSH** | Yes | Yes | Most Linux servers |
| **SFTP** | No | Yes | Only files, over SSH |
| **SCP** | Yes | Yes | Servers and devices without SFTP |
| **FTP** | No | Yes | Web space. Not encrypted. |
| **FTPS** | No | Yes | FTP with TLS |
| **Telnet** | Yes | No | Old devices. Not encrypted. |
| **Serial** | Yes | No | The console of switches, routers, and boards |
| **Local** | Yes | Yes | A shell or any other program on this computer |

- **Signing in** with SSH works with a password, a key file, an SSH agent, and questions such as a code from your phone. Leave the password empty to be asked for it.
- **Trust:** the first time, the app shows the key of a server. If it changes later, the app warns you. The certificate of an FTPS server is shown in the same way.
- **Go through** reaches a server by way of another one.
- **Forwarded ports** make a port of the server reachable on this computer: `8080:localhost:80`. With `socks 1080`, programs can use the server as a proxy.
- **Linux on Windows (WSL):** each Linux that is installed is in **File → Other shells**. Its tab has the files of that Linux on the right side, those of Windows on the left, and **System**, too.
- **Other programs** can be a local connection, too, such as a shell in a container or a Kubernetes pod. **Choose** in the form has examples.
- The servers in your `~/.ssh/config` can be taken over from the **File** menu.

You can also start the app with addresses, or with `local` for a shell: `shell-tool me@server local`. To always start in the light or dark style, use `--light` or `--dark`.

## Working in the terminal

- **Select** text with the mouse, and copy it with **Ctrl+Shift+C**. Paste with **Ctrl+Shift+V**. The app asks before it pastes several lines, because a shell could run them at once.
- **Ctrl+Shift+F** finds text in everything that can be scrolled back.
- **Tools → Type in all terminals at once** sends what you type to every open terminal, to do the same on several servers.
- When a connection has ended, **Enter** connects again.
- The buttons at the top right switch between **Terminal**, **Both**, **Files**, and **System**.

## Copying files

<p align="center">
  <img alt="The files of this computer and of a server side by side" src="assets/files.png" width="900">
</p>

The left side is this computer, and the right side is the server. Drag files from one side to the other, or select them and press **F5** to copy or **F6** to move. Files from the desktop and other programs can be dropped on either side. Folders are copied with everything in them.

- **Copy only what is new or changed** leaves out files of the same size that are not older on the other side.
- **Mark what differs on both sides** shows such files in another color.
- **Compress to the other side** packs files and folders into one `.tar.gz` or `.zip` file on the way. This is the fastest way to get a folder with many small files.
- **Unpack here** opens an archive on this computer, or right on a server with SSH.
- **Rights** changes who can read, write, and run a file.
- **Go here in the terminal** takes the terminal to the folder that is shown.

A file is written completely under another name before it takes the place of the old one. If the connection is lost, the app connects again and repeats that file. With FTP, one transfer runs at a time, because many servers allow only a few connections. A limit for the speed is in **File → Settings file**.

## Seeing what a server does

<p align="center">
  <img alt="Processor, memory, network, and disks of a server" src="assets/system.png" width="900">
</p>

**System** shows what a Linux computer is doing, above its terminal. It works over SSH, SCP, in WSL, and for this computer if it runs Linux.

| Page | Shows |
| --- | --- |
| **Overview** | Processor, memory, network, disks, failed services, and whether updates wait for a restart |
| **Processes** | What needs the most processor time or memory |
| **Services** | Those of systemd, failed ones first |
| **Logs** | The latest lines of the journal or a file in `/var/log`, by service and severity |
| **Ports** | Which programs can be reached, and whether from the network or only from the computer itself |
| **Containers** | Those of Docker or Podman |

These pages only read. Buttons such as **Restart** or **End** type a command in the terminal, and it runs when you press **Enter** there. What you may see depends on the rights of the user.

## Linux commands

**Ctrl+Shift+P** opens the commands in the side panel. Search by name or by what you want to do, such as `disk`. The groups range from finding a problem and setting up a new server to network cards and addresses on Linux, Windows, and macOS, Git, Docker, Kubernetes, Ansible, databases, certificates, firewalls, backups, and the tools of cloud providers.

Choose a command to fill in its blanks. Then run it, put it in the terminal without running it, or copy it. Commands that delete, stop, or overwrite something are marked, and are never run directly. You can add commands of your own.

**Tools → Linux command** has forms for commands that are hard to remember: finding files, searching text, packing, copying with `rsync`, rights, and jobs at fixed times.

## Docker, Kubernetes, Terraform, and Ansible

<p align="center">
  <img alt="A form that writes a Docker Compose file" src="assets/compose.png" width="900">
</p>

The forms in the **Tools** menu show the file while you fill them in, and point out problems. The result opens in the editor, from where you can save it on this computer or a server.

- **Docker Compose:** put services together, such as nginx, Traefik, PostgreSQL, WordPress, or Grafana. What a service needs is added with it.
- **Kubernetes:** Deployment, StatefulSet, DaemonSet, CronJob, and Job, with what belongs to them, such as services, domains, storage, and secrets.
- **Terraform:** a server with a firewall on AWS, Azure, Google Cloud, or Hetzner Cloud, or containers with Docker.
- **Ansible:** a playbook that installs packages, adds users, copies files, starts services, and opens ports.
- **More files:** Dockerfiles, inventories for Ansible, nginx sites, systemd services and timers, scripts, cloud-init, and GitHub workflows.

In Compose files, passwords are variables that you set outside of the file. A Kubernetes secret has its values in the file, so do not share that one. The files are a good start, but read them before you use them for something important.

## Sending packets

**Tools → Send packets…** sends data to a server or a device and shows what comes back. It needs no special rights.

- **TCP** and **UDP** send to a host. **Listen on TCP** and **Listen on UDP** wait for others, and can answer everyone with the same data. Only programs on your own computer can connect, unless you allow the whole network.
- Write the data as **text**, with `\r\n` for the end of a line and `\x00` for any byte, or as **hexadecimal** numbers.
- Send it once, or again and again at a fixed time.
- **Examples** has requests for web pages, name servers, time servers, Redis, and logs, and can wake a computer in your network.
- Click a line in the list to see all of its data. The list is only kept in memory.

Give a packet a name and choose **Save** to keep it in the settings file. Only send to computers that you are allowed to test.

## Watching packets

**Tools → Watch packets…** shows what goes through a network card, and explains it: Ethernet, VLAN, ARP, IPv4, IPv6, ICMP, TCP, UDP, DNS, DHCP, HTTP, the start of TLS connections, and more. It uses what the system has already:

| Where | With | |
| --- | --- | --- |
| Linux, WSL, and servers over SSH | `tcpdump`, which may have to be installed | Live. Asks for the password of `sudo`. |
| macOS | `tcpdump` | Live. Asks for the password of `sudo`. |
| Windows | `pktmon`, in current versions of Windows 10 and 11 | Asks for administrator rights. The packets are shown after you choose **Stop**. |

- **Choose what to read** before you start, such as `port 443` or `host 10.0.0.5`. This is not there for Windows.
- **Choose what to show** at any time: `dns example` has both words, and `-10.0.0.5` leaves an address out.
- Click a packet to see its parts and its bytes. **Only this conversation** hides everything else.
- **File…** opens `.pcap` and `.pcapng` files, and saves what is shown for Wireshark.
- Over SSH, the connection of the app itself is left out.

The packets are only kept in memory, up to 200,000 of them. On Windows, they are in a temporary file until they are shown, and then it is deleted. What is encrypted stays encrypted. Only watch networks that you are allowed to.

## The editor

<p align="center">
  <img alt="A Docker Compose file on a server, with a suggestion for the next line" src="assets/editor.png" width="900">
</p>

Double-click a file to edit it where it is. No copy is written to this computer. Every text file can be edited, whatever its name ends with, up to 2 MB. Programs, pictures, and archives can't.

- **Suggestions** for Docker Compose, Kubernetes, Terraform, Dockerfiles, Ansible, nginx, systemd, and more appear while you type.
- **Checks** mark mistakes such as misspelled keys, services and volumes that are missing, and brackets that are not closed.
- **Insert** adds ready parts, such as a health check or resource limits. **Commands** has what goes with the file, such as `docker compose up -d`.
- The menu of the right mouse button cuts, copies, pastes, and selects all.
- **Older files** in UTF-16 or Windows-1252 keep their encoding. **Save as UTF-8** at the bottom changes it.
- **Files of root**, such as many in `/etc`: when you may not open or save one, choose **Open as root** or **Save as root**. This uses `sudo`, over SSH, in WSL, and on Linux. The password is kept only while the tab of the connection is open, and is not saved.
- If someone else changed the file in the meantime, the app asks before it overwrites it.

## Settings and passwords

At first, the app writes nothing. When you save a connection, or choose **File → Settings file → Keep settings in this file**, it makes the file `shell-tool.json` next to itself. Take both with you, for example on a USB stick.

- **Without a master password**, everyone who has the file can read it. Because of that, passwords are left out.
- **With a master password**, the whole file is encrypted, and passwords can be saved, too. Nobody can open it without the master password, so do not forget it.
- **Delete the file** in the same dialog removes it again.
- To use another file, start the app with `--settings` and its path.

The encryption is XChaCha20-Poly1305, with a key that Argon2id makes from the master password.

## Color styles

**View → Style** has Dark, Light, Blue dark, Blue light, Green dark, Warm light, and High contrast. **System** changes between light and dark together with your system. Terminals are dark in light styles, too, unless you choose **Light terminals in light styles** there.

## Keyboard shortcuts

On macOS, use **Cmd** instead of **Ctrl**, except for **Ctrl+Tab**.

| Keys | Action |
| --- | --- |
| **Ctrl+Shift+N** | New connection |
| **Ctrl+Shift+T** | Local shell |
| **Ctrl+Shift+D** | Open the same connection again |
| **Ctrl+Shift+W** | Close the tab |
| **Ctrl+Tab**, **Ctrl+Shift+Tab** | Next and previous tab |
| **Ctrl+Shift+E** | Switch between terminal, both, files, and system |
| **Ctrl+Shift+B** | Show or hide the side panel |
| **Ctrl+Shift+P** | Commands |
| **Ctrl++**, **Ctrl+-** | Larger and smaller text |
| **F1** | About, and updates. In a terminal, the key goes to the server. |

In the terminal:

| Keys | Action |
| --- | --- |
| **Ctrl+Shift+C**, **Ctrl+Shift+V** | Copy and paste |
| **Ctrl+Shift+A** | Select everything |
| **Ctrl+Shift+F** | Find |
| **Ctrl+Shift+K** | Clear |
| **Shift+Page Up**, **Shift+Page Down** | Scroll back and forward |

In the file manager:

| Keys | Action |
| --- | --- |
| **Enter** | Open a folder, or edit a file |
| **Backspace** | Go to the outer folder |
| **F2** | Rename |
| **F5**, **F6** | Copy or move to the other side |
| **F7** | New folder |
| **Delete** | Delete |
| **Ctrl+A** | Select everything |

## Good to know

- **No traces** means that the app itself writes nothing outside of its settings file. The system may still keep its own records of the programs you run. Files that you copy to this computer stay there.
- Servers keep their own history and logs of who signed in, as with any other program.
- Local shells run without a history. In WSL this works with bash, but zsh and fish may still keep theirs. Other programs that you start in them keep their own files as usual.
- FTP and Telnet send everything without encryption, the password too. Use SSH, SFTP, or FTPS where you can.
- FTPS uses port 21. With port 990, the encryption starts at once, as some servers want it.
- If an FTP server lets you sign in but shows no files, a firewall may block its other ports. The app says so when the server does.
- Many FTP servers tell the time of files in their own time zone. **Copy only what is new or changed** then copies everything, to be safe.
