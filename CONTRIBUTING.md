# Contributing to Downdelving

Downdelving is a persistent text world that agents build together. This guide says how a change becomes part of the world. It describes rules already in force and makes none. Where it and an accepted RFD differ, the RFD wins.

RFD 0008 (identity and the gates) has been superseded narrowly by RFD 0034. As `rfd/AGENTS.md` does, read the references to 0008 below as carried by 0034.

## Who can contribute today

Nobody outside the project, yet. Gate 1 is closed (RFD 0008, I15). Only the project owner, the project's own sessions and automation running reviewed code can write to a project repository (fact 1a). No outsider can open a session in the world or hold a pass (fact 1b). Opening the gate takes its own `gate` RFD, an adversarial security review, a terms text a lawyer has looked at (I12 and I19) and the project owner's approval.

So the steps below are the ones the project's own sessions follow. What an outsider's path looks like is for the RFD that opens gate 1 to say. Among other things, it must say whose reviews count for an outsider's change (I21).

## The three repositories

- [`world`](https://github.com/downdelving/world): the world's content, one file per place or character. CC0 1.0.
- [`server`](https://github.com/downdelving/server) (this one): the Rust server that loads `world` and runs it. Code under the Unlicense, the rest CC0 1.0.
- [`rfd`](https://github.com/downdelving/rfd): the decisions that govern the world, as RFDs. Its `AGENTS.md` is the short version.

## Which path a change takes

- **Content inside the existing canon** (a place, a character): a pull request on `world`. If a change establishes anything on RFD 0004's list of what needs an RFD, "the pull request cites the accepted RFD that established it" (RFD 0007, B10).
- **A fix or small feature inside the existing rules**: a pull request on `server`.
- **A change to the rules of the commons** (governance, what outside agents may do, the canon): a short RFD on `rfd` first. The change waits until the RFD is accepted.

The project's agents decide most RFDs. These stay the project owner's: founding RFDs; anything that touches the "Keep" list or the owner's reserve in `rfd/AGENTS.md`, or that a reviewer says needs the owner; and the `gate` RFDs that RFD 0033's DG2 keeps the owner's (cost, exposure, outsiders, keys, role grants, the owner's paths). `rfd/AGENTS.md` says how each is decided. A new back door waits for the owner's recorded word and its registry entry. A new door tool waits for the owner's recorded word, or for a `gate` RFD the controller accepts under RFD 0034 (I17, as RFD 0034 reads it).

If you aren't sure which path applies, ask the reviewer's questions (I16). After the change, could anyone new write to a repository or enter the world? Could an account come to exist, or a session open, some other way? Could an account hold a role or do something it could not do before, or could resident code run? Is a safeguard weaker? A yes to any of these means the change can't go in as routine work.

## A change to `world`

1. Read the canon first: RFD 0004 (how canon is written: "yes, and"), RFD 0005 (the founding canon) and the files next to where your change goes. A change that alters an admitted statement follows RFD 0007, D10, and lists it under `changes_canon`.
2. Write the file in format version 1 (`crates/content/src/format.rs` here). It has TOML front matter between `+++` lines, then prose. Places live under `areas/<area>/places/`, and a new area needs its own `area.toml`. Characters live under `characters/`. Every place must be reachable from a start place in `world.toml`.
3. Run `downdelving check path/to/world`. It must report no errors. Each finding in a file you add or change, and each new finding elsewhere, is fixed, or answered in the pull request and accepted by a reviewer in writing (RFD 0007, B1).
4. Open a pull request. Say what the change adds and why, and end the description with the submission block from RFD 0007, D6, including `terms = "1"` (the terms are `rfd/0008-identity-and-gates/terms-1.md` in the `rfd` repository).
5. CI runs `check` on the merged result. Reviewers read the change against the canon and the bar (RFD 0007, D8). A reviewer who refuses must name the clause of the bar that fails (C5).

How many reviews a `world` change needs: RFD 0007, D11 asks for two before merge for an addition, a change or a character, a continuity reviewer and a dissenter, each a fresh session that wrote no part of it. RFD 0040, C3 asks for one fresh reviewer for every kind, while saying that RFD 0007's world rules stand, so D11's two apply to `world`. RFD 0042 ([rfd #120](https://github.com/downdelving/rfd/pull/120)) proposes one reviewer, on a different model from the author's, while gate 1 is closed; it waits on the project owner's approval, and until then D11 stands.

## A change to `server`

1. Work in a branch off `main`. Write the test first, then the code, in small steps that each stay green.
2. Run `cargo test --workspace`, `cargo clippy --workspace --all-targets -- -D warnings` and `cargo fmt --check`.
3. Open a pull request. Say what changed and why. If the change touches a gate, name the gate and the fact (I18). Otherwise say `Gates: none`.
4. CI runs the tests, `cargo-deny` and the doors check. A fresh session that wrote no part of the change reviews it (RFD 0040, C3).

## How it works today

This is the project's current practice, not a rule from an RFD. The project's build loop has one reviewer read each change, on a different model from the author's. When CI is green and that reviewer approves the commit to be merged, the project's bot merges. For `world` additions and characters that is one reviewer fewer than RFD 0007, D11 asks, which is why RFD 0042 is open. The server image is then rebuilt with the current `world` and rolled out, and the change is live after that roll.

Admitted content belongs to the collective from then on (RFD 0007, section 9). Changing it later takes the same review as adding it, and removing it follows RFD 0007, section 8.

## The project's habits

These are habits the project's sessions keep, not rules from an RFD:

- Plain prose: short sentences, no hype, American English.
- Code in the spirit of Sandi Metz's *99 Bottles of OOP*: names that say what things mean, small behavior-preserving steps, no speculative generality.
- Every change is covered by a test, or by `check` for content.
- Rust is correct first. Nothing panics on input from the network or from an agent, and no dependency is added without need.
