#!/usr/bin/env bash
# Opens the app on virtual screens and takes pictures of it. Run by
# test-servers.sh, whose SSH server is in the pictures. Usage:
# test-servers.sh pictures.sh <app> <folder for the pictures> [name ...]
set -uo pipefail
app=$(realpath "$1"); out=$(realpath -m "$2"); shift 2
names=("$@")
mkdir -p "$out/readme"
work=$(mktemp -d)
chmod 755 "$work"
trap 'rm -rf "$work"' EXIT
export app out work

# What is on the server.
home=$(getent passwd shelltool | cut -d: -f6)
rm -rf "$home/shop" "$home/backup" "$home/test place"*
touch "$home/.hushlogin"
mkdir -p "$home/shop/html" "$home/shop/k8s" "$home/backup"
cat > "$home/shop/compose.yaml" <<'F'
services:
  web:
    image: nginx:alpine
    ports:
      - "8080:80"
    volumes:
      - ./html:/usr/share/nginx/html:ro
    depends_on:
      - db
    restart: unless-stopped

  db:
    image: postgres:17-alpine
    environment:
      POSTGRES_PASSWORD: ${DB_PASSWORD}
    volumes:
      - data:/var/lib/postgresql/data
    
volumes:
  data:
F
echo '<h1>Shop</h1>' > "$home/shop/html/index.html"
printf 'DB_PASSWORD=change-me\n' > "$home/shop/.env"
printf 'apiVersion: v1\nkind: Namespace\nmetadata:\n  name: shop\n' > "$home/shop/k8s/namespace.yaml"
head -c 3000000 /dev/zero > "$home/backup/2026-01-04.tar.gz"
echo '# Notes' > "$home/notes.md"
chown -R shelltool: "$home/shop" "$home/backup" "$home/notes.md"
# And on this computer.
mkdir -p "$work/me/Projects/website" "$work/me/Documents" "$work/me/Downloads"
echo '<h1>Hello</h1>' > "$work/me/Projects/website/index.html"
echo 'body {}' > "$work/me/Projects/website/style.css"
head -c 420000 /dev/zero > "$work/me/Downloads/photo.jpg"

cat > "$work/settings.json" <<F
{"format": 1, "settings": {"font-size": 14, "private-shells": true, "hidden-files": false,
  "hosts": {"127.0.0.1:2222": "$(cut -d' ' -f1,2 "$SERVERS/host.pub")"},
  "snippets": [{"text": "docker compose logs -f {{service=web}}", "about": "Follow the log of a service"}],
  "profiles": [
    {"id": 1, "name": "shop", "group": "Work", "kind": "ssh", "host": "127.0.0.1", "port": 2222, "user": "shelltool", "key": "$SERVERS/plain", "agent": false},
    {"id": 2, "name": "backup", "group": "Work", "kind": "sftp", "host": "backup.example.com", "user": "admin"},
    {"id": 3, "name": "router", "group": "Home", "kind": "telnet", "host": "192.168.1.1", "port": 23},
    {"id": 4, "name": "web space", "group": "Home", "kind": "ftps", "host": "ftp.example.com", "port": 21, "user": "me"},
    {"id": 5, "name": "switch console", "group": "Home", "kind": "serial", "host": "/dev/ttyUSB0", "baud": 9600}
  ]}}
F

# Each has its own screen, because two run at the same time.
display=120

# picture <name> <steps> <arguments of the app> ... The steps are commands for
# xdotool, split by commas. "wait 2" waits.
picture() {
  local name=$1 steps=$2; shift 2
  if (( ${#names[@]} )) && [[ ! " ${names[*]} " == *" $name "* ]]; then return; fi
  while (( $(jobs -rp | wc -l) >= 2 )); do wait -n; done
  sed "s/{\"font-size\"/{\"theme\": \"${THEME:-system}\", \"font-size\"/" "$work/settings.json" > "$work/$name.json"
  display=$((display + 1))
  NAME=$name STEPS=$steps HOME="$work/me" xvfb-run -n $display -s '-screen 0 1240x780x24' bash -c '
    "$app" "$@" --settings "$work/$NAME.json" >"$out/$NAME.log" 2>&1 & pid=$!
    for _ in {1..60}; do
      window=$(xdotool search --onlyvisible --name "Shell Tool" 2>/dev/null | tail -n 1)
      [[ -n "$window" ]] && break
      sleep 0.5
    done
    sleep 3
    kill -0 $pid || { echo "::error::The app ended by itself."; cat "$out/$NAME.log"; exit 1; }
    xdotool windowmove "$window" 0 0 windowfocus "$window"
    sleep 1
    IFS=, read -ra steps <<< "$STEPS"
    for step in "${steps[@]}"; do
      case $step in
        wait*) sleep ${step#wait } ;;
        *) eval "xdotool $step" ;;
      esac
      sleep 0.4
    done
    sleep 1
    kill -0 $pid || { echo "::error::The app ended by itself."; cat "$out/$NAME.log"; exit 1; }
    import -window root "$out/$NAME.png"
    # Only the window, for the README.
    import -window "$window" "$out/readme/$NAME.png"
    kill $pid' _ "$@" &
}
type() { echo "type --delay 30 '$1',key Return,wait 0.7"; }
at() { echo "mousemove $1 $2 click 1"; }
twice() { echo "mousemove $1 $2 click --repeat 2 --delay 90 1"; }
right() { echo "mousemove $1 $2 click 3"; }
files="wait 1,key ctrl+shift+e,key ctrl+shift+e,wait 2"
compose="$files,$(twice 800 147),wait 1,$(twice 800 168),wait 2"

picture terminal "$(type 'cd shop'),$(type 'ls -la --color'),$(type 'cat compose.yaml')" --dark shop
picture both "wait 1,key ctrl+shift+e,wait 2,key ctrl+shift+p,wait 1,$(at 60 417),wait 1" --light shop
picture files "$files,$(at 800 147),key F5,wait 2,$(right 800 126),wait 1" --dark shop
picture editor "$compose,$(at 500 280),key End Return,type --delay 60 'env',wait 1" --dark shop
picture menu "$compose,$(twice 500 280),wait 1,$(right 500 280),wait 1" --dark shop
THEME=blue-dark picture style "$(type 'cd shop'),$(type 'ls -la --color')" shop
THEME=warm-light picture warm "$files" shop
picture about 'key F1' --light
picture system "wait 1,key ctrl+shift+e,key ctrl+shift+e,key ctrl+shift+e,wait 12" --dark shop
picture linux "$(at 590 528),wait 1" --light
picture welcome '' --light
picture compose "$(at 745 528),wait 1,$(at 300 190),wait 1" --light
picture connection 'key ctrl+shift+n,wait 1' --light
picture password 'wait 2' --dark shelltool@127.0.0.1:2222
picture narrow "wait 1,windowsize \"\$window\" 640 400,wait 1" --light local
wait
