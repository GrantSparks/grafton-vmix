# Security policy

## Reporting a vulnerability

Report vulnerabilities privately by email to
[admin@grafton.ai](mailto:admin@grafton.ai). Please do not open a public issue or
pull request for a vulnerability.

Include the crate version, the features you enable, and steps or a minimal input
that reproduce the problem.

## Scope

In scope is the code in this repository:

- the client
- the parsers for the vMix TCP API replies and the `XML` state document
- the simulator
- the capture script, `scripts/vmix-capture.py`

Out of scope is the vMix TCP API itself. It is unauthenticated and unencrypted, so
anyone who can reach port 8099 can control the switcher. Do not expose that port to
an untrusted network. Reports that only describe this property of the protocol are
not vulnerabilities in this crate.

## Supported versions

Fixes go into the latest release. Older releases do not receive fixes.
