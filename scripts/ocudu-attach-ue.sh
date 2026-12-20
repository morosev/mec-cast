#!/bin/bash
# Bring the local-5g radio up behind the UE container, and route the edge over it.
#
#   bash scripts/ocudu-attach-ue.sh [-R] [-n] [-S] [-c CONTAINER] [-a N6_ADDR] [-m MTU] [-w SECONDS]
#
#   (default)     prepare the host, point ue1 at the UE container, (re)start the
#                 CU, the DU and srsUE if the link is not already up, route the edge
#   -R            restart the radio even if the link is up: after editing
#                 cu_zmq.yaml / du_zmq.yaml / ue_zmq.conf, or to retry E2 after
#                 the RIC's 60 s
#   -n            do not touch the radio: print what to restart and wait for it
#                 (the old, manual behaviour)
#   -S            stop the radio (srsUE, the DU, then the CU) and reset ue1; nothing else
#   -c CONTAINER  the UE container          (default mec5g-lidar-client-1)
#   -a N6_ADDR    edge address on the N6 side (default 10.53.1.1)
#   -m MTU        tun_srsue MTU             (default 1400: room for GTP-U)
#   -w SECONDS    how long to wait for the PDU session (default 120; 300 with -n)
#
# The radio runs in three root tmux sessions, so the consoles stay usable:
#   sudo tmux attach -t cu   sudo tmux attach -t du   sudo tmux attach -t srsue (t: trace)
#   detach with Ctrl-b d. Console copies: /tmp/{cu,du,srsue}.console.
#
# Where things are (as in docs/guides/local-5g-ocudu.md; override if yours differ):
#   CU_BIN     ~/build/mec-cast-ocudu/apps/cu/ocu  CU_CONF  deploy/local-5g/cu_zmq.yaml
#   DU_BIN     ~/build/mec-cast-ocudu/apps/du/odu  DU_CONF  deploy/local-5g/du_zmq.yaml
#   SRSUE_BIN  ~/src/srsRAN_4G/build/srsue/src/srsue  UE_CONF ~/ran-configs/ue_zmq.conf
#   OCUDU_DOCKER  ~/src/ocudu/docker  (the Open5GS core's compose project)
#   SLICE_SD   000001: the SD the subscriber's slice gets in the core (see 1. below)
#
# Safe to run any time, and it is the one step to repeat after ANY of:
#   * the UE container was recreated (`make up-local-5g` after a new commit,
#     RAN=1, a changed knob, down/up): it has a new netns, and ue1 names the old;
#   * the CU, the DU or srsUE stopped or was restarted by hand: the new tun_srsue comes
#     up without the route or the MTU;
#   * a host reboot (it redoes the per-boot setup too).
#
# What it does:
#   1. per-boot host setup, idempotent: SCTP, the Open5GS core (waiting for its
#      AMF), the UE-pool return route (what ~/ran-configs/up.sh does), and the
#      subscriber's slice SD: the core provisions SST 1 without one whenever its
#      container is created, and the AMF then refuses the UE ("No Allowed-NSSAI");
#   2. points /run/netns/ue1 at the container's network namespace -- the name
#      srsUE's `[gw] netns = ue1` opens at start, which is how tun_srsue lands
#      inside the container;
#   3. if the link is not up (or -R): stops srsUE, the DU and the CU; starts the
#      CU and waits for "CU started" (it has reached the AMF and listens for F1),
#      then the DU and "DU started" (F1 is up), then srsUE, and waits for the PDU
#      session. ZMQ has no resynchronisation, so all three restart together;
#   4. sets the MTU, disables IPv6 (router solicitations the UPF rejects), and
#      routes N6_ADDR/32 via tun_srsue. Only that address: the container's
#      default route stays on the compose bridge for logging and admin.
#
# Start the RIC (deploy/lab/ric/oran-sc-ric.sh up, or flexric.sh up) BEFORE this when you use E2: the DU
# sets up E2 when it starts. The UE container waits for exactly the route of
# step 4 before it opens its Zenoh session (deploy/compose/local-5g.yml), so it
# starts on its own. Procedure: docs/guides/local-5g-ocudu.md.
set -euo pipefail

CONTAINER=mec5g-lidar-client-1
N6_ADDR=10.53.1.1
MTU=1400
WAIT=
MODE=auto
NS=ue1
TUN=tun_srsue

ROOT_DIR="$(cd "$(dirname "$0")/.." && pwd)"
# Resolved as the invoking user, before sudo, so ~ means their home.
OCUDU_BUILD=${OCUDU_BUILD_DIR:-$HOME/build/mec-cast-ocudu}   # deploy/lab/ocudu/build.sh
export CU_BIN=${CU_BIN:-$OCUDU_BUILD/apps/cu/ocu}
export DU_BIN=${DU_BIN:-$OCUDU_BUILD/apps/du/odu}
export CU_CONF=${CU_CONF:-$ROOT_DIR/deploy/local-5g/cu_zmq.yaml}
export DU_CONF=${DU_CONF:-$ROOT_DIR/deploy/local-5g/du_zmq.yaml}
export SLICE_SD=${SLICE_SD:-000001}
CORE_CONTAINER=${CORE_CONTAINER:-open5gs_5gc}
export SRSUE_BIN=${SRSUE_BIN:-$HOME/src/srsRAN_4G/build/srsue/src/srsue}
export UE_CONF=${UE_CONF:-$HOME/ran-configs/ue_zmq.conf}
export OCUDU_DOCKER=${OCUDU_DOCKER:-$HOME/src/ocudu/docker}

while getopts "RnSc:a:m:w:h" opt; do
  case "$opt" in
    R) MODE=restart ;;
    n) MODE=manual ;;
    S) MODE=stop ;;
    c) CONTAINER=$OPTARG ;;
    a) N6_ADDR=$OPTARG ;;
    m) MTU=$OPTARG ;;
    w) WAIT=$OPTARG ;;
    h) sed -n '2,50p' "$0"; exit 0 ;;
    *) exit 2 ;;
  esac
done
WAIT=${WAIT:-$([ "$MODE" = manual ] && echo 300 || echo 120)}

if [ "$(id -u)" -ne 0 ]; then
  exec sudo -E bash "$0" "$@"
fi

in_ns() { ip netns exec "$NS" "$@"; }
# No `cmd | grep -q` anywhere: under pipefail, grep -q exits at the first match,
# the writer dies of SIGPIPE, and the pipeline reports failure for a match.
has_ip() { [ -n "$(in_ns ip -4 -o addr show dev "$TUN" 2>/dev/null)" ]; }
host_has_n6() { [ -n "$(ip -4 -o addr show | awk 'index($4, "10.53.1.1/") == 1')" ]; }

# --- the radio processes ---------------------------------------------------
# SIGINT, as Ctrl-C would: OCUDU writes its pcaps only on a clean exit.
stop_proc() {
  local name=$1
  pgrep -x "$name" >/dev/null || return 0
  echo "==> stopping $name"
  pkill -INT -x "$name" || true
  for _ in $(seq 1 15); do pgrep -x "$name" >/dev/null || return 0; sleep 1; done
  echo "    $name ignored SIGINT for 15 s; killing it"
  pkill -KILL -x "$name" || true
  sleep 1
}

stop_radio() {
  stop_proc srsue                     # UE first: it would only log the DU vanishing
  stop_proc odu                       # then the DU, so the CU sees F1 close
  stop_proc ocu
  local s
  for s in srsue du cu; do tmux kill-session -t "$s" 2>/dev/null || true; done
}

# One root tmux session per process. The command is typed into a shell rather
# than given to new-session, so the console is piped to a file from the first
# line, and a process that dies leaves its last words on screen.
start_in_tmux() {
  local name=$1 dir=$2 cmd=$3 log=/tmp/$1.console
  : > "$log"
  tmux new-session -d -s "$name" -x 200 -y 50
  tmux pipe-pane -o -t "$name" "cat >> $log"
  tmux send-keys -t "$name" "cd '$dir' && $cmd" Enter
}

wait_for_line() {  # session pattern seconds [process]
  local name=$1 pattern=$2 secs=$3 log=/tmp/$1.console seen=0 proc=${4:-$1}
  for _ in $(seq 1 "$secs"); do
    grep -q "$pattern" "$log" 2>/dev/null && return 0
    # Gone only counts once it was there: the console holds the shell's
    # prompt before the process has even started.
    if pgrep -x "$proc" >/dev/null; then
      seen=1
    elif [ "$seen" = 1 ]; then
      break                            # it started and already exited
    fi
    sleep 1
  done
  echo "ERROR: $name did not print '$pattern' within ${secs}s. Its console:" >&2
  tail -n 15 "$log" >&2 || true
  echo "  Full output: $log, or: sudo tmux attach -t $name" >&2
  return 1
}

start_radio() {
  for f in "$CU_BIN" "$DU_BIN" "$SRSUE_BIN"; do
    [ -x "$f" ] || { echo "ERROR: $f is not built (bash deploy/lab/ocudu/build.sh; or set CU_BIN / DU_BIN / SRSUE_BIN)." >&2; exit 1; }
  done
  for f in "$CU_CONF" "$DU_CONF" "$UE_CONF"; do
    [ -r "$f" ] || { echo "ERROR: no $f (set CU_CONF / DU_CONF / UE_CONF)." >&2; exit 1; }
  done
  command -v tmux >/dev/null || { echo "ERROR: tmux is not installed: sudo apt install -y tmux" >&2; exit 1; }

  stop_radio
  echo "==> starting the CU       (sudo tmux attach -t cu)"
  start_in_tmux cu "$(dirname "$CU_BIN")" "./$(basename "$CU_BIN") -c '$CU_CONF'"
  wait_for_line cu "CU started" 60 ocu
  echo "==> starting the DU       (sudo tmux attach -t du)"
  start_in_tmux du "$(dirname "$DU_BIN")" "./$(basename "$DU_BIN") -c '$DU_CONF'"
  wait_for_line du "DU started" 60 odu
  echo "==> starting srsUE        (sudo tmux attach -t srsue; type t for the trace)"
  start_in_tmux srsue "$(dirname "$SRSUE_BIN")" "./$(basename "$SRSUE_BIN") '$UE_CONF'"
}

if [ "$MODE" = stop ]; then
  stop_radio
  if ! ip netns exec "$NS" true 2>/dev/null || [ -L "/run/netns/$NS" ]; then
    rm -f "/run/netns/$NS"; ip netns add "$NS"
    echo "==> $NS is a plain namespace again"
  fi
  exit 0
fi

# --- 1. the host ------------------------------------------------------------
modprobe sctp
# Ask Docker whether the core runs: after a reboot its bridge is back, with
# 10.53.1.1 on it, while the container stays exited.
core_runs() { [ "$(docker inspect -f '{{.State.Running}}' "$CORE_CONTAINER" 2>/dev/null)" = true ]; }
if ! core_runs || ! host_has_n6; then
  echo "==> starting the Open5GS core ($OCUDU_DOCKER)"
  (cd "$OCUDU_DOCKER" && docker compose up -d 5gc)
  for _ in $(seq 1 30); do core_runs && host_has_n6 && break; sleep 1; done
  core_runs && host_has_n6 || { echo "ERROR: the core did not come up: docker logs $CORE_CONTAINER" >&2; exit 1; }
fi
[ -n "$(ip route show 10.45.0.0/16)" ] || ip route add 10.45.0.0/16 via 10.53.1.2   # downlink return path

# The bridge is up seconds before the AMF listens, and a CU that starts in
# between is refused on N2. The core's log says when it listens.
# Only the log since the container last started: a stopped one keeps the old.
amf_listens() {
  docker logs --since "$(docker inspect -f '{{.State.StartedAt}}' "$CORE_CONTAINER")" \
    "$CORE_CONTAINER" 2>&1 | grep -c 'ngap_server()' >/dev/null
}
if docker inspect "$CORE_CONTAINER" >/dev/null 2>&1; then
  if ! amf_listens; then
    printf "==> waiting for the AMF"
    for _ in $(seq 1 90); do amf_listens && break; printf "."; sleep 1; done
    echo
    amf_listens || { echo "ERROR: the AMF never listened: docker logs $CORE_CONTAINER" >&2; exit 1; }
  fi
  # The core provisions the subscriber's slice as SST 1 with no SD whenever its
  # container is created; the cell and the CU serve SST 1 / SD $SLICE_SD (the
  # slice RAN control names), and the AMF refuses the UE: "No Allowed-NSSAI".
  IMSI=$(sed -n 's/^[[:space:]]*imsi[[:space:]]*=[[:space:]]*\([0-9]*\).*/\1/p' "$UE_CONF" | head -1)
  if [ -n "$IMSI" ] && docker exec "$CORE_CONTAINER" sh -c 'command -v mongosh' >/dev/null 2>&1; then
    changed=$(docker exec "$CORE_CONTAINER" mongosh --quiet open5gs --eval \
      "db.subscribers.updateOne({imsi:'$IMSI', 'slice.0.sst':1}, {\$set:{'slice.0.sd':'$SLICE_SD'}}).modifiedCount" 2>/dev/null || echo "?")
    case "$changed" in
      1) echo "==> subscriber $IMSI: slice SST 1 now has SD $SLICE_SD" ;;
      0) ;;
      *) echo "WARNING: could not set subscriber $IMSI's slice SD; set it in the WebUI (guide, 1.4)." >&2 ;;
    esac
  fi
fi

# --- 2. the namespace -------------------------------------------------------
PID=$(docker inspect -f '{{if .State.Running}}{{.State.Pid}}{{end}}' "$CONTAINER" 2>/dev/null || true)
if [ -z "$PID" ] || [ "$PID" = 0 ]; then
  echo "ERROR: container $CONTAINER is not running." >&2
  echo "  Start the stack first: make up-local-5g (docs/guides/local-5g-ocudu.md, 2.2)." >&2
  exit 1
fi

if [ "$(ip netns identify "$PID" 2>/dev/null)" = "$NS" ]; then
  echo "==> $NS already is $CONTAINER's namespace (pid $PID)"
  MOVED=0
else
  echo "==> pointing $NS at $CONTAINER's namespace (pid $PID)"
  ip netns del "$NS" 2>/dev/null || true
  rm -f "/run/netns/$NS"
  mkdir -p /run/netns
  ln -sfT "/proc/$PID/ns/net" "/run/netns/$NS"
  if [ "$(ip netns identify "$PID" 2>/dev/null)" != "$NS" ]; then
    echo "ERROR: $NS still does not resolve to pid $PID" >&2
    exit 1
  fi
  MOVED=1
fi
in_ns sysctl -qw net.ipv6.conf.all.disable_ipv6=1 || true

# --- 3. the radio -----------------------------------------------------------
# A tun_srsue in this namespace is proof srsUE started after ue1 pointed here.
# Without one -- or with -R -- the radio restarts; srsUE cannot be moved.
if [ "$MODE" = restart ] || ! has_ip; then
  if [ "$MODE" = manual ]; then
    echo
    echo "    Restart the radio now, in this order:"
    echo "      Ctrl-C srsUE, Ctrl-C the DU, Ctrl-C the CU"
    echo "      start the CU       -> wait for '==== CU started ==='"
    echo "      start the DU       -> wait for '==== DU started ==='"
    echo "      start srsUE        -> wait for 'PDU Session Establishment successful'"
    echo
  else
    [ "$MOVED" = 1 ] && echo "    srsUE must start after this, so its $TUN lands in the new namespace."
    start_radio
  fi
  printf "==> waiting up to %ss for the PDU session" "$WAIT"
  for _ in $(seq 1 "$WAIT"); do
    has_ip && break
    printf "."; sleep 1
  done
  echo
  if ! has_ip; then
    echo "ERROR: no $TUN with an IPv4 address in $NS after ${WAIT}s." >&2
    [ "$MODE" != manual ] && tail -n 15 /tmp/srsue.console >&2 2>/dev/null
    echo "  srsUE: /tmp/srsue.console and /tmp/ue.log; see Troubleshooting in the guide." >&2
    exit 1
  fi
fi

UE_IP=$(in_ns ip -4 -o addr show dev "$TUN" | awk '{print $4}' | cut -d/ -f1)
echo "==> srsUE is attached: $TUN $UE_IP"

# --- 4. MTU and route -------------------------------------------------------
in_ns ip link set "$TUN" mtu "$MTU"
# TUN is layer 3: no gateway or neighbour resolution needed. `replace` makes
# a re-run harmless.
in_ns ip route replace "$N6_ADDR/32" dev "$TUN"

ROUTE=$(in_ns ip route get "$N6_ADDR")
case "$ROUTE" in
  *"dev $TUN"*) echo "==> $N6_ADDR now routes over 5G: $ROUTE" ;;
  *) echo "ERROR: $N6_ADDR does not route via $TUN: $ROUTE" >&2; exit 1 ;;
esac

if in_ns ping -c 2 -W 2 "$N6_ADDR" >/dev/null 2>&1; then
  echo "==> $N6_ADDR answers across the 5G link"
else
  echo "WARNING: $N6_ADDR does not answer. Is the host's return route there?" >&2
  echo "  ip route | grep 10.45.0.0/16   (expect: via 10.53.1.2)" >&2
fi

echo
echo "The UE node starts within ~2 s:  docker logs -f $CONTAINER  -> '5G link up'"
echo "Consoles: sudo tmux attach -t cu | du | srsue   (Ctrl-b d to detach)"
