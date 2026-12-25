# NOTICE

Identity is free software under the **GNU Affero General Public License, version 3 or later** (`LICENSE`), with the additional terms
in `ADDITIONAL-TERMS.md` (SPDX: `AGPL-3.0-or-later`). Copyright (C) 2026 anarqz and contributors.

## Your changes

Nothing built on this code has to credit it. A server whose code you changed must offer its source to the players who use it (the
AGPL, section 13).

## The token checker

`rust/identity-token`, which signs and checks the passes players carry to a game server, is under the MIT license
(`rust/identity-token/LICENSE`), so any server can use it, whatever its own license. Its versions from before commit 27a9666
(2026-12-23) were under this repository's license of the time.

## Where it comes from

Until December 2026 this code was part of NobodyPlaysLonelyNow, and its history came along. That was adapted from MKWMP, Copyright (C)
2026 Alexandre and contributors, GNU General Public License, version 3 or later, at its commit 7d3682a (release 1.9.1). Versions up
to and including commit 4fbfd0a (2026-12-17) were under the GPL, version 3 or later, and keep that license. Every contributor agreed to the
change.

## Third-party components

| Component | Where | License |
| --- | --- | --- |
| Rust crates (tokio, axum, reqwest, rustls, rusqlite, ed25519-dalek, image, serde and others) | the programs | MIT and/or Apache-2.0, or as each crate says; `rust/Cargo.lock` lists them |
