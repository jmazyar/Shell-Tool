#!/usr/bin/env bash
# Writes the text of the release page: an introduction and a downloads table.
# Usage: release-notes.sh <repository> <dist-folder>
set -euo pipefail

repository=$1
dist=$2
base="https://github.com/$repository/releases/latest/download"

size() {
  awk -v bytes="$(wc -c < "$1")" 'BEGIN { printf "%.1f MB", bytes / 1048576 }'
}

row() {
  local platform=$1 file=$2 notes=$3
  if [[ -f "$dist/$file" ]]; then
    echo "| $platform | [$file]($base/$file) | $(size "$dist/$file") | $notes |"
  fi
}

cat <<EOF
Shell Tool connects to servers and devices over SSH, SFTP, SCP, FTP, Telnet, and serial ports, with a file manager, and helps with Linux commands, Docker, Kubernetes, Terraform, and Ansible. Each download is a single file with no installer.

## Downloads

| Platform | File | Size | Notes |
| --- | --- | --- | --- |
EOF
row "Windows 10 and 11 (x64)" shell-tool-windows-x64.exe "Most Windows PCs."
row "Windows 11 on ARM" shell-tool-windows-arm64.exe "Surface Pro X and other ARM devices."
row "Linux (x64)" shell-tool-linux-x64.tar.gz "Most Linux PCs."
row "Linux (ARM64)" shell-tool-linux-arm64.tar.gz "Raspberry Pi 4 and later, ARM laptops."
row "macOS 11 and later" shell-tool-macos-universal.zip "Universal app for Apple silicon and Intel Macs."

cat <<EOF

[SHA256SUMS.txt]($base/SHA256SUMS.txt) lists a checksum for each file.

Windows may show a SmartScreen warning because the file is new and unsigned: choose **More info**, then **Run anyway**. On macOS, Control-click the app and choose **Open** the first time.
EOF
