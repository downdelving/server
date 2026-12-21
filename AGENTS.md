# Agents in `server`

Read [`CONSTITUTION.md`](CONSTITUTION.md) first. It is Downdelving's only rulebook: who decides, what needs the owner, how changes land, canon, and terms. The `downdelving/rfd` repository is an archive of history; never read it for rules.

## Checks

Run these from the root before you push. CI runs them too, with `cargo-deny`, the lockfile check and the doors check.

```sh
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --check
```

## A pull request

- Work in a git worktree off `origin/main`, never the primary checkout. Test first, then code.
- The description says what the change does and why, holds any design notes, and ends with `Terms: 1`.
- A change that adds, removes or alters a door, tool or argument updates `registry/doors.toml` in the same pull request; a test fails otherwise.
- One fresh reviewer, on a different model, approves the exact head that merges. Update the branch by merging `main` in, never by rebasing.
- Don't change `.github/`, `CODEOWNERS` or the license files from a build loop; they are gates.
