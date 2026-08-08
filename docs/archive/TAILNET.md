> **Archived.** Never implemented — the plain-LAN "rung 1" path this document
> describes below as the escape hatch is what actually shipped (see
> README.md and OTA.md for the co-working LAN setup that runs today). Kept
> as a design exploration record.

# The tailnet-node rabbit hole — working notes

Goal: make the coffee-counter **ESP32-C6 join the tailnet directly** as a
node, in no_std Rust, so Prometheus scrapes it over Tailscale with no LAN
coupling. This would (as far as we know) be the first no_std Rust tailnet
node anywhere. These notes bootstrap a fresh session: read this file,
`README.md`, and `RESEARCH.md` (appendix) first.

Researched 2026-07-30. Expect drift: tailscale-rs moves fast (~monthly
releases) — re-check its CHANGELOG and re-clone before trusting details.

## Where we start from (this repo)

Working firmware in `firmware/`: ESP32-C6, esp-hal ~1.1, esp-rtos 0.3,
esp-radio 0.18 (wifi+ble+**coex** already enabled and proven), embassy
(executor via esp-rtos), embassy-net 0.9.1 (**smoltcp 0.13**), trouble-host
0.6, defmt. It polls the Jura over BLE and serves `/metrics` over HTTP on
the LAN. The tailnet project replaces "HTTP on the LAN" with "HTTP on the
tailnet" — same metrics module, different network path underneath. BLE side
stays untouched.

Relevant hard-won facts:
- WiFi + BLE coex works on this stack (low duty cycle).
- ~130 KB of the C6's 512 KB SRAM is already allocated as heap
  (two `esp_alloc::heap_allocator!` in `main.rs`); the rest of our usage is
  modest. Realistic free budget for Tailscale: **~150-250 KB** — needs
  measuring (`esp_alloc` has stats; add a heap-watermark log line first).
- TLS on this stack: **esp-mbedtls** (embedded-tls is TLS1.3-only and can't
  verify certs in no_std — unusable for control/DERP connections).
  Not yet used in the firmware; integrating it is its own milestone.
- No OTA yet. For a project with this much iteration, staying on
  USB-flash is fine; don't gold-plate.

## What tailscale-rs is (verified 2026-07-30 from source + announcement)

Official Tailscale, github.com/tailscale/tailscale-rs, BSD-3, announced
2026-04-15 as a Rust tsnet-preview ("experimental/unstable/insecure",
requires env `TS_RS_EXPERIMENT=this_is_unstable_software` to link).
Published on crates.io as `tailscale` 0.4.0. Supported platforms:
Linux/macOS/Windows only. **Zero embedded/no_std mentions in issues or CI**,
but deliberate no_std layering in the foundational crates (crates.io
`no-std` category tags; changelog 0.3.2 "removed std dependency from
ts_netstack_smoltcp_core").

Decisive properties:
- **Own from-scratch WireGuard** (`ts_tunnel`, sans-io) on RustCrypto
  (`chacha20poly1305`, `blake2`, `x25519-dalek`) — no boringtun/ring/C.
- **Data plane is DERP-relay-only today**; disco/NAT-traversal incomplete
  upstream ("Coming Soon"). For an MCU this is a *feature*: one outbound
  TLS connection to a DERP server, no NAT traversal, no UDP hole punching.
  Cost: all traffic relayed (latency fine for metrics scraping).
- Interop with real control plane + Go clients is claimed and CI-tested by
  upstream.
- No MagicDNS — scrape target will be the tailnet IP (100.x.y.z), fine.

## Crypto & RAM reality (researched, see RESEARCH.md appendix for sources)

- C6 hw accelerators (AES, SHA, RSA, P-256 ECC) are useless for the
  WireGuard/Noise suite (ChaCha20-Poly1305, BLAKE2s, X25519) — all software.
  Measured-on-C3 proxies @160 MHz: X25519 ~21 ms/op → ~40-60 ms per
  handshake; ChaCha20-Poly1305 ~2 MB/s. Ample for metrics traffic.
- Only the TRNG helps (esp-hal `Trng` implements rand_core).
- **MicroLink** (github.com/CamM2325/microlink, C/ESP-IDF) runs a full
  Tailscale client — ts2021 + WG + DERP + disco + STUN — in **~100 KB
  SRAM** on ESP32. Existence proof for the RAM budget. Read its source
  when stuck: it solved every protocol problem this project will hit,
  just in C on lwIP. Also: alfs/tailscale-iot (C PoC, drops DERP),
  Csontikka/esphome-tailscale (MicroLink wrapper).

## Architecture sketch

```
                    ┌────────────────────── ESP32-C6 ──────────────────────┐
 Jura ──BLE──► [existing round loop] ──► metrics store ──► HTTP server     │
                    │                                        ▲             │
                    │                              [ts netstack (smoltcp)] │
                    │                                        ▲             │
                    │                     WG-encrypted IP packets          │
                    │                                        ▲             │
                    │   [ts_tunnel port]  ◄─── peers/keys ── [control task]│
                    │         ▲                                  ▲         │
                    │   [DERP client task]                       │         │
                    │         ▲                                  │         │
                    │      esp-mbedtls TLS over embassy-net TCP (WiFi)     │
                    └──────────────────────────────────────────────────────┘
```

Two netstack instances coexist: embassy-net for the underlay (WiFi: DHCP,
TCP to DERP + control server), and a second smoltcp instance for the
overlay (tailnet IP, where the metrics HTTP server listens). tailscale-rs's
`ts_netstack_smoltcp` plays the overlay role upstream — port or imitate it.

Embassy task layout (mirrors upstream's actor structure, minus actors):
1. `control` task: register/auth (pre-provisioned auth key), fetch netmap,
   stream updates → publish peer set + our tailnet IP.
2. `derp` task: maintain TLS conn to home DERP, frame relay, feed rx/tx.
3. `wg` task: drive ts_tunnel sessions (handshakes, rekey, keepalive)
   between DERP frames and overlay netstack packets.
4. overlay netstack poll task + the (existing) HTTP metrics server bound
   to the overlay.

## Porting inventory (from source analysis + REAL bare-metal build attempts)

Method (reproducible, ~30 min): clone tailscale-rs, copy the workspace,
`cargo check --target riscv32imac-unknown-none-elf` per crate (that IS the
C6's target), iterate on dependency features. Done 2026-07-30 at v0.4.0.

### Empirical build results for riscv32imac-unknown-none-elf

- **Pass stock**: ts_bitset, ts_array256, ts_hexdump, ts_bart,
  ts_packetfilter(+state after fixes), ts_dynbitset, ts_bart_packetfilter,
  ts_nodecapability, ts_peercapability.
- **Pass after Cargo-feature fixes only** (`default-features = false` on
  workspace deps: serde, serde_json(+alloc, keeps raw_value!), base64,
  serde_with, aead, hkdf, blake2, bytes, chacha20poly1305, itertools,
  zerocopy, x25519-dalek; nom in ts_packetfilter_serde; num-traits in
  ts_disco_protocol; stable_deref_trait in ts_packet; plus
  `RUSTFLAGS='--cfg getrandom_backend="custom"'`):
  **ts_keys, ts_packet, ts_transport, ts_disco_protocol,
  ts_packetfilter_serde, ts_packetfilter_state, ts_capabilityversion,
  ts_control_serde** — the whole wire-type + filter layer, ~9000 LOC.
  (ts_control_serde's last 3 errors are `serde_with::DurationSeconds<f64>`
  in Debug/DialPlan types — irrelevant to joining; cfg them out.)
- **Cargo gotcha**: workspace Cargo.toml sets `aead`/`hkdf` `features=
  ["std"]` — member features are additive, so those must move out of the
  workspace table. Also upstream has NO bare-metal CI job — the 19
  `#![no_std]` attributes are decorative and drift; a CI job is the
  first upstreamable contribution.
- **Two hard blockers, both solvable**: (1) `getrandom` 0.4 has no bare-
  metal backend — register a custom one fed by esp-hal TRNG, or add
  `random_from_rng(&mut impl CryptoRng)` to ts_keys (1 call site,
  `macros.rs:198`); (2) **flume has no no_std mode at all** (209 internal
  errors) — kills ts_netstack_smoltcp_core as written; answer: don't port
  that crate, use embassy-net (below).

### Per-crate verdicts (LOC = non-test)

| Crate | LOC | Verdict |
|---|---|---|
| ts_noise | 665 | **2-line port, needs no alloc**, caller-provided bufs. Do first. RNG: expose the 4 private `*_with_ephemeral` fns (~20 lines) |
| ts_keys | 591 | trivial (getrandom injection only) |
| ts_control_serde | 2538 | trivial/mechanical (features + 3 fields) |
| ts_packet | 670 | trivial (2 Cargo lines) |
| ts_tunnel | 2313 | **mechanical, verified 132 lines / 9 files**: HashMap→hashbrown (public API!), std::time→own Instant, Mutex<u64>→Cell, VecDeque→alloc, 1 rand call (`SessionId::random`), 3 internal `Instant::now()` leaks (macs.rs:85,115; time.rs:70 TAI64N wall clock!) |
| ts_time | 274 | 68 lines but the KEY design decision: it's `pub use std::time::{Duration,Instant}` — write own u64-nanos Instant; Scheduler's Arc<Mutex<Vec>>→critical-section::Mutex |
| ts_derp | 1828 | frame/ codec (~700 LOC, zerocopy structs) is sans-io and ports nearly as-is; client.rs/dial.rs (~500 LOC tokio+rustls) → rewrite on embassy-net+esp-mbedtls |
| ts_control_noise | 580 | codec.rs (framing: 4096-byte max msgs, 16B AEAD overhead) reusable as-is; tokio Framed wrapper → rewrite |
| ts_control | 2343 | **no sans-io core** — protocol logic interleaved with tokio/hyper. Reusable: the flow knowledge + ts_control_serde. Rewrite: I/O (~few hundred lines glue) + **minimal h2 client = the big net-new chunk, 1500-2500 lines** |
| ts_netstack_smoltcp* | ~4800 | **skip entirely** — flume-blocked; embassy-net (same smoltcp 0.13!) + a custom ~150-line `embassy_net_driver::Driver` backed by the WG task gives the same thing |
| ts_dataplane | 820 | mostly skip (routers/multiderp overkill for 1 transport); has sync core |
| ts_runtime | 4638 | **do not port** (kameo actors + tokio) → re-implement as ~4 embassy tasks, 800-1500 lines |
| ts_packetfilter(+bart) | 519+3097 | compile today. ⚠️ ships only `DropAllFilter` — no allow-all exists; without a filter impl ALL inbound drops. ts_bart `lut` default feature costs 32 KiB flash — disable |

### Control protocol, as actually implemented (ts_control)

1. `GET https://<control>/key?v=<capver>` → JSON `{publicKey}` (TLS
   mandatory).
2. `GET /ts2021` HTTP/1.1 upgrade on same conn: `Upgrade:
   tailscale-control-protocol`, header `X-Tailscale-Handshake: <base64
   Noise IK initiation>` — handshake rides the request, zero extra RTT.
   Machine key = Noise static. Prologue: `"Tailscale Control Protocol
   v<CapabilityVersion>"` — **CURRENT = V130**.
3. Optional challenge packet: magic `FF FF FF 'T' 'S'` + BE-u32 len + JSON,
   read-and-discard (prod control sends it; absent = start of h2 preface).
4. **HTTP/2 over the Noise channel** (h2-in-Noise-in-TLS-in-TCP):
   `POST /machine/register` (header `Ts-Lb: <node pubkey>`; auth key in
   RegisterRequest; `!machine_authorized` → auth URL, re-call with
   `followup` = long-poll) then `POST /machine/map` streaming.
5. Map stream framing: **LE-u32 length + JSON**, no compression (compress
   field exists, never set — no zstd needed!). Deltas via peers_changed/
   removed/patch fields. keep_alive responses are no-ops.
6. ⚠️ MapResponse is parsed from ONE heap allocation; for a small tailnet
   expect **40-70 KB, dominated by derpMap (~30-60 KB)**. Since we
   hardcode a DERP region: **strip derpMap during parse** — the single
   highest-value RAM optimization. Deltas after that: hundreds of bytes.

### DERP client protocol (ts_derp)

- TLS to server, `GET /derp` with `Upgrade: DERP`, then binary frames:
  **1-byte type + BE-u32 length**, max 64 KiB.
- Handshake: server sends ServerKey 0x01 (magic `"DERP🔑"` + server pub);
  client sends ClientInfo 0x02 (node pub + 24B nonce +
  crypto_box(SalsaBox) sealed JSON `{"version":2,...}`); server replies
  ServerInfo 0x03.
- Data: SendPacket 0x04 / RecvPacket 0x05 = 32-byte peer node key + raw
  WireGuard packet, **one WG packet per frame**, no extra framing.
- Keepalive: client is passive; MUST answer Ping 0x12 with Pong 0x13
  (echo 8-byte payload). ⚠️ upstream client kills the connection on
  unhandled frame types incl. Health/Restarting — handle those.
- Skip netcheck/multiderp/STUN entirely: hardcode home region; optionally
  send NotePreferred 0x07 + set `preferred_derp` in MapRequest hostinfo.

### Join sequence + persistence

Minimal flow: register (auth key) → map stream → first MapResponse gives
self node (tailnet IPs ipv4/32 + ipv6/128), peers (node keys = WG statics),
packet filter, derp map → connect home DERP → WG handshakes via DERP →
overlay IP up. DERP connects lazily on first send upstream.

**Persistent state = exactly 3 private keys (~96 bytes)**: machine key
(control Noise static), node key (WG static), network-lock key. Upstream
stores them as a JSON file; disco key is regenerated every boot; node
ID/IPs are NOT persisted (come back in every MapResponse). On ESP32: NVS
via esp-storage, or use an **ephemeral auth key** and skip persistence in
early milestones.

WireGuard needs a **wall clock** (TAI64N handshake timestamps) —
conveniently `MapResponse.control_time` arrives before any peer handshake;
seed offset from that (or SNTP).

### Version pins that matter (v0.4.0, 2026-07-30)

- smoltcp **0.13** — same as embassy-net 0.9.1 → cargo unifies. ⚠️ default
  `IFACE_MAX_ADDR_COUNT=2` = exactly v4+v6, no loopback; set the feature
  explicitly with embassy-net.
- x25519-dalek **3.0.0-pre.6** / curve25519-dalek 5.0.0-pre.6 — TWO
  pre-release crypto crates; builds for riscv32 fine, but supply-chain
  smell. Our firmware's trouble-host tree may want different dalek
  versions — check unification.
- serde_json `raw_value` works with `default-features=false` + alloc
  (verified) — no serde-json-core needed. heapless 0.9 both sides.
  rust ≥1.92, edition 2024, resolver 3.
- TLS: upstream = tokio-rustls + aws-lc-rs (won't cross-compile) →
  replace ts_tls_util (148 LOC) wholesale with esp-mbedtls.

### Suggested build order (refines the milestones)

1. ts_noise port (2 lines) + RNG injection — standalone PR-able.
2. Workspace feature fixes → wire-type layer compiles (~9000 LOC free) +
   add a riscv32 CI check so it sticks. Good upstream contribution.
3. ts_keys getrandom custom backend / rng-injection; esp-hal TRNG.
4. own ts_time::Instant (u64 nanos) over embassy-time.
5. ts_tunnel port (132 lines; break API: `Endpoint::new(key, rng)`,
   inject wall-clock).
6. DERP frame codec port + esp-mbedtls h1-upgrade driver.
7. **Minimal no_std h2 client** over the Noise stream (HPACK static-table
   only, one stream at a time) — the hard part, 1500-2500 lines.
8. embassy-net Driver backed by the WG task; bind existing HTTP server.

## Milestones (each independently demo-able)

M0. **Budget check**: heap watermark logging in current firmware; measure
    free SRAM headroom. Decide alloc strategy (tailscale-rs uses alloc
    liberally — we have esp-alloc, that's fine).
M1. **TLS from the C6**: esp-mbedtls + embassy-net → fetch
    `https://controlplane.tailscale.com/key` (or any HTTPS GET). Proves
    the underlay + TLS + cert story. (Cert roots: embed Let's Encrypt +
    ISRG roots; no CA bundle manager in no_std.)
M2. **ts2021 control handshake**: port/reimplement `ts_noise` +
    `ts_control_noise` client side over M1's TLS; register with a
    **pre-generated auth key**; fetch a netmap; defmt-log our assigned
    100.x.y.z and peer list. (Test against real control plane, or
    Headscale in Docker for a tame lab — protocol is identical.)
M3. **DERP echo**: port DERP client framing; connect to home DERP; prove
    send/recv frames with a peer (laptop running tailscale, ping the C6's
    node key via `tailscale ping --until-direct=false`).
M4. **WireGuard session**: port ts_tunnel to no_std; complete a handshake
    with a peer through DERP; decrypt a ping.
M5. **Overlay netstack**: smoltcp instance on the tailnet IP fed by M4;
    answer ICMP ping from the laptop. THE demo moment.
M6. **Metrics over tailnet**: bind the existing HTTP server to the overlay;
    Prometheus scrapes `http://100.x.y.z/metrics`. Ship it.
M7. (stretch) keepalive/rekey robustness, netmap delta handling, upstream
    the no_std patches.

## Risks / open questions

- **Netmap size vs RAM**: measured expectation 40-70 KB single allocation
  for a small tailnet, ~30-60 KB of which is derpMap. Mitigations, in
  order: strip derpMap during parse (region is hardcoded anyway), ACLs
  limiting the ESP's peer visibility to Prometheus only, incremental
  parse. No zstd needed — upstream never enables compression.
- **Key storage**: node/machine keys must persist across reboots —
  esp-storage + sequential-storage, or accept re-registering each boot
  (auth key reuse, ephemeral node) for early milestones. Ephemeral nodes
  (`tailscale.com/kb` ephemeral auth keys) sidestep persistence entirely.
- **Time**: certificate validation and possibly control need wall-clock →
  SNTP (`sntpc` crate) at boot. embassy-time is monotonic-only.
- **tokio-shaped upstream APIs**: settled — ts_control has NO sans-io
  core, so M2 is a reimplementation against the (portable) wire-format
  crates, and the dominant cost is the minimal no_std HTTP/2 client
  (~1500-2500 lines). Everything else is glue.
- **Packet filter trap**: ts_packetfilter ships only DropAllFilter — port
  ts_bart_packetfilter/ts_packetfilter_state (they compile for riscv32
  today) or hand-write an allow-tailnet filter, else all inbound drops
  silently.
- **Churn**: upstream is experimental; pin a git rev, vendor what we port.
- **Security posture**: upstream says "assume critical security holes";
  fine for coffee metrics, not for anything sensitive. The tailnet ACLs
  should treat the ESP as untrusted (only allow Prometheus → ESP:80).
- **flume / alloc in netstack**: settled — flume has no no_std mode
  (hard blocker for ts_netstack_smoltcp_core), and the channel usage
  (unbounded, per-socket dynamic pipes, drop-based disconnect) doesn't
  map onto embassy-sync. Resolution: skip those crates; embassy-net is
  the same smoltcp 0.13 and we already run it.
- **getrandom on bare metal**: `--cfg getrandom_backend="custom"` + a
  `__getrandom_v03_custom` impl fed by esp-hal TRNG (or upstream an
  rng-injection API into ts_keys — cleaner).
- **dalek pre-releases**: x25519-dalek 3.0.0-pre / curve25519-dalek
  5.0.0-pre in the tree; check version unification against our
  firmware's existing crypto deps before mixing workspaces.

## Alternatives if the rabbit hole gets too deep

- Rung 1 (works today, 30 min): subnet router on any always-on tailnet
  node in the coworking space; Prometheus scrapes the LAN IP through it.
- Rung 2 (weeks): plain WireGuard tunnel C6 → one tailnet peer
  (companion pattern, esp32-tailbridge style); sans-io WG crates:
  wireguard-sans-io (ideal shape, unaudited), rustyguard (needs alloc),
  or the ts_tunnel port from M4 without the control plane.

## References

- tailscale-rs: https://github.com/tailscale/tailscale-rs (+ ARCHITECTURE.md
  in-repo; announcement: tailscale.com/blog/tailscale-rs-rust-tsnet-library-preview)
- MicroLink (C, the existence proof): https://github.com/CamM2325/microlink
- ts2021 protocol description: tailscale.com/blog/ts2021 and the Go client's
  `control/controlbase` package (Noise IK over HTTP upgrade)
- DERP: https://tailscale.com/kb/1232/derp-servers and Go `derp/derphttp`
- Jura firmware learnings that carry over: `README.md` "Empirical findings"
- Feasibility research + sources: `RESEARCH.md` appendix
