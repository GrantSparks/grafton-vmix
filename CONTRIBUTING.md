# Contributing

Bug reports and pull requests are welcome.

## Before opening a pull request

Run the checks CI runs:

```sh
make ci
```

`make ci` runs formatting, Clippy and rustdoc for every feature set, every test,
the minimum supported Rust version from `Cargo.toml`, and the wasm32 build of the
runtime-free core. It needs `python3` on `PATH` (the simulator conformance tests run
the capture tool), the MSRV toolchain and the `wasm32-unknown-unknown` target
installed with rustup. `make help` lists the narrower targets, such as `make lint`
and `make test`.

Follow the public API [conventions](src/lib.rs) when adding or changing types.
Add tests for behaviour you change, and record user-visible changes under
`Unreleased` in `CHANGELOG.md`.

## Captured evidence

`tests/corpus/` and `src/sim/baseline.xml` are byte-exact captures of real vMix
traffic, except that names identifying the capture site were replaced with
same-length placeholders before publication. Never edit them, not even
whitespace or line endings: a change to the simulator's behaviour needs a new
capture, described in [docs/simulator.md](docs/simulator.md).

## Licence

Unless you explicitly state otherwise, any contribution intentionally submitted for
inclusion in the work by you, as defined in the Apache-2.0 license, shall be dual
licensed as in [README.md](README.md#license), without any additional terms or
conditions.
