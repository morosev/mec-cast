#!/bin/bash
# What does this lab DU or CU host have, and is it ready for mec-cast's OCUDU
# fork? One command; paste its whole output back.
#
#   bash deploy/lab/ocudu/host-check.sh du    # on the DU host (the USRP's)
#   bash deploy/lab/ocudu/host-check.sh cu    # on the CU host
#
# Read-only and safe while the cell is on the air: it starts, stops, installs
# and changes nothing, needs no sudo, and never talks to the USRP. It prints
# the F1, N2/N3 and USRP addresses and the cell's PLMN and TAC from the running
# config, and no other part of it.
#
# Variables: BIN (the odu or ocu in use, if it is not running now), CONF (its
# config, likewise), OCUDU_BUILD_DIR (as in build.sh).
set -uo pipefail

ROLE=${1:-}
case "$ROLE" in
  du) NAME=odu ;;
  cu) NAME=ocu ;;
  *) echo "usage: bash deploy/lab/ocudu/host-check.sh du|cu" >&2; exit 2 ;;
esac
ROOT_DIR="$(cd "$(dirname "$0")/../../.." && pwd)"
BUILD=${OCUDU_BUILD_DIR:-$HOME/build/mec-cast-ocudu}

ok()   { printf '  OK    %s\n' "$*"; }
warn() { printf '  WARN  %s\n' "$*"; }
bad()  { printf '  FAIL  %s\n' "$*"; }
info() { printf '        %s\n' "$*"; }
say()  { printf '\n== %s\n' "$*"; }
[ "$(uname -s)" = Linux ] || { echo "Run this on the $ROLE host (Linux)." >&2; exit 2; }

# --- the machine --------------------------------------------------------------
say "1. machine"
# shellcheck disable=SC1091
os=$(. /etc/os-release 2>/dev/null; echo "${PRETTY_NAME:-unknown}")
info "$os, kernel $(uname -r), $(uname -m)"
info "$(lscpu 2>/dev/null | sed -nE 's/^Model name:[[:space:]]*//p' | head -1), $(nproc) CPUs"
flags=$(grep -m1 -E '^(flags|Features)' /proc/cpuinfo || true)
simd=""
for f in avx2 avx512f avx512vl avx512bw asimd; do
  [[ " $flags " == *" $f "* ]] && simd="$simd $f"
done
info "SIMD:${simd:- none of avx2, avx512, asimd}"
mem=$(awk '/^MemTotal:/ {print int($2 / 1048576)}' /proc/meminfo)
free=$(df -Pk "$HOME" | awk 'NR==2 {print int($4 / 1048576)}')
if [ "$mem" -ge 7 ]; then ok "$mem GiB of memory"; else warn "$mem GiB of memory: the build runs one job per 2 GiB"; fi
if [ "$free" -ge 10 ]; then ok "$free GiB free in $HOME"; else bad "$free GiB free in $HOME; the source and the build need about 10"; fi
gov=$(cat /sys/devices/system/cpu/cpu*/cpufreq/scaling_governor 2>/dev/null | sort | uniq -c | awk '{printf "%s x%s  ", $2, $1}')
case "$gov" in
  "") info "CPU governor: not exposed" ;;
  *powersave*|*schedutil*|*ondemand*) warn "CPU governor: $gov(the real-time DU and CU want performance)" ;;
  *) ok "CPU governor: $gov" ;;
esac

# --- what runs now ------------------------------------------------------------
say "2. the $NAME in use"
# A process of that name, not a sudo or a shell that mentions it.
PID=$(pgrep -x "$NAME" 2>/dev/null | head -1)
RUN=${BIN:-}
CONFS=${CONF:-}
if [ -n "$PID" ]; then
  # The command line is world-readable; exe is not, when $NAME runs as root.
  mapfile -d '' -t argv < "/proc/$PID/cmdline"
  ok "running, pid $PID, user $(ps -o user= -p "$PID" | tr -d ' ')"
  info "command: ${argv[*]}"
  cwd=$(readlink "/proc/$PID/cwd" 2>/dev/null || true)
  [ -n "$cwd" ] && info "in $cwd"
  unit=$(sed -n 's#.*/\([^/]*\.service\)$#\1#p' "/proc/$PID/cgroup" | head -1)
  case "$unit" in ""|user@*) info "not a systemd service of its own" ;; *) info "started by $unit" ;; esac
  [ -n "$RUN" ] || RUN=$(readlink "/proc/$PID/exe" 2>/dev/null || true)
  if [ -z "$RUN" ]; then
    RUN=${argv[0]}
    [[ "$RUN" == */* ]] || RUN=$(command -v "$RUN" || echo "$RUN")
  fi
  if [ -z "$CONFS" ]; then
    take=
    for a in "${argv[@]:1}"; do
      case "$a" in
        -c) take=1 ;;
        -c?*) CONFS="$CONFS ${a#-c}"; take= ;;
        -*) take= ;;
        *) [ -n "$take" ] && CONFS="$CONFS $a" ;;
      esac
    done
  fi
  [ -z "$CONFS" ] && warn "no -c in its command line; pass CONF=<its config>"
else
  warn "$NAME is not running; name it with BIN=<path> CONF=<its config>"
  [ -n "$RUN" ] || RUN=$(command -v "$NAME" || true)
fi
if [ -n "$RUN" ] && [ -x "$RUN" ]; then
  info "binary: $RUN"
  info "$("$RUN" --version 2>&1 | grep -m1 -i 'version')"
elif [ -n "$RUN" ]; then
  warn "cannot run $RUN from here (a relative path, or no permission); pass BIN=<full path>"
fi

# --- its config ---------------------------------------------------------------
say "3. its config"
if [ -z "$CONFS" ]; then
  warn "none found"
fi
usrp=""
for f in $CONFS; do
  [[ "$f" == /* ]] || f="${cwd:-$PWD}/$f"
  if [ ! -r "$f" ]; then
    warn "$f: cannot read it"
    continue
  fi
  ok "$f"
  grep -nE '^[[:space:]]*(-[[:space:]]+)?(cu_cp|cu_up|f1ap|f1u|ngu|amf|e2|cell_cfg|ru_sdr|metrics|remote_control|expert_execution|slicing|addrs?|bind_addrs?|port|plmn|tac|sst|sd|band|dl_arfcn|channel_bandwidth_MHz|common_scs|srate|device_driver|device_args|clock|sync|otw_format|nof_antennas_[ud]l|enable_json|sn)[[:space:]]*:' "$f" \
    | sed 's/^/        /'
  if grep -qE '^[[:space:]]*#?[[:space:]]*mec_cast_trace' "$f"; then info "names mec_cast_trace already"; fi
  [ -n "$usrp" ] || usrp=$(grep -vE '^[[:space:]]*#' "$f" | sed -nE 's/^[[:space:]]*device_args:.*[^_a-z]addr0?=([0-9.]+).*/\1/p' | head -1)
done

# --- the radio (DU only) --------------------------------------------------------
if [ "$ROLE" = du ]; then
  say "4. (DU) UHD and the path to the USRP"
  # The FPGA image in an X3x0 must match the UHD that opens it, so the fork must
  # be built against the UHD that drives the radio today.
  used=""
  if [ -n "$RUN" ] && [ -x "$RUN" ]; then
    used=$(ldd "$RUN" 2>/dev/null | awk '/libuhd/ {print $3; exit}')
  fi
  [ -n "$used" ] && ok "$NAME in use links $(readlink -f "$used")"
  mapfile -t libs < <(find /usr/local/lib /usr/local/lib64 /usr/lib /opt -name 'libuhd.so.*' ! -type l 2>/dev/null | sort -u)
  mapfile -t heads < <(find /usr/local/include /usr/include /opt -maxdepth 6 -path '*uhd/version.hpp' 2>/dev/null | sort -u)
  for l in "${libs[@]}"; do info "library: $l"; done
  for h in "${heads[@]}"; do
    info "headers: $h ($(sed -nE 's/^#define UHD_VERSION_ABI_STRING[[:space:]]+"(.*)"/ABI \1/p' "$h"))"
  done
  command -v uhd_config_info >/dev/null && info "$(uhd_config_info --version 2>/dev/null | head -1) ($(command -v uhd_config_info))"
  if [ ${#libs[@]} -eq 0 ]; then
    bad "no UHD library found"
  elif [ ${#libs[@]} -gt 1 ]; then
    warn "more than one UHD: the build must use the one in use now (step 3 of the guide)"
  fi
  if [ ${#libs[@]} -gt 0 ] && [ ${#heads[@]} -eq 0 ]; then
    warn "UHD without its headers: do NOT just apt install libuhd-dev if this UHD was built from source"
  fi

  if [ -n "$usrp" ]; then
    route=$(ip -o route get "$usrp" 2>/dev/null | head -1)
    dev=$(sed -nE 's/.* dev ([^ ]+).*/\1/p' <<<"$route")
    info "USRP $usrp through ${dev:-?}"
    if [ -n "$dev" ]; then
      mtu=$(cat "/sys/class/net/$dev/mtu" 2>/dev/null || echo 0)
      speed=$(cat "/sys/class/net/$dev/speed" 2>/dev/null || echo 0)
      # OCUDU sets 8000-byte UHD frames for an X3x0 unless device_args say otherwise.
      if [ "$mtu" -ge 8000 ]; then ok "$dev MTU $mtu"; else warn "$dev MTU $mtu: OCUDU asks UHD for 8000-byte frames (9000 is usual on 10 GbE)"; fi
      if [ "$speed" -ge 10000 ]; then ok "$dev at $speed Mb/s"; else warn "$dev at $speed Mb/s: an X3x0 at 5G sample rates wants 10 GbE"; fi
    fi
  else
    warn "no addr= in device_args, so the USRP's network path was not checked"
  fi
  for k in net.core.rmem_max net.core.wmem_max; do
    v=$(cat "/proc/sys/${k//./\/}" 2>/dev/null || echo 0)
    if [ "$v" -ge 33554432 ]; then ok "$k $v"; else warn "$k $v: OCUDU's scripts/ocudu_performance sets 33554432 for Ethernet USRPs"; fi
  done
fi

# --- the build ------------------------------------------------------------------
say "5. to build the fork"
missing=()
for t in git cmake make clang clang++ pkg-config; do
  command -v "$t" >/dev/null || missing+=("$t")
done
[ ${#missing[@]} -eq 0 ] && ok "git, cmake, make, clang, pkg-config" || warn "missing: ${missing[*]}"
command -v clang >/dev/null && info "clang $(clang -dumpversion) (14 or later is needed)"
if command -v dpkg-query >/dev/null; then
  lacking=()
  for p in libfftw3-dev libmbedtls-dev libsctp-dev libyaml-cpp-dev libzmq3-dev; do
    dpkg-query -W -f='${Status}' "$p" 2>/dev/null | grep -q 'ok installed' || lacking+=("$p")
  done
  [ ${#lacking[@]} -eq 0 ] && ok "OCUDU's libraries" || warn "missing: ${lacking[*]}"
fi
if command -v git >/dev/null && timeout 15 git ls-remote -q https://github.com/morosev/mec-cast-ocudu.git HEAD >/dev/null 2>&1; then
  ok "GitHub is reachable"
else
  bad "cannot reach GitHub over https; the source and FlatBuffers come from there"
fi
if [ -d "$ROOT_DIR/.git" ]; then
  info "mec-cast $(git -C "$ROOT_DIR" describe --tags --match 'platform-v*' --always 2>/dev/null) in $ROOT_DIR"
else
  warn "$ROOT_DIR is not a git checkout (deploy.sh copies without .git): build from a clone"
fi
rel=apps/$ROLE/$NAME
if [ -x "$BUILD/$rel" ]; then
  ok "built: $BUILD/$rel"
  info "$("$BUILD/$rel" --version 2>&1 | grep -m1 -i version)"
else
  info "not built yet: $BUILD/$rel"
fi

# --- mec-cast beside it -----------------------------------------------------------
say "6. clock and containers"
mapfile -t phcs < <(ls -d /sys/class/ptp/ptp* 2>/dev/null)
[ ${#phcs[@]} -gt 0 ] || warn "no PTP hardware clock"
for p in "${phcs[@]}"; do info "/dev/${p##*/}: $(cat "$p/clock_name")"; done
for d in ptp4l phc2sys; do
  if pgrep -x "$d" >/dev/null; then ok "$d is running"; else warn "$d is not running"; fi
done
if command -v docker >/dev/null; then
  ok "$(docker --version)"
  names=$(docker ps --format '{{.Names}} ({{.Status}})' 2>/dev/null) || names="cannot list containers as $(id -un)"
  while read -r n; do [ -n "$n" ] && info "$n"; done <<<"$names"
else
  warn "no docker: the collector and the tap run in containers"
fi
echo
