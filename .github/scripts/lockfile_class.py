"""The `lockfile` check: RFD 0020, S6.

Tells a lockfile-only update (RFD 0020, S1 items 1 to 3) from any other change
to `Cargo.lock`. A pull request that changes `Cargo.lock` passes only if it
also changes a `Cargo.toml`, which is the project owner's to review (S7), or if
it changes `Cargo.lock` alone and only raises versions of packages already
there. Everything else fails, with the rule, the package and how to route the
change to him.

Standard library only (S6). Run as the workflow does:

    python3 -I .github/scripts/lockfile_class.py \\
        --base-ref main --base <base sha> --head <head sha>

Exit status 0 is a pass; anything else is a failure.

Readings of S6 where its text left a choice:

- "Cargo.lock" is the root `Cargo.lock`, the only one `server` has. A
  `Cargo.lock` anywhere else is "any other file" under rule 3. "A Cargo.toml"
  in rule 2 is a `Cargo.toml` in any directory, as `CODEOWNERS` matches it.
- "Both commits" in rule 4 are the two ends of the diff: the merge base and
  the head. Reading the base branch's tip instead would count changes made on
  `main` since the branch point as the pull request's own.
- "Anything but `version` and `package`" fails a key outside those two; a
  file without `version` (older lockfile formats) is not failed for that
  alone, but `version` appearing, vanishing or changing is.
- Packages without a `source` (the workspace's own crates) count under the
  source "none". A "registry package" is one whose source starts with
  `registry+` or `sparse+`.
- "A pre-release that was not there at the base" means a version string with
  a pre-release part that the same name and source did not have at the base.
- A version that is not valid SemVer fails, since it cannot be compared.

Beyond S6's list, it also fails closed, with the routing advice, on what
Cargo itself would never produce or a reader could take two ways: more than
one merge base, a `Cargo.lock` that is not a regular file, one that is not
UTF-8 or not TOML, a field of the wrong type, and the same name, source and
version twice.
"""

import argparse
import collections
import re
import subprocess
import sys
import tomllib

LOCKFILE = "Cargo.lock"
MANIFEST = "Cargo.toml"
REQUIRED_BASE_REF = "main"

ROUTING = (
    "To route this change to the project owner, change a Cargo.toml in the "
    "same pull request: raise the bumped dependency's requirement, or else "
    "add a comment in the root Cargo.toml naming the update. List the "
    "packages added or replaced in the pull request's description. "
    "(RFD 0020, S6.)"
)


class Failure(Exception):
    """A reason the check fails. Carries the rule and, where one applies,
    the package."""

    def __init__(self, rule, package, detail):
        self.rule = rule
        self.package = package
        self.detail = detail
        super().__init__(self.message())

    def message(self):
        what = f"package {self.package}" if self.package else "no package"
        return f"FAIL [{self.rule}] {what}: {self.detail}\n  {ROUTING}"


# --- git -------------------------------------------------------------------


def git(args, cwd=None):
    """Run git; any error fails the check (S6)."""
    try:
        result = subprocess.run(
            ["git", *args],
            cwd=cwd,
            capture_output=True,
            check=False,
        )
    except OSError as exc:
        raise Failure("git", None, f"could not run git {' '.join(args)}: {exc}")
    if result.returncode != 0:
        err = result.stderr.decode("utf-8", "replace").strip()
        raise Failure(
            "git", None, f"git {' '.join(args)} exited {result.returncode}: {err}"
        )
    return result.stdout


def require_commit(rev, cwd=None):
    """Resolve rev to a commit that exists here, or fail."""
    try:
        out = git(["rev-parse", "--verify", "--quiet", f"{rev}^{{commit}}"], cwd)
    except Failure:
        raise Failure("missing commit", None, f"{rev!r} is not a commit in this clone")
    return out.decode().strip()


def changed_paths(merge_base, head, cwd=None):
    # --no-renames: with rename detection on, moving Cargo.lock away would
    # list only its new name and look like Cargo.lock had not changed.
    out = git(["diff", "--name-only", "--no-renames", "-z", merge_base, head], cwd)
    return [p for p in out.decode("utf-8", "surrogateescape").split("\0") if p]


def merge_base_of(base, head, cwd=None):
    """The one merge base of base and head. With several (a criss-cross
    history) `git merge-base` would pick one silently, so fail instead."""
    bases = git(["merge-base", "--all", base, head], cwd).decode().split()
    if len(bases) != 1:
        raise Failure(
            "merge base",
            None,
            f"{len(bases)} merge bases ({', '.join(bases)}); merge main into the "
            "branch so that there is one",
        )
    return bases[0]


REGULAR_FILE_MODES = ("100644", "100755")


def read_lockfile(commit, cwd=None):
    """Cargo.lock at commit, parsed, or None if it is not there. It must be a
    regular file: a symlink or submodule would be read as something else."""
    listing = git(["ls-tree", "-z", commit, "--", LOCKFILE], cwd)
    entries = [e for e in listing.split(b"\0") if e]
    if not entries:
        return None
    mode = entries[0].split(b" ", 1)[0].decode("ascii", "replace")
    if mode not in REGULAR_FILE_MODES:
        raise Failure(
            "4: Cargo.lock not a regular file",
            None,
            f"Cargo.lock at {commit} has mode {mode}, not a regular file",
        )
    data = git(["show", f"{commit}:{LOCKFILE}"], cwd)
    try:
        return tomllib.loads(data.decode("utf-8"))
    except UnicodeDecodeError as exc:
        raise Failure("4: unreadable Cargo.lock", None, f"at {commit}: not UTF-8: {exc}")
    except tomllib.TOMLDecodeError as exc:
        raise Failure("4: unreadable Cargo.lock", None, f"at {commit}: {exc}")


# --- SemVer 2.0.0 precedence -----------------------------------------------

# re.ASCII: otherwise \d matches any Unicode digit ("1\u0661.0.0"). Used
# with fullmatch: otherwise "$" matches before a trailing newline ("1.0.0\n").
SEMVER = re.compile(
    r"(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)"
    r"(?:-((?:0|[1-9]\d*|\d*[A-Za-z-][0-9A-Za-z-]*)"
    r"(?:\.(?:0|[1-9]\d*|\d*[A-Za-z-][0-9A-Za-z-]*))*))?"
    r"(?:\+([0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*))?",
    re.ASCII,
)


class Version:
    """A SemVer 2.0.0 version, ordered by precedence (build metadata
    ignored)."""

    def __init__(self, text):
        m = SEMVER.fullmatch(text)
        if not m:
            raise ValueError(text)
        self.text = text
        self.core = (int(m.group(1)), int(m.group(2)), int(m.group(3)))
        self.pre = tuple(m.group(4).split(".")) if m.group(4) else ()

    @property
    def is_prerelease(self):
        return bool(self.pre)

    def key(self):
        # A release outranks any pre-release of the same core. Among
        # identifiers, numeric ones compare numerically and rank below
        # alphanumeric ones; a longer list wins when all before are equal.
        if not self.pre:
            return (self.core, 1, ())
        ids = tuple((0, int(i), "") if i.isdigit() else (1, 0, i) for i in self.pre)
        return (self.core, 0, ids)

    def __lt__(self, other):
        return self.key() < other.key()


def parse_version(text, package):
    try:
        return Version(text)
    except (ValueError, TypeError):
        raise Failure(
            "4: version not SemVer", package, f"version {text!r} cannot be compared"
        )


# --- the rules ------------------------------------------------------------


def is_manifest(path):
    return path == MANIFEST or path.endswith("/" + MANIFEST)


def is_registry(source):
    return source is not None and source.startswith(("registry+", "sparse+"))


def label(name, source):
    return f"{name} ({source or 'no source'})"


def malformed(detail, package=None):
    return Failure("4: malformed Cargo.lock", package, detail)


def group(lock):
    """Packages by (name, source), each list sorted by SemVer precedence.
    Fails on anything Cargo would not have written: a field of the wrong
    type, or the same name, source and version twice."""
    packages = lock.get("package", [])
    if not isinstance(packages, list):
        raise malformed("package is not an array of tables")
    groups = collections.defaultdict(list)
    for pkg in packages:
        if not isinstance(pkg, dict):
            raise malformed("a [[package]] is not a table")
        name, source = pkg.get("name"), pkg.get("source")
        if not isinstance(name, str) or not name:
            raise malformed(f"a package has name {name!r}, not a string")
        if source is not None and not isinstance(source, str):
            raise malformed(f"source is {type(source).__name__}, not a string", label(name, None))
        pkg_label = label(name, source)
        for field in ("version", "checksum"):
            if field in pkg and not isinstance(pkg[field], str):
                raise malformed(f"{field} is {type(pkg[field]).__name__}, not a string", pkg_label)
        version = parse_version(pkg.get("version"), pkg_label)
        if any(v.text == version.text for v, _ in groups[(name, source)]):
            raise Failure("4: duplicate package", pkg_label, f"version {version.text} appears twice")
        groups[(name, source)].append((version, pkg))
    for entries in groups.values():
        entries.sort(key=lambda e: (e[0].key(), e[0].text))
    return groups


def compare_lockfiles(base, head):
    """Rule 4's list, in S6's order. Returns every failure found."""
    failures = []
    if base is None or head is None:
        at = "the merge base" if base is None else "the head"
        return [Failure("4: Cargo.lock missing", None, f"Cargo.lock is missing at {at}")]

    for side, lock in (("merge base", base), ("head", head)):
        extra = sorted(set(lock) - {"version", "package"})
        if extra:
            failures.append(
                Failure(
                    "4: top-level keys",
                    None,
                    f"Cargo.lock at the {side} has top-level keys other than "
                    f"version and package: {', '.join(extra)}",
                )
            )
    if failures:
        return failures

    if base.get("version") != head.get("version"):
        failures.append(
            Failure(
                "4: lockfile version changed",
                None,
                f"version {base.get('version')!r} became {head.get('version')!r}",
            )
        )

    try:
        base_groups, head_groups = group(base), group(head)
    except Failure as f:
        return failures + [f]
    for key in sorted(set(base_groups) | set(head_groups), key=lambda k: (str(k[0]), str(k[1]))):
        name, source = key
        pkg = label(name, source)
        b, h = base_groups.get(key, []), head_groups.get(key, [])
        if len(b) != len(h):
            failures.append(
                Failure(
                    "4: package added or removed",
                    pkg,
                    f"{len(b)} at the merge base, {len(h)} at the head "
                    "(counted by name and source; a changed source counts as "
                    "one removed and one added)",
                )
            )
            continue
        base_versions = {v.text for v, _ in b}
        for (bv, bp), (hv, hp) in zip(b, h):
            where = f"{bv.text} -> {hv.text}"
            if hv < bv:
                failures.append(Failure("4: version lowered", pkg, where))
            if hv.is_prerelease and hv.text not in base_versions:
                failures.append(
                    Failure("4: new pre-release", pkg, f"{where}: {hv.text} is a pre-release not there at the base")
                )
            if is_registry(source) and ("checksum" in bp) != ("checksum" in hp):
                gained = "gained" if "checksum" in hp else "lost"
                failures.append(Failure("4: checksum gained or lost", pkg, f"{where}: {gained} its checksum"))
            elif bv.text == hv.text and bp.get("checksum") != hp.get("checksum"):
                failures.append(
                    Failure("4: checksum changed at the same version", pkg, f"{hv.text}: checksum changed")
                )
    return failures


def check(base_ref, base, head, cwd=None):
    """Run S6's check. Returns (passed, lines to print)."""
    if base_ref != REQUIRED_BASE_REF:
        f = Failure(
            "base not main",
            None,
            f"the pull request is into {base_ref!r}, not {REQUIRED_BASE_REF!r}; "
            "a result against another base is never green",
        )
        return False, [f.message()]
    try:
        base_sha = require_commit(base, cwd)
        head_sha = require_commit(head, cwd)
        merge_base = merge_base_of(base_sha, head_sha, cwd)
        paths = changed_paths(merge_base, head_sha, cwd)

        # 1.
        if LOCKFILE not in paths:
            return True, ["PASS [1] Cargo.lock is unchanged."]
        # 2.
        manifests = [p for p in paths if is_manifest(p)]
        if manifests:
            return True, [
                f"PASS [2] a Cargo.toml changed ({', '.join(manifests)}), so the "
                "project owner's review is already required."
            ]
        # 3.
        others = [p for p in paths if p != LOCKFILE]
        if others:
            f = Failure(
                "3: other files changed",
                None,
                "Cargo.lock changed together with: " + ", ".join(others),
            )
            return False, [f.message()]
        # 4.
        failures = compare_lockfiles(read_lockfile(merge_base, cwd), read_lockfile(head_sha, cwd))
    except Failure as f:
        return False, [f.message()]
    except Exception as exc:  # fail closed, with the advice, never a traceback
        f = Failure("internal error", None, f"{type(exc).__name__}: {exc}")
        return False, [f.message()]
    if failures:
        return False, [f.message() for f in failures]
    # 5.
    return True, ["PASS [5] Cargo.lock changed alone, and only raises versions of packages already there."]


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--base-ref", required=True, help="the pull request's base branch")
    parser.add_argument("--base", required=True, help="the base commit")
    parser.add_argument("--head", required=True, help="the head commit")
    args = parser.parse_args(argv)
    passed, lines = check(args.base_ref, args.base, args.head)
    for line in lines:
        print(line, file=sys.stdout if passed else sys.stderr)
    return 0 if passed else 1


if __name__ == "__main__":
    sys.exit(main())
