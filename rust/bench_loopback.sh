#!/bin/sh
# Disposable OpenSSH loopback listener for rust/bench_compare.py.
# Ephemeral keys stay in DIR. User SSH config and known_hosts are not touched.
set -eu

usage() {
  echo "Usage: bench_loopback.sh start DIR | stop DIR" >&2
  exit 2
}

[ "${#}" -eq 2 ] || usage
[ "$1" = start ] || [ "$1" = stop ] || usage
DIR=$2
case "$DIR" in
  /*) ;;
  *)
    echo "DIR must be absolute" >&2
    exit 2
    ;;
esac
[ -d "$DIR" ] || {
  echo "missing DIR" >&2
  exit 2
}

SSHD=${SSHD:-/usr/sbin/sshd}
KEYGEN=${KEYGEN:-ssh-keygen}
PIDFILE=$DIR/sshd.pid
HOSTKEY=$DIR/ssh_host_ed25519_key
USERKEY=$DIR/id_ed25519
AUTH=$DIR/authorized_keys
CFG=$DIR/sshd_config
KNOWN=$DIR/known_hosts
PORTFILE=$DIR/sshd.port
LOG=$DIR/sshd.log

stop_sshd() {
  if [ -f "$PIDFILE" ]; then
    pid=$(cat "$PIDFILE")
    case "$pid" in *[!0-9]*|""|0|1) exit 1 ;; esac
    if [ "$(ps -p "$pid" -o comm=)" = sshd ]; then
      kill "$pid" 2>/dev/null || true
      i=0
      while [ "$i" -lt 50 ]; do
        kill -0 "$pid" 2>/dev/null || break
        i=$((i + 1))
        sleep 0.05
      done
      if kill -0 "$pid" 2>/dev/null; then
        kill -9 "$pid" 2>/dev/null || true
      fi
    fi
    rm -f "$PIDFILE"
  fi
}

if [ "$1" = stop ]; then
  stop_sshd
  exit 0
fi

[ ! -e "$PIDFILE" ] || exit 1

USER_NAME=$(id -un)
PORT=$(python3 -c 'import socket; s=socket.socket(); s.bind(("127.0.0.1",0)); print(s.getsockname()[1]); s.close()')

"$KEYGEN" -q -t ed25519 -f "$HOSTKEY" -N ""
"$KEYGEN" -q -t ed25519 -f "$USERKEY" -N ""
cp "$USERKEY.pub" "$AUTH"
chmod 600 "$AUTH" "$HOSTKEY" "$USERKEY"

PUB=$(awk '{print $1" "$2}' "$HOSTKEY.pub")
printf '[127.0.0.1]:%s %s\n' "$PORT" "$PUB" >"$KNOWN"
chmod 600 "$KNOWN"

cat >"$CFG" <<EOF
Port $PORT
ListenAddress 127.0.0.1
AddressFamily inet
HostKey $HOSTKEY
PidFile $PIDFILE
AuthorizedKeysFile $AUTH
PasswordAuthentication no
KbdInteractiveAuthentication no
PubkeyAuthentication yes
PermitRootLogin no
StrictModes yes
UsePAM no
PrintMotd no
PrintLastLog no
UseDNS no
X11Forwarding no
AllowTcpForwarding no
PermitTunnel no
PermitUserEnvironment no
LoginGraceTime 10
AllowUsers $USER_NAME
EOF

if ! "$SSHD" -t -f "$CFG" >"$LOG" 2>&1; then
  echo "sshd config rejected" >&2
  exit 1
fi

listen() {
  i=0
  while [ "$i" -lt 100 ]; do
    if [ -f "$PIDFILE" ] && python3 -c 'import socket,sys; s=socket.socket(); s.settimeout(0.2); s.connect(("127.0.0.1", int(sys.argv[1]))); s.close()' "$PORT"; then
      return 0
    fi
    i=$((i + 1))
    sleep 0.05
  done
  return 1
}

if ! "$SSHD" -f "$CFG" -E "$LOG" || ! listen; then
  stop_sshd
  echo "sshd failed to start" >&2
  exit 1
fi

echo "$PORT" >"$PORTFILE"
