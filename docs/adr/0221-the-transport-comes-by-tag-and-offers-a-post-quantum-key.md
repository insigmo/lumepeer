# ADR 0221 — The transport comes by tag, and offers a post-quantum key first

Status: accepted
Date: 2027-01-02

Step 5 of `docs/knocknock-extraction-plan.md`. Follows ADR 0220.

## Context

`knocknock` now has a repository of its own, `insigmo/knocknock`, with CI and a
tag. Since it left this tree it has gained a hybrid post-quantum key exchange:
it runs TLS on `rustls` over `aws-lc-rs`, because `ring` has no ML-KEM, and
offers `X25519MLKEM768`. Installed versions of Lumepeer know X25519 only.

## Decision

**Lumepeer takes `knocknock` from its repository at a tag**, `v0.2.0`.
`crates/knocknock` is removed. A change to the transport is a commit and a tag
there, and then the tag raised here.

**The key exchange is `KeyExchange::PreferPostQuantum`.** Two current builds
agree the hybrid; a connection with an installed version, whichever side dials,
is agreed with X25519 as before. Requiring the hybrid would cut every installed
version off, so it waits until there is none to keep.
`crates/net/tests/key_exchange.rs` holds all three cases.

**The traffic is `Traffic::Live`**, which leaves both transports as they were,
since `Traffic::General` is another congestion controller and has to be
measured on a live session before a picture rides on it.

**One TLS provider, named where there are two.** iroh is built without its
`tls-ring` default, so on a native target the tree has `aws-lc-rs` alone, except
in the desktop application, where `tauri-plugin-updater` turns `ring` on. A
`rustls` configuration that names no provider panics when both are compiled in,
and only at run time. The desktop's `main` names `aws-lc-rs` for the process
before anything else starts; the updater installs `ring` only where nothing is
installed, so it takes that one too.

A browser build stays on `ring`, which is what iroh builds there, with no
post-quantum exchange.

## Consequences

- Building anything native needs a C compiler for AWS-LC. NASM is not needed on
  Windows x86-64, since `rustls` turns the prebuilt objects on; Windows on ARM
  needs `clang-cl`, which Visual Studio's Clang component provides. CI sets
  `AWS_LC_SYS_CMAKE_BUILDER=0`, so that no target comes to need CMake for it.
- The transport's logs are under the target `knocknock::…`.
- The check that each platform keystore files secrets under the names it is
  handed lives with the transport now. What Lumepeer still holds, through the
  public API, is that the wire and the names are those of
  `crates/net/golden/wire.json`.
- Working on both at once: a `[patch."https://github.com/insigmo/knocknock"]`
  with an absolute path in a `.cargo/config.toml` above both checkouts, and no
  lockfile change from it committed.
