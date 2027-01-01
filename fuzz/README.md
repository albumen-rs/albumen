# Fuzzing

The `replay` target feeds arbitrary bytes to `albumen_format::replay` and
checks the one oracle that matters for a container format: **it must never
panic and must never hang**. Everything else `replay` promises — that a
damaged frame is never accepted as committed, that committed entries are
always whole commits — is guaranteed by construction and asserted by the
in-tree tests (`crates/albumen-format/tests/replay.rs`) and the frozen
conformance vectors (`spec/test-vectors`, `tests/conformance.rs`). Fuzzing
exists to reach multi-byte and structured damage that byte-at-a-time tests
cannot.

CI runs this target for 90 seconds on every push (the `fuzz replay` job in
`.github/workflows/ci.yml`), with the frozen test vectors as seeds. Longer
runs are manual.

## Setting up

```sh
rustup toolchain install nightly --profile minimal
cargo install cargo-fuzz --locked
```

`fuzz/` is excluded from the workspace on purpose: the harness needs a
nightly toolchain, and it keeps its own `Cargo.lock` and its own
`deny.toml` so that the root licence policy is never widened by fuzzing
dependencies.

## Running

From this directory:

```sh
mkdir -p corpus/replay
cargo +nightly fuzz run replay corpus/replay ../spec/test-vectors \
    -- -max_total_time=900
```

Paths are relative to this `fuzz/` directory. libFuzzer needs the first
corpus directory to exist, and writes the units it discovers into it
(`fuzz/corpus/replay/`, git-ignored).

libFuzzer reads the frozen vectors in `../spec/test-vectors` as seeds and
writes the corpus it discovers into `fuzz/corpus/replay/`, which is
git-ignored: commit only curated seeds (there are none — the vectors are
the seeds). Artifacts of failures land in `fuzz/artifacts/`.

Run it as long as you like; half an hour is a reasonable sitting, and a
run that survives overnight after a format change is the strongest
statement. **Never fuzz with real photographs** — the seeds are the
synthetic-image vectors, and any pack you build by hand for fuzzing must
hold synthetic files too.

### Windows note

The sanitizer runtime is not shipped with the Rust toolchain on Windows:
the built binary imports `clang_rt.asan_dynamic-x86_64.dll`, which comes
with the Visual Studio/LLVM installation. Put its directory on `PATH`
before running, for example:

```sh
export PATH="/c/Program Files (x86)/Microsoft Visual Studio/2022/BuildTools/VC/Tools/MSVC/<version>/bin/Hostx64/x64:$PATH"
```

Without it the binary exits immediately with `STATUS_DLL_NOT_FOUND`
(0xc0000135).

## Licences

`libfuzzer-sys` 0.4.13 is `(MIT OR Apache-2.0) AND NCSA`. NCSA is
OSI-approved and FSF-free, and it ships nowhere: this crate is
`publish = false`, excluded from the workspace, and linked only into a
local fuzzing binary (CI builds it in the throwaway `fuzz replay` job).
`deny.toml` in this directory holds the harness's licence policy — the
root `deny.toml` and every shipped crate are unchanged. Verify with:

```sh
cargo deny check licenses
```

## Results

- 2027-01-02: first runs, against `albumen-format` 0.0.1 on Windows
  (libFuzzer, ASan, the 8 valid vectors as seeds). **~40.8 million
  executions over two sessions** (15 minutes, then 30 minutes continuing
  from the discovered corpus), no crashes, no hangs, no timeouts, slowest
  unit under 1 ms; coverage saturated at 576 edges. On CI (ubuntu): 6.6
  million executions in 91 seconds, also clean.

A finding is fixed like any bug: reproduce it, fix the parser, add the
input to the in-tree tests if it is small enough, and record the fix in
the PR. If a finding reveals a format ambiguity rather than a bug, the
answer is a spec or ADR change, not a silent parser adjustment.
