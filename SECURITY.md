# Security policy

## Reporting a vulnerability

Report vulnerabilities privately by email to
[admin@grafton.ai](mailto:admin@grafton.ai). Please do not open a public issue or
pull request for a vulnerability.

Include the crate version, the features you enable, and steps or a minimal input
that reproduce the problem.

## Scope

This policy covers the Rust client, parsers and simulator. Report vulnerabilities
in vMix itself to its vendor. The vMix TCP API uses unauthenticated, unencrypted
connections. Keep switcher port 8099 on a trusted network.

## Supported versions

Fixes go into the latest release. Older releases do not receive fixes.
