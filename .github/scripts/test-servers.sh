#!/usr/bin/env bash
# Starts servers on this computer and runs the tests that need them. Made for
# the workflow: it adds a user named shelltool. Needs root, and the packages
# openssh-server, vsftpd, socat, openssl, tcpdump, zip, unzip, and a telnetd.
# Usage: test-servers.sh <command that runs the tests> ...
set -euo pipefail

work=$(mktemp -d)
chmod 755 "$work"
pids=()
clean() {
  kill "${pids[@]}" 2>/dev/null || true
  rm -rf "$work" /etc/sudoers.d/shelltool /etc/shelltool-test
}
trap clean EXIT

id shelltool >/dev/null 2>&1 || useradd -m -s /bin/bash shelltool
echo 'shelltool:right-password' | chpasswd
# With a password, unlike the user of the workflow.
echo 'shelltool ALL=(ALL) ALL' > /etc/sudoers.d/shelltool
chmod 440 /etc/sudoers.d/shelltool
home=$(getent passwd shelltool | cut -d: -f6)

# Keys: plain, with a passphrase, and RSA in the old format.
ssh-keygen -q -t ed25519 -N '' -f "$work/plain"
ssh-keygen -q -t ed25519 -N 'open sesame' -f "$work/locked"
ssh-keygen -q -t rsa -b 2048 -m PEM -N '' -f "$work/rsa"
ssh-keygen -q -t ed25519 -N '' -f "$work/host"
ssh-keygen -q -t ed25519 -N '' -f "$work/other-host"
mkdir -p "$home/.ssh"
cat "$work"/{plain,locked,rsa}.pub > "$home/.ssh/authorized_keys"
chown -R shelltool: "$home/.ssh"
chmod 700 "$home/.ssh"
chmod 600 "$home/.ssh/authorized_keys"
# The tests may run as another user.
chmod 644 "$work"/{plain,locked,rsa}

mkdir -p /run/sshd
server() {
  local port=$1 key=$2; shift 2
  /usr/sbin/sshd -D -e -f /dev/null -p "$port" -h "$key" -o ListenAddress=127.0.0.1 \
    -o PasswordAuthentication=yes -o UsePAM=yes -o MaxStartups=100 "$@" 2>"$work/sshd-$port.log" &
  pids+=($!)
}
server 2222 "$work/host" -o Subsystem="sftp internal-sftp"
# Without SFTP, and with another key.
server 2223 "$work/other-host" -o KbdInteractiveAuthentication=yes -o PasswordAuthentication=no

openssl req -x509 -newkey rsa:2048 -nodes -days 2 -subj /CN=localhost \
  -keyout "$work/tls.key" -out "$work/tls.crt" 2>/dev/null
mkdir -p "$work/empty"
ftp_server() {
  local port=$1 low=$2; shift 2
  {
    printf '%s\n' listen=YES "listen_port=$port" listen_address=127.0.0.1 local_enable=YES \
      write_enable=YES anonymous_enable=NO local_umask=022 "secure_chroot_dir=$work/empty" \
      "pasv_min_port=$low" "pasv_max_port=$((low + 50))" background=NO seccomp_sandbox=NO "$@"
  } > "$work/ftp-$port.conf"
  chown root: "$work/ftp-$port.conf"
  vsftpd "$work/ftp-$port.conf" &
  pids+=($!)
}
ftp_server 2121 30000
# Each connection for files must belong to the first one, which is what most
# clients get wrong.
ftp_server 2122 30100 ssl_enable=YES force_local_logins_ssl=YES force_local_data_ssl=YES \
  require_ssl_reuse=YES "rsa_cert_file=$work/tls.crt" "rsa_private_key_file=$work/tls.key"

# TLS from the start, on the port that has it.
ftp_server 990 30200 ssl_enable=YES implicit_ssl=YES require_ssl_reuse=YES \
  "rsa_cert_file=$work/tls.crt" "rsa_private_key_file=$work/tls.key"

telnetd=$(command -v telnetd || command -v in.telnetd || echo /usr/sbin/telnetd)
socat TCP-LISTEN:2323,bind=127.0.0.1,reuseaddr,fork "EXEC:$telnetd" &
pids+=($!)
# A device that sends back what it gets.
socat PTY,link="$work/serial",raw,echo=0,mode=666 EXEC:cat &
pids+=($!)
sleep 2

SERVERS="$work" "$@"
