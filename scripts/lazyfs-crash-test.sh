#!/usr/bin/env bash
# Runs the store's and the use log's crash tests on LazyFS, on an Ubuntu
# machine such as a GitHub runner. Linux only. The `crash` workflow,
# .github/workflows/crash.yml, runs it.
#
# It installs LazyFS's build dependencies with apt (so it needs sudo), builds
# LazyFS at a pinned commit, mounts it twice (one mount for the data
# directory, one for the ledger's second copy, so that they are on different
# devices as RFD 0006 P32 requires), runs `lazyfs_clear_cache` from
# crates/store/tests/crash.rs against the mounts; then mounts it a third time
# and runs `lazyfs_clear_cache` from crates/downdelving/tests/uselog_crash.rs
# (the real server, its data directory on the mount) against that; and
# unmounts. Each test, and what it does and does not show, is documented in
# its file: they test write ordering and recovery when all unsynced data is
# lost, not whether any real disk honours a flush. The use log's test has a
# mount of its own because LazyFS writes to its completion FIFO after every
# command, and the store's test closes its reader of that FIFO when it ends.
#
# LazyFS: https://github.com/dsrhaslab/lazyfs (Ramos et al., VLDB 2024).
# DD_CRASH_ITERATIONS sets the number of kills in each test (the tests'
# defaults if unset); DD_CRASH_SEED repeats a run.
#
# On Ubuntu 24.04 (noble) the FUSE packages are installed at pinned
# versions, from the release pocket so that they stay available; g++ and
# cmake come with GitHub's Ubuntu images and are installed, pinned, only if
# missing. Elsewhere, or with DD_LAZYFS_APT_UNPINNED set, nothing is pinned.
set -euo pipefail

# Tag 0.3.1.
LAZYFS_REV=045a0b3a1126725e693934e29d3ba15e08cc39ec

repo=$(cd "$(dirname "$0")/.." && pwd)
work="${RUNNER_TEMP:-${TMPDIR:-/tmp}}/dd-lazyfs"
src="$work/src"

rm -rf "$work"
mkdir -p "$src"

echo "== installing LazyFS's build dependencies"
# shellcheck source=/dev/null
. /etc/os-release
if [ "${VERSION_CODENAME:-}" = noble ] && [ -z "${DD_LAZYFS_APT_UNPINNED:-}" ]; then
  pkgs=("fuse3=3.14.0-5build1" "libfuse3-3=3.14.0-5build1" "libfuse3-dev=3.14.0-5build1")
  command -v g++ > /dev/null || pkgs+=("g++=4:13.2.0-7ubuntu1")
  command -v cmake > /dev/null || pkgs+=("cmake=3.28.3-1build7" "cmake-data=3.28.3-1build7")
else
  echo "warning: not Ubuntu 24.04, or DD_LAZYFS_APT_UNPINNED is set: packages are not pinned" >&2
  pkgs=(g++ cmake libfuse3-dev fuse3)
fi
sudo apt-get update -q
sudo apt-get install -y -q --no-install-recommends --allow-downgrades "${pkgs[@]}"

echo "== building LazyFS at $LAZYFS_REV"
git -C "$src" init -q
git -C "$src" fetch -q --depth 1 https://github.com/dsrhaslab/lazyfs "$LAZYFS_REV"
git -C "$src" checkout -q FETCH_HEAD
# LazyFS implements no `mknod`, so a Unix socket cannot be bound on it
# ("Function not implemented"), and the use log's test runs the real
# server, which binds its door's socket in its data directory. This adds
# one that passes sockets and FIFOs straight through to the directory
# beneath, as LazyFS passes `mkdir`; it touches no cache, so it changes
# nothing about what is or is not synced.
git -C "$src" apply <<'PATCH'
diff --git a/lazyfs/include/lazyfs/lazyfs.hpp b/lazyfs/include/lazyfs/lazyfs.hpp
index 5fcff7c..bc1f0ae 100644
--- a/lazyfs/include/lazyfs/lazyfs.hpp
+++ b/lazyfs/include/lazyfs/lazyfs.hpp
@@ -342,6 +342,8 @@ class LazyFS : public Fusepp::Fuse<LazyFS> {
 
     static int lfs_mkdir (const char* path, mode_t mode);
 
+    static int lfs_mknod (const char* path, mode_t mode, dev_t rdev);
+
     static int lfs_access (const char* path, int mask);
 
     static int lfs_getattr (const char*, struct stat*, struct fuse_file_info*);
diff --git a/lazyfs/src/lazyfs.cpp b/lazyfs/src/lazyfs.cpp
index 4709ff3..34c8de9 100644
--- a/lazyfs/src/lazyfs.cpp
+++ b/lazyfs/src/lazyfs.cpp
@@ -1918,6 +1918,20 @@ int LazyFS::lfs_mkdir (const char* path, mode_t mode) {
     return 0;
 }
 
+// Added by downdelving's scripts/lazyfs-crash-test.sh: sockets and FIFOs,
+// passed straight through, so that a server can bind its Unix socket here.
+int LazyFS::lfs_mknod (const char* path, mode_t mode, dev_t rdev) {
+
+    if (!S_ISSOCK (mode) && !S_ISFIFO (mode))
+        return -EPERM;
+
+    int res = mknod (path, mode, rdev);
+    if (res == -1)
+        return -errno;
+
+    return 0;
+}
+
 int LazyFS::lfs_link (const char* from, const char* to) {
 
     this_ ()->trigger_crash_fault ("link", "before", from, to, CLEAR);
PATCH
(cd "$src/libs/libpcache" && ./build.sh)
(cd "$src/lazyfs" && ./build.sh)

pids=()
names=()
cleanup() {
  for name in "${names[@]}"; do
    fusermount3 -u "$work/$name/mnt" 2>/dev/null ||
      fusermount3 -uz "$work/$name/mnt" 2>/dev/null || true
  done
  for p in "${pids[@]}"; do kill "$p" 2>/dev/null || true; done
  for name in "${names[@]}"; do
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
custom_size="256mb"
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
  names+=("$1")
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

# Every LazyFS process mounted so far must be running: a test fails after a
# timeout if one dies, and this says which.
lazyfs_alive() {
  local name
  local i=0
  for name in "${names[@]}"; do
    if ! kill -0 "${pids[$i]}" 2>/dev/null; then
      echo "LazyFS for $name (pid ${pids[$i]}) is not running; see its log below" >&2
      return 1
    fi
    i=$((i + 1))
  done
}

mount_lazyfs data
mount_lazyfs second
lazyfs_alive

echo "== running the crash test on LazyFS"
cd "$repo"
out="$work/test.log"
DD_LAZYFS_DATA_DIR="$work/data/mnt" \
DD_LAZYFS_SECOND_DIR="$work/second/mnt" \
DD_LAZYFS_FIFOS="$work/data/faults.fifo,$work/second/faults.fifo" \
DD_LAZYFS_DONE_FIFOS="$work/data/done.fifo,$work/second/done.fifo" \
  cargo test --locked -p downdelving-store --test crash lazyfs_clear_cache -- \
  --ignored --exact --nocapture 2>&1 | tee "$out" || {
  lazyfs_alive || true
  exit 1
}
lazyfs_alive

# The test skips itself when its variables are unset; make sure it ran.
grep -q "crash test lazyfs: Stats" "$out" || {
  echo "the LazyFS crash test did not run" >&2
  exit 1
}

mount_lazyfs uselog
lazyfs_alive

echo "== running the use log's crash test on LazyFS"
out="$work/uselog-test.log"
DD_LAZYFS_UL_DIR="$work/uselog/mnt" \
DD_LAZYFS_UL_FIFO="$work/uselog/faults.fifo" \
DD_LAZYFS_UL_DONE_FIFO="$work/uselog/done.fifo" \
  cargo test --locked -p downdelving --test uselog_crash lazyfs_clear_cache -- \
  --ignored --exact --nocapture 2>&1 | tee "$out" || {
  lazyfs_alive || true
  exit 1
}
lazyfs_alive

grep -q "use log crash test ulz: Stats" "$out" || {
  echo "the use log's LazyFS crash test did not run" >&2
  exit 1
}
