# rhai (QOOB3D copy)

Copy of the crate `rhai` 1.27.0 from crates.io
([rhaiscript/rhai](https://github.com/rhaiscript/rhai), commit `aaf9090`), licensed under
MIT or Apache-2.0 (see `LICENSE-MIT.txt`, `LICENSE-APACHE.txt`). `crates/qoob3d-kernel`
depends on it by path.

Why a copy: in 1.27.0 a call into a module keeps using the function cache of the caller,
and that cache knows a function by name and number of arguments only. With the same name in
two modules the second one silently ran the function of the first, so parts came out with
wrong dimensions and no error. Upstream fixed it in commit `325bce42`, which no release
holds yet (as of 2026-12-22). See `docs/adr/0053-script-projects.md`.

**Remove this folder once rhai 1.28 is on crates.io:** back to `rhai = "1.28"` in
`crates/qoob3d-kernel/Cargo.toml`, and take the folder out of
`crates/qoob3d-project/build.rs` and `src/worker/tests.rs` there. The test
`ag_sc_42_…` in `crates/qoob3d-kernel/tests/script_hardening.rs` must stay green.

`cargo deny` matches security advisories only for packages with a source, so not for this
folder: while it exists, look at the advisories for rhai by hand (https://rustsec.org).

## Modifications

1. `src/func/script.rs`: the fix of upstream commit `325bce42`, marked with `// QOOB3D:`.
2. `Cargo.toml`: the manifest of crates.io without binaries (and `rustyline`, which only they
   need), dev dependencies, docs.rs metadata and release profile; `publish = false`.
   `src/bin/` is not taken over. `[lints.rust.unexpected_cfgs]` names `atomic_ops_count`, a
   switch in the sources that nothing sets: cargo hides that warning for crates.io packages only.
   `[package.metadata.cargo-machete]` names two dependencies that only switch on features.
3. `rustfmt.toml` turns formatting off, so a diff to upstream shows only the fix.
