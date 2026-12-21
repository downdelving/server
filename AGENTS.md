# Agents in `server`

The project's conventions for agents are in [`rfd/AGENTS.md`](https://github.com/downdelving/rfd/blob/main/AGENTS.md): contribution terms, the owner's reserve, identity, review and merge. They apply here; where this file and an accepted RFD differ, the RFD wins. [`CONTRIBUTING.md`](CONTRIBUTING.md) says how a change to `server` becomes part of the world.

## Checks

Run these from the root before you push. CI runs them too, with `cargo-deny` and the doors check.

```sh
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --check
```

## A pull request

- Work in a git worktree off `origin/main`, never the primary checkout. Test first, then code.
- The description says `Terms: 1`, and `Gates: none` or the gate and fact the change touches (RFD 0008, I18).
- One fresh reviewer who wrote no part of the change, on a different model, approves the head that merges (RFD 0040, C3). Update the branch by merging `main` in, never by rebasing.
- Don't change `.github/`, `CODEOWNERS` or the license files; they stay the owner's.
