# ADR 0008: The library's default location, and how the tools find it

- **Status:** Accepted
- **Date:** 2027-01-01

## Context

ADR 0005 decided the library folder is `Albumen` inside the user's
Documents folder, holding `journal.mva` and `index.sqlite`. Both ADR 0005
and ADR 0006 left one thing open: choosing the default needs a crate for
the OS Documents folder, which was "not added without the user's word".
Until then, every `albumen journal` and `albumen index` command needs the
file spelled out, which makes the tools hard to start with and easy to
scatter: nothing stops a journal in one folder and an index in another.

## Decision

1. **Crate: `dirs` 7.0** (MIT OR Apache-2.0; its dependency `dirs-sys`
   is too, but one crate further down, `option-ext` 0.2.0, is **MPL-2.0**.
   MPL is weak, file-level copyleft, and was accepted for dependency use
   only: the project's own code stays MIT OR Apache-2.0, and none of the
   MPL file is modified. There is no unsafe-free alternative — this
   workspace forbids unsafe code, and reading the OS's Documents folder
   needs the OS's API. The allow-list records the decision). The crate
   reads the Documents folder on all three platforms.
2. **The default library folder is `Documents/Albumen`**, as
   `dirs::document_dir()` names it on that machine. If the OS gives no
   Documents folder — rare, but possible with redirected profiles —
   there is **no** default: the command refuses and says to name the file
   explicitly. There is no hidden fallback to a hidden folder; that is
   the trade-off ADR 0005 made on purpose.
3. **The file arguments become optional.** `albumen journal show` with no
   file means `<library>/journal.mva`; `albumen index list` with no file
   means `<library>/index.sqlite`. An explicit path always wins over the
   default, so every command written so far keeps meaning exactly what it
   meant.
4. **`--library <DIR>` moves the folder for one run**, everywhere: a
   global flag, not per command. It changes only what the defaults
   resolve to; an explicit file beats it. Nothing is recorded: there is
   no configuration file, so no second place that can say something
   different from the command line.
5. **`albumen where` prints the resolved paths** — the library folder,
   the journal, the index — and which source decided them (the default,
   `--library`, nothing to resolve for a file that was named). The journal
   line repeats that it must be backed up. This is the one command a new
   user runs first, and the answer to "where is my journal?" forever.
6. **Pack paths are never defaulted.** Packs live on whatever disk holds
   the photographs, which the tools cannot know. Only the journal and the
   index, the library's own files, have defaults.
7. **The folder is made on first use**, as the journal's first change
   makes its folder today: `rebuild` makes the index's folder, the first
   journal change makes the library folder. A read-only command (`show`,
   `list`, `where`, `status`) still makes nothing.

## Why not a configuration file

A setting the user can change needs a place to be written, a format, a
reader, and a way to disagree with the command line. The flag plus the
default gives every choice to one command invocation, which is the whole
state there is. A library that is moved is told to the tools each time
with `--library` or an explicit path; nothing in the tool remembers a
stale folder.

## What can go wrong, and what is done about it

- **Two libraries by accident** — a `--library` folder one day and
  Documents the next. The tools cannot stop this without remembering a
  choice; `where` shows what will be used before anything is written, and
  the journal is always one file that can be exported and moved.
- **`document_dir()` is `None`.** Refuse, say so, ask for an explicit
  path. Never guess.
- **A read-only Documents folder** (a managed machine). The first write
  fails with the OS's error and the user names another folder with
  `--library`; nothing has been half-written, because the folder is made
  before the file.

## Consequences

- `dirs` joins the workspace, in the CLI crate: the defaults are a
  command-line concern, and `albumen-core` stays file-agnostic.
- `SPEC.md` section 13 names the default and section 14 drops "no default
  location is set"; ADR 0006's open question 3 is answered.
- Every `journal` and `index` command grows an optional first argument;
  `albumen where` is new. The README's command table follows the
  implementation.
- The commands' help text gains the default, so `--help` answers "where
  is my journal?" too.

## Still open

1. **Portable album IDs** (ADR 0005's open question 3) is untouched: an
   album ID is the writer's choice, whatever folder the journal is in.
