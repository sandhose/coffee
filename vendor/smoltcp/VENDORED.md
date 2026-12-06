# smoltcp 0.13.1, patched

The root `Cargo.toml` points `[patch.crates-io] smoltcp` here, so the firmware
(through embassy-net and its own direct dependency) builds this copy.

- Upstream: smoltcp 0.13.1 from crates.io, commit
  [`e347a1e2d3ac33c5ce2c0c114e24b85ae23c4897`](https://github.com/smoltcp-rs/smoltcp/commit/e347a1e2d3ac33c5ce2c0c114e24b85ae23c4897)
  (tag `v0.13.1`).
- Copied: `Cargo.toml` (the registry's normalised manifest, with its
  `[[example]]`, `[[test]]` and `[[bench]]` targets removed and a
  `[lints.rust] warnings = "allow"` table added, since Cargo does not cap lints
  for a path dependency as it does for a registry one), `build.rs`,
  `src/`, `LICENSE-0BSD.txt`, `README.md`. Everything else in the published
  crate (examples, benches, integration tests, utils, CI scripts,
  `gen_config.py`, changelog, lock file) is left out.
- Change: `Interface::sync_slaac_state` in `src/iface/interface/ipv6.rs` treats
  a non-IPv6 route as "not this route" (`_ => true`) when deciding whether a
  SLAAC route is already installed. Upstream it is `_ => false`, so once DHCPv4
  has installed its IPv4 default route, the IPv6 default route from a router
  advertisement is never added. Issue
  [smoltcp-rs/smoltcp#1191](https://github.com/smoltcp-rs/smoltcp/issues/1191),
  fix [smoltcp-rs/smoltcp#1258](https://github.com/smoltcp-rs/smoltcp/pull/1258);
  the PR's extra `test_router_advertisement` case in
  `src/iface/interface/tests/ipv6.rs` is carried too.

Delete this directory and the patch entry once a smoltcp release that contains
the fix is accepted by the embassy-net version the firmware uses, or once
embassy-net no longer uses smoltcp.
