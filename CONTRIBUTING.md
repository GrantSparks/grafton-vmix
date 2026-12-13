# Contributing

Bug reports and pull requests are welcome.

## Before opening a pull request

Run the core CI checks from the repository root.

```sh
make ci
```

`make ci` runs formatting, Clippy and rustdoc for every feature set, every test,
the minimum supported Rust version from `Cargo.toml`, and the wasm32 build of the
runtime-free core. Install the toolchain named by `rust-version` in `Cargo.toml`
with rustup and add the `wasm32-unknown-unknown` target to your active toolchain.
`make help` lists individual checks, including `make lint` and `make test`.

Follow the public API [conventions](src/lib.rs) when adding or changing types.
Add tests for behaviour you change and describe any user-visible effects in the
pull request. Published versions are documented in [Release notes](RELEASE_NOTES.md).

The [MCP interface](docs/mcp.md#compatibility) is public too. Keep tool and
prompt names, argument and result schemas, resource URIs, CLI options and
the public rmcp types compatible within a major version. Check the wire
tests under `tests/mcp/` as well as Rust API compatibility. Update the guide
and the examples in discovery together.

## Captured evidence

`tests/corpus/` and `src/sim/baseline.xml` contain captures of vMix traffic
with same-length placeholders for site-specific values. Preserve their line
endings and frame lengths. For a simulator behaviour change, include the
protocol evidence that demonstrates the behaviour. See the
[conformance guide](docs/simulator.md) for the fixture format.

## Publishing

Set the version in `Cargo.toml`, refresh `Cargo.lock`, and add a matching
`## X.Y.Z` section to [Release notes](RELEASE_NOTES.md). Run `make package`
from a clean checkout to check the crate's contents and dry-run the publish.

For the first release, create the `crates-io` GitHub Actions environment and add
an environment secret named `CRATES_TOKEN`. Use an expiring crates.io token
scoped to `grafton-vmix` with permission to publish a new crate.
Allow deployments to that environment from tags matching `v*`.

Once the release commit is on `main` and CI passes, push the matching `vX.Y.Z`
tag. The [release workflow](.github/workflows/release.yml) reruns CI on the
tagged commit, builds and tests the crate archive, publishes it to crates.io,
and creates the GitHub release from the matching notes.

## License

Unless you explicitly state otherwise, any contribution intentionally submitted for
inclusion in the work by you, as defined in the Apache-2.0 license, shall be dual
licensed as in [README.md](README.md#license), without any additional terms or
conditions.
