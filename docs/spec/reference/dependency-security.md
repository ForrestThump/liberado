# Dependency security admission

**Status**: current

CI treats dependency compilation as arbitrary code execution. The
`dependency-security` job resolves the locked graph and runs cargo-deny and
cargo-vet before any job may compile a build script or procedural macro.

## Updating dependencies

1. Update `Cargo.toml` and `Cargo.lock` together.
2. Run `cargo vet`. A new crate or version needs a trusted audit, a delta
   audit, or an explicit reviewed exemption in `supply-chain/config.toml`.
3. If the graph gains a build script, add its exact `name@version` package
   specification to `[bans.build].allow-build-scripts` in `deny.toml` after
   review. Do not add a name-only exception. A patched crate can require
   companion version bumps (for example `rustls` pulling `aws-lc-rs`,
   `aws-lc-sys`, and `rustls-webpki`). Update the lockfile, the allow-list
   entries, and the cargo-vet exemptions together.
4. Run `just dependency-security` and request the CODEOWNER review.

`deny.toml` allows the build script `libz-sys@1.1.33`. The vet exemption in
`supply-chain/config.toml` moved from 1.1.31 to 1.1.33 for RUSTSEC-2026-0544,
a heap buffer overflow in zlib `gz_vacate`. The build script is the same
9463-byte file as in 1.1.31. The exemption is still debt, not an audit.

`deny.toml` allows the build script `rustls@0.23.46`. The vet exemption
in `supply-chain/config.toml` names the same version. 0.23.46 is the
2026-10-14 security release. It replaces 0.23.45, which cargo-deny
rejects for the unauthenticated ServerHello key-exchange downgrade.
The build script is the same file as in 0.23.45. The exemption is
still debt, not an audit.

`deny.toml` allows the build script `pulldown-cmark@0.13.6`. The vet exemption
in `supply-chain/config.toml` moved from 0.13.5 to 0.13.6 for
RUSTSEC-2026-0433, quadratic parsing when wikilinks are enabled.
0.13.6 is the patched release.
The build script is the same file as in 0.13.5 (9313 bytes, byte-identical).
The exemption is still debt, not an audit.

The 2026-10 TLS and Tokio advisories moved four exemptions to the patched
versions. The 2026-11 `url` advisory moved two more. The 2026-12 `serde_json`
advisories moved one more. No exemption was added and no criteria changed;
each one names a release that fixes the advisory cargo-deny reports against
the version it replaced, or the companion release that the patched version
requires.

| Crate | Was | Now | Advisory |
|---|---|---|---|
| `libz-sys` | 1.1.31 | 1.1.33 | RUSTSEC-2026-0544, zlib `gz_vacate` heap overflow. 1.1.31 fixed RUSTSEC-2026-0418 |
| `rustls-webpki` | 0.103.15 | 0.103.16 | RUSTSEC-2026-0382, distrusted intermediates accepted |
| `webpki-roots` | 1.0.8 | 1.0.11 | RUSTSEC-2026-0381, bundled emSign roots |
| `webpki-root-certs` | 1.0.8 | 1.0.11 | RUSTSEC-2026-0383, bundled emSign roots |
| `tokio` | 1.52.3 | 1.53.3 | RUSTSEC-2026-0386, `AsyncFd::new` I/O safety |
| `url` | 2.5.8 | 2.5.9 | RUSTSEC-2026-0592, stack overflow in `Url::origin()` on nested `blob:` URLs |
| `form_urlencoded` | 1.2.2 | 1.2.3 | Required companion for `url` 2.5.9; no advisory of its own |
| `serde_json` | 1.0.150 | 1.0.157 | RUSTSEC-2026-0649, `RawValue` from `Map` skips JSON validation. RUSTSEC-2026-0650, nested `RawValue` overflows the stack |

`tokio` is pinned to 1.53.3, the first release in the 1.53 line that carries
the fix, rather than the newest 1.54. The smaller step is the one the lockfile
can carry on its own.

`url` 2.5.9 clears RUSTSEC-2026-0592, a stack overflow in `Url::origin()` on
nested `blob:` URLs. The advisory covers `url` up to and including 2.5.8 and
is fixed in 2.5.9. `form_urlencoded` 1.2.3 is the required companion for
`url` 2.5.9, which depends on it, and has no advisory of its own. The two vet
exemptions moved with the lockfile. No exemption was added, no criteria
changed, and no `deny.toml` ignore was added. Neither crate has a build
script, so `deny.toml` needs no new `[bans.build].allow-build-scripts` entry.
Both exemptions are still debt, not audits.

`serde_json` 1.0.157 clears RUSTSEC-2026-0649 and RUSTSEC-2026-0650.
RUSTSEC-2026-0649 skips JSON validation when `RawValue` is deserialized from
a `Map`. RUSTSEC-2026-0650 overflows the stack when `Value` is parsed from
input that nests `$serde_json::private::RawValue`. Both advisories cover
`serde_json` through 1.0.156. 1.0.157 is the patched release, and it is the
current crates.io release. The workspace requirement stays `serde_json = "1"`.
The lockfile moved from 1.0.150 to 1.0.157. `foldhash` 0.2.0 was already in
the graph and already exempt; `preserve_order` in 1.0.157 depends on it. The
vet exemption moved with the lockfile. No exemption was added, no criteria
changed, and no `deny.toml` ignore was added.

`deny.toml` allows the build script `serde_json@1.0.157`. The 1.0.157 build
script is a different file from 1.0.150 (1883 bytes versus 1206). It still
sets `fast_arithmetic`. It also writes `private.rs` and `private_test.rs`
into `OUT_DIR`, using `CARGO_PKG_VERSION_PATCH` in the module name. The
script opens no network connection. The exemption is still debt, not an audit.

RUSTSEC-2026-0459 (CVE-2026-119375) is a vulnerability in SQLite before
3.54.0. `libsqlite3-sys` 0.37.0 bundles 3.51.3. `libsqlite3-sys` 0.39.1
bundles 3.54.1, which is inside the patched range `>= 0.39.0`. `rusqlite`
0.41.1 is the crates.io release that depends on `libsqlite3-sys` ^0.39.
The workspace pin is `=0.41.1` with the `bundled` feature only.
`bundled-sqlcipher` stays off: that feature still vendors an older SQLite.

`deny.toml` allows the build script `libsqlite3-sys@0.39.1`. The vet
exemption moved from 0.37.0 to 0.39.1. The `rusqlite` exemption moved from
0.39.0 to 0.41.1. The 0.39.1 build script is not the 0.37.0 file (33727
bytes versus 35413). It still compiles the bundled SQLite. The exemptions
are still debt, not audits.

`rusqlite` 0.41.1 also depends on `hashlink` 0.12.2. `hashlink` 0.11.1
stays in the graph for other crates, so 0.12.2 is an added exemption with
the same `safe-to-deploy` criteria. `hashbrown` 0.17.1, which 0.12.2 uses,
was already exempt. This exemption is debt, not an audit.

`turbovault*` is pinned to commit `e64c3bee28c45671b7c89c41dbf9cd3d66631238`,
the merge commit of the fork's pull request #7
(`fix/task-parser-filter-nesting-time`), which sits on the pull request #6
jiff merge. That commit's `turbovault-vector` requires `rusqlite` 0.41.1 with
the `bundled` feature, so the graph has one `libsqlite3-sys`, 0.39.1. The
previous pin, tag `liberado-2026-11-10` (`260dc271`), required `rusqlite`
^0.39 and kept `libsqlite3-sys` 0.37.0 in the graph. The git-SHA vet
exemptions for the TurboVault crates moved from `260dc271` to `179ded6`, and
then to `e64c3be`. The criteria stay `safe-to-deploy`. The exemptions are
still debt, not audits. TurboVault's own lockfile on this commit also bumps
its transitive crates. Liberado resolves those crates from the published
requirements, and this bump did not add a new crates.io version to Liberado's
graph.

GitHub Actions use full commit SHAs. Dependabot proposes Action SHA changes.
`turbovault*` and `turbomcp*` are the ForrestThump forks, pinned by commit SHA:
`e64c3be` for turbovault (the merge of pull request #7, into `main`, on top of
the pull request #6 jiff merge) and `bb893b7` for turbomcp (the merge of pull
request #6, `fix/stdio-cancel-safe-read`, into `develop`, on top of the pull
request #4 jiff merge and the workflow-only pull request #5; it moves the line
transports' input into a reader task, so a handler response cannot cancel a
half-read JSON-RPC message). Both forks carry the same change this branch
carries: `chrono` and `chrono-tz` are gone and `jiff` replaces them. Every pin
is one `rev` per fork in the root manifest, so a bump is one search-and-replace
per SHA. The forks publish no `liberado-*` tag for these commits; if one
appears, swap each `rev` for the tag.

The cargo-vet exemption set is the accepted graph at the time this gate was
introduced. It is debt, not an audit claim. New exemptions may not be added
without a written review reason, and the set should shrink as audits become
available.

## Yanked crates

`deny.toml` sets `yanked = "warn"` rather than `"deny"`. A transitive crate
can be yanked upstream at any moment after it enters the lockfile, and when
no newer version exists (as happened to `bisync 0.3.0` under
`gix-protocol`) there is no code fix — only a policy change unblocks CI.
Yanked warnings are still surfaced so the drift stays visible.

## Unmaintained advisories

`deny.toml` `[advisories].ignore` lists advisories that mark a crate unmaintained
when there is no known vulnerability and no safe upgrade. Each entry names the
crate and the upstream that should drop it.

- `RUSTSEC-2024-0436` (`paste`) is transitive through fastembed/tokenizers and ratatui.
- `RUSTSEC-2026-0192` (`ttf-parser`) is transitive through eframe's Linux window stack.
- `RUSTSEC-2026-0370` (`zvariant`), `RUSTSEC-2026-0371` (`zbus_names`), and `RUSTSEC-2026-0372` (`zvariant_derive`) are unmaintained, not vulnerable. They are transitive through eframe (`accesskit_unix` -> zbus 5.19) for `liberado-sysmap-gui`, and folded into zbus 6. Revisit when that stack moves to zbus 6.

## YAML

Proposal notes, memory notes, and docs frontmatter use `serde_norway` 0.9.
`serde_yaml` 0.9 is deprecated and depends on unmaintained `unsafe-libyaml`
(`RUSTSEC-2024-0449`). `serde_yml` is unsound and unmaintained
(`RUSTSEC-2025-0068`), so cargo-deny rejects it. `serde_norway` is the
maintained hard fork of the `serde_yaml` 0.9 API. It depends on
`unsafe-libyaml-norway` instead of `unsafe-libyaml`, so that advisory is not
in the graph. The callers are `liberado-common`, `liberado-cli`, and
`liberado-memory-store`.

Passkey support in `liberado-server` adds `webauthn-rs@0.5.5` as a normal
dependency and `webauthn-authenticator-rs@0.5.5` with the `softpasskey` feature
as a dev-dependency for HTTP integration tests only. On Windows only,
`liberado-server` also depends on `openssl@0.10.81` with the `vendored`
feature so CI can build OpenSSL from `openssl-src` (Linux keeps system
OpenSSL). `deny.toml` allows the
build scripts `oid-registry@0.7.1`, `openssl-src@300.6.1+3.6.3`,
`webauthn-attestation-ca@0.5.5`,
`webauthn-rs-core@0.5.5`, and `webauthn-authenticator-rs@0.5.5`. Matching
cargo-vet exemptions in `supply-chain/config.toml` cover the webauthn 0.5.5
crate set; `webauthn-authenticator-rs` and `serde_bytes@0.11.19` (transitive
only through the authenticator) use the dev `safe-to-run` criteria. Version
0.5.5 was chosen over 0.6.2 because 0.6.2 pulls `rsa` with RUSTSEC-2023-0071;
no advisory ignore was added. These exemptions are debt, not audits.
