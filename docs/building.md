# Building and testing LightCraft

Workspace builds require Rust 1.95 or newer. See the [Quick start](../README.md#quick-start) for the initial checkout.

```sh
cargo run --release -p lightcraft                       # opens your library (~/Pictures/LightCraft Library; a new one starts with demo photos)
cargo run --release -p lightcraft -- ~/Pictures/trip    # import your photos (folders are scanned, duplicates skipped)
cargo run --release -p lightcraft -- --memory           # a throwaway in-memory demo session (writes nothing)
cargo run --release -p lightcraft -- --control 7980     # with the automation channel
cargo run --release -p lightcraft -- --no-update-check  # skip the look for a newer release at start, whatever Settings ▸ General says, for this run
cargo xtask web --serve                                 # the same app in the browser: http://127.0.0.1:8080/
cargo xtask ci                                          # fmt, clippy, HEIF, tests, parity, layers, assets, WASM
cargo xtask ci --quick                                  # only what your branch's changes can break (minutes)
cargo xtask test -p lightcraft-raw --keep-going         # tests only, with ci's caps; runs every binary, names each that failed
```

`cargo xtask ci --quick` compares with the merge base of `origin/main` (`--base REF` for another)
and runs fmt, clippy, the tests of the changed packages, layers and assets, plus HEIF, parity and
the wasm check when the changes touch them; a change to `Cargo.toml`, `Cargo.lock` or the lint
config tests everything. GitHub runs the full `cargo xtask ci` on every pull request
(`.github/workflows/ci.yml`). Only one `ci` runs at a time per machine: a second one, from another
worktree say, waits for the first and names it, since several at once take longer in total than in
turn. `LIGHTCRAFT_CI_SLOTS=2` allows two; `LIGHTCRAFT_CI_LOCK=off` skips the lock.

CI defaults to line-table debug information and one build job per 1.5 GB of RAM
available when it starts (at most one per CPU; 4 if memory can't be read), so an
8 GB machine with 6 GB free builds with 4, and a busy machine with little free
builds with fewer. Test threads follow, capped at 4. On Linux a container's or cgroup's memory
limit (a CI runner, a systemd scope with `MemoryMax`) counts: RAM available is then at most the
room left under it.
Full-debuginfo linkers, one per CPU, otherwise exhaust RAM before any test runs. GPU coverage is
unchanged. Explicit `CARGO_PROFILE_DEV_DEBUG`, `CARGO_BUILD_JOBS`, `RUST_TEST_THREADS` and
`NEXTEST_TEST_THREADS` settings override these defaults. The tests run under
`cargo test`; `LIGHTCRAFT_NEXTEST=1` runs them under [cargo-nextest](https://nexte.st) instead (one
process per test, slower here because each regenerates the demo scenes). Ordinary development commands keep their own settings.

To run tests without the rest of `ci`, use `cargo xtask test` rather than `cargo test --workspace`,
which runs one test per CPU in every test binary (on a 16-core machine the UI tests alone run out of
memory) and takes no CI slot. It has `ci`'s caps and waits for its slot, builds every test target
once (the same build as `ci`'s, so neither rebuilds the other) and runs each test binary, or those
of the `-p PKG` packages, with whatever follows `--` (`cargo xtask test -p lightcraft-ui-egui --
i18n::`). It stops at the first failing binary; `--keep-going` runs them all and names each that
failed, as `ci`'s test step does. `--doc` adds the doctests; `LIGHTCRAFT_NEXTEST=1` applies here too, where
`--test-threads N` and `--nocapture` become nextest's own options and only filters, `--exact`,
`--skip`, `--ignored` and `--include-ignored` may follow `--`.

**Release builds on memory-constrained machines:** [#1196](https://github.com/storytold/lightcraft/issues/1196)
reports Arch/AUR release-link OOM kills on a 16 GB machine when the desktop and CLI build concurrently
with full debug information, thin LTO and one codegen unit. The CI defaults above do not apply to
ordinary `cargo build --release`. Start with one job; two may be suitable if enough memory is available:

```sh
CARGO_BUILD_JOBS=1 cargo build --release -p lightcraft -p lightcraft-cli
# Alternatively: CARGO_BUILD_JOBS=2 cargo build --release -p lightcraft -p lightcraft-cli
```

If a packaging environment enables full debug information or memory-heavy LTO settings, use
command-local overrides for a lower-memory source build:

```sh
CARGO_BUILD_JOBS=1 CARGO_PROFILE_RELEASE_DEBUG=0 CARGO_PROFILE_RELEASE_LTO=false CARGO_PROFILE_RELEASE_CODEGEN_UNITS=16 cargo build --release -p lightcraft -p lightcraft-cli
```

These POSIX-shell assignments affect only this command, not global Cargo configuration or the
repository's release profiles. Disabling LTO may change performance and binary size; disabling debug
information reduces debugging detail. This is build guidance, not a guarantee that any machine has
enough memory. Downstream packagers should serialize large binary builds and avoid full debug
information combined with LTO and one codegen unit on low-memory builders. A PKGBUILD that exports
its own profile settings can override inherited variables; adjust the packaging recipe locally or
contact its maintainer rather than assuming an environment prefix on `makepkg` will take precedence.

**Linux/Arch build troubleshooting: rustc SIGILL with ThinLTO.**
In [#2811](https://github.com/storytold/lightcraft/issues/2811), an Arch Linux x86_64 build on an
AMD Ryzen 9 7900X3D with 64 GB RAM failed with rustc 1.99.0 / LLVM 23.1.1, AUR `lightcraft`
`0.7.1-1` and `0.13.0-1`, `RUSTFLAGS="-C opt-level=3 -C target-cpu=native"`, and release settings
`opt-level=3`, `lto=thin`, `codegen-units=1`. `cargo build --frozen --release` reached the executable
crates before rustc crashed with signal 4 (`SIGILL` / `ILL_ILLOPN`). The core dumps point into LLVM's
SelectionDAG / vector-combine optimization path; the exact compiler root cause has not been isolated.
This does not mean every machine with that hardware or toolchain will fail. It is a different observed
failure from the 16 GB OOM kills in [#1196](https://github.com/storytold/lightcraft/issues/1196) above;
there is no evidence establishing a shared root cause.

For a direct Cargo source build, the equivalent command-local LTO override is:

```sh
CARGO_PROFILE_RELEASE_LTO=off cargo build --frozen --release
```

Reporter @rwarmstr verified the workaround by exporting `CARGO_PROFILE_RELEASE_LTO=off` **inside the
AUR PKGBUILD's `_srcenv()` function** and rebuilding both package versions, without changing
`RUSTFLAGS`. The reporter tested the AUR recipe, not the direct Cargo invocation above.
A variable prefixed to `makepkg` alone may be overwritten by the PKGBUILD's own exports; the recipe
must honor or set the override. The AUR `!lto` opt-out behavior is tracked separately in
[#2813](https://github.com/storytold/lightcraft/issues/2813).

[Cargo's LTO documentation](https://doc.rust-lang.org/cargo/reference/profiles.html#lto) distinguishes
`false` from `off`: `false` can still perform thin local LTO across codegen units (unless
`codegen-units=1` or `opt-level=0`); `off` disables LTO explicitly. The low-memory recipe above is
unchanged. This workaround is for affected builds, not a new default; disabling LTO may change
performance, binary size and build behavior.

Tests that need a GPU, the corpus, the craft-fonts faces or a model pass without checking anything when
those are missing (libtest has no "skipped" status), so `cargo xtask ci` lists them: tests record a skip
with `lightcraft_testkit::skip!`, and the run ends with what the machine offered (OS, CPUs, RAM, GPU
adapters per backend, corpus, fonts) and every skip by reason. It writes `target/ci/report.json` and
`target/ci/summary.md`, a block to paste into a PR (`--summary-md` prints it); `--hardware` also runs the
GPU tests on every backend that has a hardware adapter. Nothing is uploaded.
