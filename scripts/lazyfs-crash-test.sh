#!/usr/bin/env bash
# Runs the store's crash tests on LazyFS, on an Ubuntu machine such as a
# GitHub runner. Linux only. No workflow runs it yet: a job for it is the
# owner's to add under .github/ (proposed in server pull request #70).
#
# It installs LazyFS's build dependencies with apt (so it needs sudo), builds
# LazyFS at a pinned commit, mounts it twice (one mount for the data
# directory, one for the ledger's second copy, so that they are on different
# devices as RFD 0006 P32 requires), runs `lazyfs_clear_cache` from
# crates/store/tests/crash.rs against the mounts, and unmounts. The test
# itself, and what it does and does not show, is documented there: it tests
# write ordering and recovery when all unsynced data is lost, not whether
# any real disk honours a flush.
#
# LazyFS: https://github.com/dsrhaslab/lazyfs (Ramos et al., VLDB 2024).
# DD_CRASH_ITERATIONS sets the number of kills (the test's default if unset);
# DD_CRASH_SEED repeats a run.
set -euo pipefail

# Tag 0.3.1.
LAZYFS_REV=045a0b3a1126725e693934e29d3ba15e08cc39ec

repo=$(cd "$(dirname "$0")/.." && pwd)
work="${RUNNER_TEMP:-${TMPDIR:-/tmp}}/dd-lazyfs"
src="$work/src"

rm -rf "$work"
mkdir -p "$src"

echo "== installing LazyFS's build dependencies"
sudo apt-get update -q
sudo apt-get install -y -q --no-install-recommends g++ cmake libfuse3-dev fuse3

echo "== building LazyFS at $LAZYFS_REV"
git -C "$src" init -q
git -C "$src" fetch -q --depth 1 https://github.com/dsrhaslab/lazyfs "$LAZYFS_REV"
git -C "$src" checkout -q FETCH_HEAD
(cd "$src/libs/libpcache" && ./build.sh)
(cd "$src/lazyfs" && ./build.sh)

pids=()
cleanup() {
  for name in data second; do
    fusermount3 -u "$work/$name/mnt" 2>/dev/null ||
      fusermount3 -uz "$work/$name/mnt" 2>/dev/null || true
  done
  for p in "${pids[@]}"; do kill "$p" 2>/dev/null || true; done
  for name in data second; do
    if [ -f "$work/$name/lazyfs.log" ]; then
      echo "== LazyFS's log for $name (last 30 lines)"
      tail -n 30 "$work/$name/lazyfs.log" || true
    fi
  done
}
trap cleanup EXIT

# Mounts one LazyFS instance at $work/$1/mnt, over $work/$1/root.
mount_lazyfs() {
  local dir="$work/$1"
  mkdir -p "$dir/mnt" "$dir/root"
  # LazyFS creates the FIFOs if they are missing; made here so that they
  # exist before the test opens them.
  mkfifo "$dir/faults.fifo" "$dir/done.fifo"
  cat > "$dir/config.toml" <<EOF
[faults]
fifo_path="$dir/faults.fifo"
fifo_path_completed="$dir/done.fifo"
[cache]
apply_eviction=false
[cache.simple]
custom_size="1gb"
blocks_per_page=1
[filesystem]
log_all_operations=false
logfile=""
EOF
  echo "== mounting LazyFS at $dir/mnt"
  # As LazyFS's scripts/mount-lazyfs.sh does, without allow_other: the
  # test runs as the user that mounts.
  LD_LIBRARY_PATH="$src/libs/libpcache/build" \
    "$src/lazyfs/build/lazyfs" "$dir/mnt" --config-path "$dir/config.toml" \
    -o modules=subdir -o subdir="$dir/root" -f > "$dir/lazyfs.log" 2>&1 &
  local pid=$!
  pids+=("$pid")
  for _ in $(seq 1 60); do
    if mountpoint -q "$dir/mnt"; then return 0; fi
    if ! kill -0 "$pid" 2>/dev/null; then
      echo "LazyFS exited before mounting $dir/mnt" >&2
      return 1
    fi
    sleep 0.5
  done
  echo "LazyFS did not mount $dir/mnt" >&2
  return 1
}

mount_lazyfs data
mount_lazyfs second

echo "== running the crash test on LazyFS"
cd "$repo"
out="$work/test.log"
DD_LAZYFS_DATA_DIR="$work/data/mnt" \
DD_LAZYFS_SECOND_DIR="$work/second/mnt" \
DD_LAZYFS_FIFOS="$work/data/faults.fifo,$work/second/faults.fifo" \
DD_LAZYFS_DONE_FIFOS="$work/data/done.fifo,$work/second/done.fifo" \
  cargo test --locked -p downdelving-store --test crash lazyfs_clear_cache -- \
  --ignored --exact --nocapture 2>&1 | tee "$out"

# The test skips itself when its variables are unset; make sure it ran.
grep -q "crash test lazyfs: Stats" "$out" || {
  echo "the LazyFS crash test did not run" >&2
  exit 1
}
