#!/bin/bash
# Build mec-cast's OCUDU fork (third_party/ocudu, branch mec-cast) on the host
# that will run it: odu for the DU host, ocu (CU-CP and CU-UP in one process)
# for the CU host (the local testbed runs both), and schedlog, OCUDU's decoder
# for the scheduler trace. TARGETS="... gnb" adds the single-binary gNB.
#
#   bash deploy/lab/ocudu/build.sh                    # build what mec-cast pins
#   bash deploy/lab/ocudu/build.sh --configure-only   # preflight: are ZeroMQ and UHD found here?
#   UHD=on bash deploy/lab/ocudu/build.sh             # a host with a USRP: fail without UHD
#   limactl shell ran -- bash ~/mec-cast/deploy/lab/ocudu/build.sh   # from the Mac: in the VM
#
# Then, on the local testbed (docs/guides/local-5g-ocudu.md), which finds odu
# and ocu in the default build tree:
#   make attach-local-5g
#
# Options: Clang, Release, ZeroMQ (the local testbed's radio), the scheduler
# trace (ENABLE_SCHEDTRACE: tracer.schedtrace.* in the config, decoded by
# schedlog), and UHD when it is installed. Tests are not configured. Works
# on x86_64 (the lab) and aarch64 (the lima VM). OCUDU compiles for this CPU
# (-march=native, or -mcpu=native on aarch64), so build on the host that runs
# the binary, or pass -DMARCH=... in EXTRA_CMAKE_ARGS.
#
# The fork commit is in every binary's --version: OCUDU runs
# `git log -1 --format=%h` in its source tree on every build
# (cmake/modules/build_info.cmake.in), and `odu --version` prints
# "OCUDU 5G DU version 26.10.0 (<commit>)". A tree copied without git builds
# with an empty commit, and uncommitted changes never show. So this script
# refuses a submodule that is not at mec-cast's pin or has local changes,
# unless ALLOW_UNPINNED=1, and checks each binary's --version afterwards.
#
# Prerequisites (Ubuntu 24.04), and network access while configuring: the
# scheduler trace fetches FlatBuffers from GitHub.
#   sudo apt install -y git cmake make clang pkg-config ccache libfftw3-dev \
#     libmbedtls-dev libsctp-dev libyaml-cpp-dev libzmq3-dev
#   sudo apt install -y libuhd-dev libboost-program-options-dev   # with a USRP
#
# Variables:
#   OCUDU_SRC         source tree (default: the third_party/ocudu submodule,
#                     fetched if empty). Another checkout of the fork is built
#                     as it is, without the pin check.
#   OCUDU_BUILD_DIR   build tree (default $HOME/build/mec-cast-ocudu). Outside
#                     the repo, so the submodule stays clean; in the lima VM it
#                     is on the VM's own disk, not the Mac's.
#   TARGETS           default "odu ocu schedlog"
#   UHD               auto (default: use it when installed, and say so), on
#                     (fail without it), off
#   JOBS              parallel jobs (default: one per CPU, at most one per
#                     2 GiB of RAM; the 12 GiB VM gets 5)
#   EXTRA_CMAKE_ARGS  appended to the configure line, e.g. -DMARCH=x86-64-v3
#   ALLOW_UNPINNED=1  build the submodule as it is, off the pin or with local
#                     changes (fork development); --version then names HEAD only
set -euo pipefail

HERE="$(cd "$(dirname "$0")" && pwd)"
ROOT_DIR="$(cd "$HERE/../../.." && pwd)"
SUBMODULE=third_party/ocudu
SRC=${OCUDU_SRC:-$ROOT_DIR/$SUBMODULE}
BUILD=${OCUDU_BUILD_DIR:-$HOME/build/mec-cast-ocudu}
TARGETS=${TARGETS:-odu ocu schedlog}
UHD=${UHD:-auto}
EXTRA_CMAKE_ARGS=${EXTRA_CMAKE_ARGS:-}
ALLOW_UNPINNED=${ALLOW_UNPINNED:-}

die() { echo "ERROR: $*" >&2; exit 1; }

CONFIGURE_ONLY=
case "${1:-}" in
  "") ;;
  --configure-only) CONFIGURE_ONLY=1 ;;
  -h|--help) sed -n '2,/^set -euo pipefail/p' "$0" | sed '$d; s/^# \{0,1\}//'; exit 0 ;;
  *) echo "ERROR: unknown argument '$1' (--configure-only, --help)" >&2; exit 2 ;;
esac
case "$UHD" in auto|on|off) ;; *) die "UHD must be auto, on or off, not '$UHD'" ;; esac
[ "$(uname -s)" = Linux ] || \
  die "OCUDU builds on Linux. On the Mac, run this in the lima VM: limactl shell ran -- bash $0"

# --- source -----------------------------------------------------------------
if [ -z "${OCUDU_SRC:-}" ] && [ ! -f "$SRC/CMakeLists.txt" ]; then
  # deploy.sh copies the repo without .git and without third_party/ocudu, so
  # there is nothing to fetch it into on such a host.
  git -C "$ROOT_DIR" rev-parse --git-dir >/dev/null 2>&1 || \
    die "$SUBMODULE is empty and $ROOT_DIR is not a git checkout. Clone mec-cast on this" \
        "host, or point OCUDU_SRC at a clone of https://github.com/morosev/mec-cast-ocudu."
  echo "==> fetching $SUBMODULE (about 110 MB)"
  git -C "$ROOT_DIR" submodule update --init "$SUBMODULE"
fi
[ -f "$SRC/CMakeLists.txt" ] || die "no OCUDU source in $SRC"

# --- provenance -------------------------------------------------------------
# The commit as OCUDU itself will stamp it: the same command, the same tree.
if ! COMMIT=$(git -C "$SRC" log -1 --format=%h 2>&1) || [ -z "$COMMIT" ]; then
  die "git cannot read $SRC, so --version would carry no commit: $COMMIT" \
      "(build from a git checkout; on 'dubious ownership': git config --global --add safe.directory $SRC)"
fi
HEAD_SHA=$(git -C "$SRC" rev-parse HEAD)
problems=()
if [ -z "${OCUDU_SRC:-}" ]; then
  # The pin is the gitlink in the index: HEAD's, or a bump staged for the next commit.
  PIN=$(git -C "$ROOT_DIR" ls-files --stage -- "$SUBMODULE" | awk '$1 == "160000" {print $2}')
  if [ -z "$PIN" ]; then
    problems+=("mec-cast does not pin $SUBMODULE")
  elif [ "$PIN" != "$HEAD_SHA" ]; then
    problems+=("$SUBMODULE is at ${HEAD_SHA:0:10}, mec-cast pins ${PIN:0:10} (git submodule update $SUBMODULE)")
  fi
fi
if [ -n "$(git -C "$SRC" status --porcelain --untracked-files=no)" ]; then
  problems+=("$SRC has uncommitted changes, which --version cannot show")
fi
if [ ${#problems[@]} -gt 0 ]; then
  if [ -n "$ALLOW_UNPINNED" ] || [ -n "${OCUDU_SRC:-}" ]; then
    echo "WARNING: building anyway; --version will name commit $COMMIT and nothing more:" >&2
    printf '  - %s\n' "${problems[@]}" >&2
  else
    echo "ERROR: refusing a build that --version would misreport:" >&2
    printf '  - %s\n' "${problems[@]}" >&2
    echo "  Fix that, or ALLOW_UNPINNED=1 to build the tree as it is (fork development)." >&2
    exit 1
  fi
fi

# --- tools ------------------------------------------------------------------
for t in git cmake clang clang++; do
  command -v "$t" >/dev/null || die "$t is not installed; see the prerequisites at the top of $0"
done
clang_major=$(clang -dumpversion | cut -d. -f1)
[ "$clang_major" -ge 14 ] || die "OCUDU needs Clang 14 or later; this is $(clang -dumpversion)"
if [ -z "${JOBS:-}" ]; then
  cpus=$(nproc)
  mem_gib=$(awk '/^MemTotal:/ {print int($2 / 1048576)}' /proc/meminfo)
  JOBS=$(( mem_gib / 2 < cpus ? mem_gib / 2 : cpus ))
  [ "$JOBS" -ge 1 ] || JOBS=1
fi

# --- configure --------------------------------------------------------------
# A build tree belongs to one source tree, and cmake's own refusal does not
# say what to do about it.
if [ -f "$BUILD/CMakeCache.txt" ]; then
  was=$(sed -n 's/^CMAKE_HOME_DIRECTORY:INTERNAL=//p' "$BUILD/CMakeCache.txt")
  if [ "$(cd "$was" 2>/dev/null && pwd -P)" != "$(cd "$SRC" && pwd -P)" ]; then
    die "$BUILD was configured for $was, not $SRC. Remove it, or set OCUDU_BUILD_DIR."
  fi
fi
case "$UHD" in off) enable_uhd=OFF ;; *) enable_uhd=ON ;; esac
echo "==> configuring OCUDU $COMMIT in $BUILD"
mkdir -p "$BUILD"
# CC/CXX choose the compiler when the build tree is first configured.
# shellcheck disable=SC2086  # EXTRA_CMAKE_ARGS is a list of arguments
CC=clang CXX=clang++ cmake -S "$SRC" -B "$BUILD" \
  -DCMAKE_BUILD_TYPE=Release \
  -DENABLE_ZEROMQ=ON \
  -DENABLE_SCHEDTRACE=ON \
  -DENABLE_UHD="$enable_uhd" \
  -DBUILD_TESTING=OFF \
  $EXTRA_CMAKE_ARGS

cache() { sed -n "s/^$1:[A-Z]*=//p" "$BUILD/CMakeCache.txt"; }
compiler=$(cache CMAKE_CXX_COMPILER)
[[ "$(basename "$compiler")" == clang++* ]] || \
  die "$BUILD was first configured with $compiler, not clang++. Remove it and rerun."
# Both radios drop out silently when their library is missing: the build
# succeeds and the DU fails at start with an unknown device driver.
if [ "$(cache ZEROMQ_FOUND)" != TRUE ]; then
  die "cmake did not find ZeroMQ (install libzmq3-dev, then rerun): the DU would have no ZMQ radio."
fi
uhd_lib=$(cache UHD_LIBRARIES)
uhd_inc=$(cache UHD_INCLUDE_DIRS)
if [ "$UHD" = off ]; then
  uhd_state="off (UHD=off)"
elif [ -n "$uhd_lib" ] && [ -n "$uhd_inc" ] && [[ "$uhd_lib$uhd_inc" != *NOTFOUND* ]]; then
  uhd_state="yes, $uhd_lib"
elif [ "$UHD" = on ]; then
  die "UHD=on, but cmake did not find UHD (install libuhd-dev, then rerun)."
else
  uhd_state="no: this build cannot drive a USRP (install libuhd-dev where one is attached)"
fi
echo "    compiler: $compiler ($(clang -dumpversion))   ZeroMQ: yes   UHD: $uhd_state"
if [ -n "$CONFIGURE_ONLY" ]; then
  echo "==> configured; build with: bash $0"
  exit 0
fi

# --- build ------------------------------------------------------------------
# OCUDU's CMakeLists turns ccache on by itself when it is installed. Without
# it, a fresh build tree or a cleaned one recompiles all ~1,300 files.
if command -v ccache >/dev/null; then
  cache_note="ccache on: unchanged files come from the cache"
else
  cache_note="no ccache: every fresh build tree recompiles everything (sudo apt install ccache)"
fi
echo "==> building $TARGETS with $JOBS jobs; $cache_note"
echo "    a first build compiles ~1,300 files: 7 min in the 8-CPU, 12 GiB VM (5 jobs)"
# shellcheck disable=SC2086  # TARGETS is a list of targets
cmake --build "$BUILD" --target $TARGETS -j "$JOBS"

# --- check ------------------------------------------------------------------
bin_of() {
  case "$1" in
    odu) echo apps/du/odu ;;
    ocu) echo apps/cu/ocu ;;
    gnb) echo apps/gnb/gnb ;;
    ocucp) echo apps/cu_cp/ocucp ;;
    ocuup) echo apps/cu_up/ocuup ;;
    schedlog) echo apps/examples/schedlog/schedlog ;;
  esac
}
echo "==> checking that every binary names commit $COMMIT"
bad=0
for t in $TARGETS; do
  rel=$(bin_of "$t")
  [ -n "$rel" ] || continue
  bin="$BUILD/$rel"
  [ -x "$bin" ] || die "$t was built, but $bin is missing"
  printf '  %-9s %s\n' "$t" "$bin"
  [ "$t" != schedlog ] || continue          # a decoder, with no --version
  version=$("$bin" --version 2>&1 | grep -m1 -i version) || true
  if [[ "$version" == *"($COMMIT)"* ]]; then
    printf '  %-9s %s\n' "" "$version"
  else
    echo "ERROR: $t --version says '$version', which does not name commit $COMMIT." >&2
    bad=1
  fi
  case "$t" in
    odu|gnb) printf '  %-9s links %s\n' "" \
               "$(ldd "$bin" | awk '/libzmq|libuhd/ {printf "%s ", $1}')" ;;
  esac
done
[ "$bad" = 0 ] || die "OCUDU took its commit from git while building, and got something else" \
  "(git missing from PATH then, or the repository unreadable to it: safe.directory)."

echo
echo "OCUDU $COMMIT built in $BUILD ($((SECONDS / 60)) min)."
if command -v ccache >/dev/null; then
  ccache --show-stats 2>/dev/null | grep -i -E 'hit|miss|cache size' | sed 's/^/  ccache: /' || true
fi
if [ "$BUILD" != "$HOME/build/mec-cast-ocudu" ]; then
  echo "Local testbed: CU_BIN=$BUILD/apps/cu/ocu DU_BIN=$BUILD/apps/du/odu make attach-local-5g"
fi
