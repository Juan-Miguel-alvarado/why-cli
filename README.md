# why

**git blame that answers *why*, not just *who*.**

![why explaining two ranges of lines in the ripgrep repository](docs/demo.gif)

You found a strange line. Normally that costs five steps and two context switches:
`git blame`, `git show`, hunt for the pull request in a browser, read the review, follow the
issue. `why` collapses all of it into one command

---

## Install

```sh
cargo install --git https://github.com/Juan-Miguel-alvarado/why-cli why-cli
```

Or grab a prebuilt binary for Linux, macOS or Windows from the
[releases page](https://github.com/Juan-Miguel-alvarado/why-cli/releases); every archive
ships with a SHA-256 checksum, and `SHA256SUMS` covers the whole set.

`why` needs `git` on your `PATH`. It needs nothing else — no token, no config file, no
network. Only `--online` uses the network, through [`gh`](https://cli.github.com), which has to be
installed and signed in.

## Use

```sh
why src/auth.rs:42           # one line
why src/auth.rs:42-58        # a range (git's `42,58` works too)
why src/auth.rs              # the whole file, grouped by commit
why src/auth.rs:42 --json    # machine readable
why HEAD~20:src/auth.rs:42   # as it was twenty commits ago
why src/auth.rs:42 --deep    # look past formatting, moves and renames
why src/auth.rs:42 --online  # add what was said about it on GitHub
why src/auth.rs --tui        # browse the file and its history
```

| Flag | What it does |
| --- | --- |
| `-r`, `--rev <REV>` | Blame at a revision instead of the working tree |
| `-d`, `--deep` | Follow lines back past commits that did not change what they mean |
| `-o`, `--online` | Ask GitHub for pull request descriptions, reviews and issues |
| `-t`, `--tui` | Browse the file and its history side by side |
| `-j`, `--json` | Print the whole explanation as JSON |
| `--color <auto\|always\|never>` | Colour control; `NO_COLOR` is honoured |
| `-M`, `--detect-moves` | Follow lines that moved within a file |
| `-C`, `--detect-copies` | Follow lines that moved between files (repeat for a wider search) |
| `--ignore-revs <auto\|none\|FILE>` | Which commits to look past; `auto` uses `.git-blame-ignore-revs` |

The text output mentions where lines came from only when that was another file, and cuts long
lists of lines short. `--json` has every number.

### Scripting

`why --json` prints a versioned document. `schema_version` is bumped only for changes that
would break a consumer — new fields do not count, which is why `chain` always exists and is
simply empty without `--deep`. `pull_request` is `null` when none was found,
and its `merged` and `merge_commit` are `null` when not known.

```sh
why src/auth.rs --json | jq -r '.entries[] | "\(.commit.oid[0:8]) \(.commit.summary)"'
```

## What works today

- [x] Line, range and whole-file attribution, grouped by commit
- [x] Move and copy detection, and `.git-blame-ignore-revs`
- [x] Coloured text output and `--json`
- [x] Pull request numbers, found in the local history
- [x] `--online` — pull request descriptions, review comments and linked issues from GitHub
- [x] `--deep` — following a line back through refactors
- [x] `--tui` — browsing a file and its history side by side

In the browser: `↑` `↓` move, `n` `p` jump between changes, `Enter` shows the file before the commit
that wrote the line, `←` comes back, `q` leaves.

---

## Design decisions

The non-obvious choices, and why they went that way.

### Shelling out to `git` instead of linking libgit2

`why` runs the `git` executable. The usual argument for `git2`/libgit2 is that it removes the
dependency on an installed git and gives structured access, and both are true. It loses
anyway, for one decisive reason: **libgit2's blame implements neither move nor copy
detection.** All four flags exist in the API and all four carry the same comment in
`include/git2/blame.h`:

> `GIT_BLAME_TRACK_COPIES_SAME_FILE` … *This is not yet implemented and reserved for future
> use.*

Refactor tracking (`--deep`, v0.3) is the feature that makes this tool worth having rather
than a prettier `git blame`, and it is built entirely on `-C -M`. Choosing libgit2 would mean
reimplementing blame from scratch to get it back.

Everything else falls out in the same direction. The subprocess sees exactly what the user
sees — the same `.mailmap`, the same `blame.ignoreRevsFile`, the same `diff.algorithm`, the
same `core.autocrlf`. There is no C toolchain in the build, so cross-compiling to six targets
is a `rustup target add`. And `--porcelain` is a documented, machine-oriented format that git
treats as a compatibility contract.

The cost is a hard dependency on `git` being installed. For a tool whose entire purpose is
git archaeology, that is not a real cost, and it is detected up front with one clear message
rather than a confusing failure three calls in.

### A fixed number of processes, no matter how big the file

A single `git blame --porcelain` returns everything about every line *and*, deduplicated, the
author, email, timestamp, timezone and summary of every commit involved. A second call,
`git log --no-walk --stdin`, fills in parents and full message bodies for all of those commits
at once — via stdin, so a file with hundreds of contributing commits cannot overflow the
command line length limit on Windows.

Those two do the heavy lifting. A few cheap calls around them find the repository and the
revision. Finding pull requests adds at most four more, or five when a reading fails and is
retried:

1. Find the default branch.
2. Read the shape of its history. This runs while blame does, so waiting for both costs little more
   than waiting for the slower one. It is stopped when no commit turns out to need it.
3. When a single commit needs it, also read only the part since that commit. Whichever reading
   arrives first is used.
4. Read the titles of the merges that matter.

The total never depends on the number of commits. In a repository with a very long history, step 2
is what takes longest; `git commit-graph write --reachable` makes git read it several times faster.

`--deep` is the exception: it takes a few processes for every commit it looks past, up to about 300
in one run, and says so when that was not enough.

### Honouring `.git-blame-ignore-revs` by default

Git already has a standard way for a project to say "this commit was cosmetic, look past it":
a list of commits in `.git-blame-ignore-revs`, wired up with `blame.ignoreRevsFile`. Where a
project maintains one, it beats any heuristic `why` could invent, because it is not a guess —
it is a statement of intent by the people who made the change. `--ignore-revs auto` (the
default) picks it up without being asked; `--ignore-revs none` turns it off.

This also removes a large slice of the v0.3 problem before any inference is involved.

### Resolving a commit to a pull request

Four strategies, cheapest first, stopping at the first hit:

1. **Squash suffix** — the summary ends in `(#123)`, which is what GitHub's squash merge
   writes by default. Free, and reliable, although some projects write issue numbers that way.
2. **Trailers** — a `Pull-Request: #123` line in the last paragraph of the message. Free, but
   depends on the project's conventions, so it is marked as such.
3. **Merge commit** — `git rev-list --parents` gives the shape of the default branch
   (`origin/HEAD`, else `main`, else `master`), which shows the merge that first carried the
   commit into it, and `Merge pull request #N from …` names it. Local, costs a history walk,
   reliable when it hits. When several pull requests land in one merge it names the one the merge
   is for, where GitHub may name another. This step finds nothing when a `git pull` on the default
   branch put the merge on a side line, and is skipped in a shallow clone, where the answer could be
   wrong.
4. **The API** — GitHub is asked which merged pull request a commit came from. Authoritative, and
   the only one that needs the network, so it goes last and only with `--online`.

With `--online`, a number found locally has to prove itself: the pull request must have been merged
by the very commit it was found through. If it was not, GitHub is asked about the commit instead. A
number that is no pull request at all is dropped, and one that stays unproven is shown without
details.

Which strategy answered is recorded and shown, because they are not equally trustworthy. In a
fork, a number found locally may belong to the repository it was forked from.

### Asking GitHub through `gh`

`gh` already knows how to sign in, so `why` never sees a token, needs no HTTP or TLS library, and
works wherever `gh` does. Everything is asked for in as few requests as possible: twenty pull
requests at a time, five requests at once. An answer that takes too long is given up on.

In a fork, the `upstream` remote is asked rather than `origin`, because that is where its pull
requests are.

### Following history through refactors

A plain `git blame` lies about intent. Reformat a file and every line now belongs to the
person who ran the formatter. `--deep` keeps walking backwards past commits that did not
change what the code *means*.

The judgement of "did not change what it means" is made **per hunk, from content**, not from
commit-level statistics. Specifically, for the lines actually being asked about, the versions
either side of the commit are compared under progressively looser normalisation: identical
(a pure move), identical ignoring whitespace, the same tokens laid out differently, or the
same tokens with one identifier consistently substituted. Each level produces a different
label in the chain.

The checks lean towards stopping. Layout is ignored only in languages known to ignore it, and only as
much of it as they do: line breaks in C or Rust, indentation in JavaScript or Go, spaces in Python.
Space inside quotes always counts. A rename is believed only where the file declares the name, knew
it by the old name alone before and by the new one alone after, and is never more than uncertain.
Reflowed lines are followed word by word. In any other kind of file only moves and line endings are
looked past. Merges are not looked past.

Commit-level signals — a message mentioning `rustfmt`, an entry in `.git-blame-ignore-revs`,
the ratio of lines touched to files touched — are not used. In particular, "this commit touched a lot of files" is deliberately *not* a decision criterion:
it correlates with a commit being large, not with it being cosmetic. A dependency bump or a
vendoring commit touches hundreds of files and absolutely does introduce logic, while a
formatter run over one file touches one.

The whole chain is shown, not just its endpoint — `formatting (b2c) → rename (9f1) →
original logic (a3f)` — because seeing the reasoning is half the value. Every link carries a
confidence level. A tool that invents history is worse than no tool.

### Errors versus notes

`Error` is reserved for failures that make *any* answer impossible: git missing, not a
repository, path not tracked, the file is binary. Everything else — an unresolvable commit,
an unreadable remote, a missing token, a shallow clone that hides the real origin — becomes a
`Note` on the `Explanation`, and the rest of the output prints regardless. One broken commit
never costs you the other fourteen.

### Cache format

Answers from GitHub are kept for a week: one JSON file each, under the platform cache directory (or
`WHY_CACHE_DIR`), written to a temporary file and renamed into place. Only merged pull requests are
kept. Corruption reads as a cache miss, never as an error. A `v1/` path segment versions the schema.
On Unix only you can read the directory, because the repository may be private. No SQLite: the
weight, the locking and the migrations all buy something this workload does not need.

---

## Architecture

```
crates/core   why-core   the engine — blame, history, forge, cache
                         no terminal, no CLI, no TUI; embeddable in an editor plugin
crates/cli    why-cli    the `why` binary — argument parsing, rendering, TUI
```

`why-core` depends on `serde`, `serde_json` and `thiserror`. That is the whole list, and the first
two are optional. Timestamps are stored as a Unix epoch plus a UTC offset, exactly as git records them, and turning that into
"4 months ago" is presentation, so it happens in the front end and no date library enters the
engine.

## Development

```sh
cargo test --workspace                                        # unit + integration
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all --check
```

Test fixtures are built programmatically: each test creates the repository it needs in a
temporary directory, with deterministic authors and timestamps. Nothing is committed to the
tree, so a fixture cannot drift from what it claims to test. No test touches the network.

The README's GIF is generated, not hand-made. It runs the release binary against a real
checkout and animates its actual output, so it cannot drift from what the tool prints:

```sh
cargo build --release
git clone https://github.com/BurntSushi/ripgrep /tmp/ripgrep
python3 docs/make-demo.py --repo /tmp/ripgrep
```

It needs ImageMagick with the Pango delegate (`magick -list format | grep PANGO`).

## Licence

MIT or Apache-2.0, at your option.
