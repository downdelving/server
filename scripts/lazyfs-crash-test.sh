#!/usr/bin/env bash
# Runs the store's crash tests on LazyFS, on an Ubuntu machine such as a
# GitHub runner. Linux only. No workflow runs it yet: a job for it is the
# owner's to add under .github/ (proposed in server pull request "crash/step1").
#
# It installs LazyFS's build dependencies with apt (so it needs sudo), builds
# LazyFS at a pinned commit, mounts it in the foreground in the background,
# runs `crash::lazyfs_clear_cache` against the mount, and unmounts. The test
# itself, and what it does and does not show, is documented in
# crates/store/src/crash.rs: it tests write ordering and recovery when all
# unsynced data is lost, not whether any real disk honours a flush.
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
mnt="$work/mnt"
root="$work/root"
fifo="$work/faults.fifo"
done_fifo="$work/done.fifo"
config="$work/config.toml"
log="$work/lazyfs.log"

rm -rf "$work"
mkdir -p "$src" "$mnt" "$root"

echo "== installing LazyFS's build dependencies"
sudo apt-get update -q
sudo apt-get install -y -q --no-install-recommends g++ cmake libfuse3-dev fuse3

echo "== building LazyFS at $LAZYFS_REV"
git -C "$src" init -q
git -C "$src" fetch -q --depth 1 https://github.com/dsrhaslab/lazyfs "$LAZYFS_REV"
git -C "$src" checkout -q FETCH_HEAD
(cd "$src/libs/libpcache" && ./build.sh)
(cd "$src/lazyfs" && ./build.sh)

# LazyFS creates the FIFOs if they are missing; made here so that they
# exist before the test opens them.
mkfifo "$fifo" "$done_fifo"
cat > "$config" <<EOF
[faults]
fifo_path="$fifo"
fifo_path_completed="$done_fifo"
[cache]
apply_eviction=false
[cache.simple]
custom_size="1gb"
blocks_per_page=1
[filesystem]
log_all_operations=false
logfile=""
EOF

echo "== mounting LazyFS at $mnt"
# As LazyFS's scripts/mount-lazyfs.sh does, without allow_other: the test
# runs as the user that mounts.
LD_LIBRARY_PATH="$src/libs/libpcache/build" \
  "$src/lazyfs/build/lazyfs" "$mnt" --config-path "$config" \
  -o modules=subdir -o subdir="$root" -f > "$log" 2>&1 &
lazyfs_pid=$!

cleanup() {
  fusermount3 -u "$mnt" 2>/dev/null || fusermount3 -uz "$mnt" 2>/dev/null || true
  kill "$lazyfs_pid" 2>/dev/null || true
  echo "== LazyFS's log (last 40 lines)"
  tail -n 40 "$log" || true
}
trap cleanup EXIT

for _ in $(seq 1 60); do
  if mountpoint -q "$mnt"; then break; fi
  if ! kill -0 "$lazyfs_pid" 2>/dev/null; then
    echo "LazyFS exited before mounting" >&2
    exit 1
  fi
  sleep 0.5
done
mountpoint -q "$mnt" || { echo "LazyFS did not mount" >&2; exit 1; }

echo "== running the crash test on LazyFS"
cd "$repo"
out="$work/test.log"
DD_LAZYFS_DIR="$mnt" DD_LAZYFS_FIFO="$fifo" DD_LAZYFS_FIFO_DONE="$done_fifo" \
  cargo test --locked -p downdelving-store crash::lazyfs_clear_cache -- \
  --ignored --exact --nocapture 2>&1 | tee "$out"

# The test skips itself when its variables are unset; make sure it ran.
grep -q "crash test lazyfs: Stats" "$out" || {
  echo "the LazyFS crash test did not run" >&2
  exit 1
}
