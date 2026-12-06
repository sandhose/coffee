# HTTPS, HTTP/3 and 0-RTT from a no_std ESP32-C6: state of play, December 2026

Scope: an ESP32-C6 firmware on esp-hal 1.2.3, esp-radio 1.0.0-beta.1 and embassy-net 0.9.1, with about 18 KiB of heap headroom (152 KiB heap, about 134 KiB used) and about 390 KiB of free flash. It pushes a POST under 1 KiB per brewed coffee to a backend the owner controls.

Each claim is tagged by evidence type:
- **[doc]**: the project documents it.
- **[src]**: I read it in the source at the version given.
- **[measured-me]**: I measured it in this session. The method is in Appendix A.
- **[measured-other]**: someone else published a measurement.
- **[inference]**: my own reasoning, not checked against a source.

---

## 1. Summary and recommendation

**HTTP/3 over QUIC is not realistic on this device today.** No QUIC stack combines no_std, X.509 or pinned-key TLS 1.3 and 0-RTT, and none has been shown running on bare-metal esp-hal.
- **quinn-proto and noq-proto:** std only. noq is part-way through a no_std port; the PRs are from October 2026 [src].
- **quiche, s2n-quic-transport, h3:** std only. All of them fail to compile for `riscv32imac-unknown-none-elf` [measured-me].
- **New no_std QUIC crates (embedded-quic, quon-core):** a few days or weeks old, unaudited. They have no 0-RTT, or no no_std TLS [src].
- **QUIC demonstrated on an ESP32-C6:** only noq under ESP-IDF with std. Its app image alone is 1.69 MiB [measured-other], which is about the size of this whole firmware.

For this workload, QUIC 0-RTT would save one Wi-Fi round trip (a few ms on a LAN) over TLS-over-TCP 0-RTT. The handshake CPU cost is in the hundreds of milliseconds, so that saving is small next to it.

**What works today, in order of preference for this device:**

1. **rustls 0.23.48 in no_std mode, unbuffered (sans-IO) API, with a minimal custom crypto provider.**
   - **What I measured:**
     - Builds for `riscv32imac-unknown-none-elf` on stable [measured-me].
     - Client-side TLS 1.3 resumption and 0-RTT work through the unbuffered API. 0-RTT was accepted by an OpenSSL 3.5.9 server on host [measured-me].
     - Heap peak per connection is about 5.7 KiB on a 64-bit host, with caller-owned record buffers of 4 KiB in and 2 KiB out [measured-me].
     - Code size for a P-256 + AES-128-GCM-only build is about 258 KiB `.text` + 20 KiB `.rodata` standalone [measured-me]. The incremental cost in your image will be lower because core/alloc are shared, but it is still large.
   - **Audit:** rustls itself has a Cure53 audit report in its repo [doc].
   - **Weak points:**
     - The RustCrypto provider is a pre-release that says "DO NOT USE THIS IN PRODUCTION" [doc].
     - Nothing uses the C6 accelerators.
     - You write the glue between the unbuffered API and embassy-net yourself.
2. **mbedtls-rs 0.4.0 with mbedtls-rs-sys-esp 0.1.0** (esp-rs, published 2026-11-27).
   - **Strengths:**
     - Mature C TLS engine (Mbed TLS 3.6.5), TLS 1.3, full X.509 [src].
     - C6 SHA/AES/RSA/ECC acceleration hooks [doc].
     - Already on esp-hal ~1.2, which matches your stack [src].
     - Session resumption with in-RAM tickets [src].
   - **Weak points:**
     - No 0-RTT: Mbed TLS supports client early data, but `MBEDTLS_SSL_EARLY_DATA` is not enabled or wrapped [src].
     - Heap-hungry by default (two 16 KiB record buffers). Smaller buffers force an on-the-fly C build with clang, cmake and ninja [doc].
     - The ECC accelerator is reported to give no speedup for P-256 on the C6 [measured-other].
3. **embedded-tls.** Smallest code (about 99 KiB `.text` for a P-256 + rustpki build [measured-me]), native `embedded-io-async`, no allocator. But:
   - The latest release, 0.19.0 (2026-06-01), accepts a server Finished without any Certificate or CertificateVerify. That is an authentication bypass, fixed on main in October 2026 and not released [src].
   - It has no session resumption and no 0-RTT ([issue #11](https://github.com/embassy-rs/embedded-tls/issues/11), open since 2021).
   - Main is mid-rework onto a git-pinned `embassy-crypto`.

   Wait for a release after the fix.

**Recommended staging** (details in §9):
- **Stage 0 (backend):** HTTPS endpoint with TLS 1.3 only. Private CA or pinned key, one short chain, P-256 or Ed25519. Session tickets on. Records capped at 4 KiB. An idempotency key required on the POST from day one.
- **Stage 1 (device):** HTTP/1.1 over rustls-unbuffered (or mbedtls-rs if flash will not fit), with keep-alive within bursts and full handshakes otherwise.
- **Stage 2:** keep resumption tickets in RAM.
- **Stage 3:** turn on 0-RTT for the idempotent POST, and have the server enforce 425 Too Early and dedup.
- **QUIC/HTTP/3:** only if noq or similar lands no_std and the flash budget changes, for example a 4 MiB slot. Nothing in stages 0-3 needs rework for that, because the idempotency-key semantics carry over unchanged.

**The biggest unknown is CPU time for a full handshake with RustCrypto P-256 on the 160 MHz RISC-V.**
- Tuned C (CycloneCRYPTO) needs about 70 ms per P-256 operation, so about 290-360 ms per full handshake [measured-other].
- One embedded-tls user saw a 9.1 s handshake on a 240 MHz ESP32-S3 with a P-384 chain in RustCrypto [measured-other].

Measure P-256 and X25519/Ed25519 with RustCrypto on the device before you commit (§10).

---

## 2. TLS 1.3 client options

| | rustls 0.23.48 (no_std) | mbedtls-rs 0.4.0 | embedded-tls 0.19.0 (release) | krabitls 0.7.0 | wolfSSL (Rust) |
|---|---|---|---|---|---|
| Released | 2026-12-03 | 2026-11-27 | 2026-06-01 (main active 2026-12-06) | 2026-11-30 | wolfssl 8.2.0, 2026-10-28 |
| no_std | yes, needs alloc [src] | yes, needs alloc [doc] | yes, no alloc [doc] | yes, no heap [doc] | no (std wrapper) [src] |
| I/O model | sans-IO `UnbufferedClientConnection`. You write the glue | `embedded-io-async` 0.7 `Read`/`Write` [src] | `embedded-io-async` 0.7 [src] | blocking `embedded-io` / sans-IO [src] | std sockets |
| Builds for riscv32imac (my test) | yes | n/a (C lib prebuilt for this target) [doc] | yes | not tested | no |
| Suites / key exchange | provider-defined; RustCrypto: AES-GCM, ChaCha; X25519, P-256, P-384 [src] | full Mbed TLS 3.6.5 set [src] | AES-128/256-GCM, ChaCha (fn), CCM; P-256 default [src] | AES-128-GCM, ChaCha; X25519, P-256, ML-KEM [doc] | full |
| Chain + hostname verification | yes, webpki [doc] | yes; dates only with `hook-wall-clock` [doc] | 0.19: rustpki walk (constraint bug #217) or old webpki 0.101; main: webpki 0.103 [src] | pinned key / SAN / pinned roots [doc] | yes |
| Sig algs | provider-defined (ECDSA, Ed25519, RSA) | all | P-256 (+P-384, Ed25519, RSA features) | Ed25519, ECDSA, RSA, ML-DSA | all |
| PSK ticket resumption | yes, with your own `ClientSessionStore`; RAM only [src] | yes (`SavedSession`), RAM only [src] | no (tickets ignored) [src] | no (tickets discarded) [src] | yes |
| 0-RTT client | **yes**; worked against OpenSSL [measured-me] | no (Mbed TLS has it, not enabled/wrapped) [src] | no (#11) | no | yes in C |
| External PSK | no in 0.23 (PR #3490 open) [src] | yes (`Authentication::Psk`) [doc] | yes (`with_psk`) [src] | no | yes |
| Client certs | yes | yes | yes (0.19) [doc] | yes [doc] | yes |
| HW crypto on C6 | only by writing your own provider | SHA, AES, RSA, ECC hooks [doc] | none (main: via `embassy-crypto` drivers) | pluggable [doc] | C has ESP32 HW support |
| RAM per conn | ~5.7 KiB heap + caller bufs (4K in / 2K out) [measured-me] | 2×16 KiB default; 256 B-16 KiB configurable [doc]; ESP-IDF tuned ≈24 KiB idle [measured-other] | caller bufs; read buf ≥16,640 recommended [doc] | ~10-15 KiB stack [doc] | n/a |
| Code size | ~258 KiB `.text` trimmed, ~516 KiB full provider [measured-me] | ~155 KB under ESP-IDF [measured-other]; not isolated for mbedtls-rs | ~99 KiB `.text` [measured-me] | 64 KiB `.text` RV32 Ed25519/X25519 [doc] | n/a |
| Audit | rustls: Cure53 (TLS-01) [doc]; provider: none | none public that I found | none; auth bypass fixed Oct 2026 | "unaudited hobby" [doc] | wolfCrypt FIPS (C) |

## 3. QUIC / HTTP/3 options

| | Runs no_std? | TLS / 0-RTT | HTTP/3 | Seen on MCU | Blocker for this device |
|---|---|---|---|---|---|
| quinn-proto 0.11.19 | no; fails without std [measured-me]; issue #579 open since 2019 | rustls; 0-RTT yes | h3 + h3-quinn (std) | no | std (`Instant`, `std::` in 42 files) [src] |
| noq-proto 1.6.0 (n0 fork of quinn) | no, port in progress (PRs #820-#851, Oct 2026) [src] | rustls; 0-RTT yes | no | **yes: ESP32-C6 under ESP-IDF (std)**, app 1.69 MiB [measured-other] | std; flash |
| s2n-quic-core / -transport 0.92 | core: yes [measured-me]; transport: no [measured-me] | s2n-tls / rustls (std) | no | no | transport is std |
| quiche 0.30.1 | no [measured-me] | BoringSSL (C) | yes (std) | no | std + BoringSSL |
| embedded-quic 0.3.0 (2026-12-02) | yes, no alloc [doc] | own TLS: P-256 raw public keys only; **no resumption, no 0-RTT, no X.509** [doc] | no | no report | 4 days old, unaudited, no 0-RTT |
| quon-core 0.1.0 (2026-11-28) | yes, no alloc [doc] | `quon-tls-rustls` is std [doc] | `quon-h3` no_std + alloc [doc] | no | TLS layer std, brand new |
| esp-http3 1.6.3 (ESP-IDF component, C) | ESP-IDF only | Mbed TLS; tickets "experimental"; 0-RTT not mentioned [doc] | yes | ESP32 family; 64 KiB default rx buffer [doc] | ESP-IDF, not esp-hal |
| Quant (C, NDSS 2020 paper) | RIOT/ESP32 | own | no | ESP32: <16 KB heap + packet bufs [measured-other, from search excerpt] | research code |
| h3 0.0.8 (hyperium) | no; deps pull std [measured-me] | n/a | yes | no | std, not sans-IO for no_std |

---

## 4. Q1: TLS 1.3 client libraries in detail

### 4.1 embedded-tls (originally drogue-iot, now maintained under embassy-rs)

- **Versions and activity.** The latest release is 0.19.0, published 2026-06-01 ([crates.io API](https://crates.io/api/v1/crates/embedded-tls)). The repo moved to [embassy-rs/embedded-tls](https://github.com/embassy-rs/embedded-tls). Main has about 100 commits since, the last on 2026-12-06. Main depends on `embassy-crypto` through a **git rev** pin (main `Cargo.toml`) [src], so it is not publishable as is. There are 23 open issues and PRs.
- **Correctness history you should know about:**
  - **Authentication bypass.** [#215](https://github.com/embassy-rs/embedded-tls/issues/215), "TLS 1.3 client accepts Finished without server authentication", was reported against 0.18.0 and fixed by commit [999157ae9](https://github.com/embassy-rs/embedded-tls/commit/999157ae9) on 2026-10-02 [src]. An on-path attacker could complete a handshake with no certificate, whatever verifier was configured. The fix is not in 0.19.0, which predates it.
  - **Chain constraints.** [#217](https://github.com/embassy-rs/embedded-tls/issues/217): the `rustpki` verifier did not check CA constraints on intermediates. Main now accepts only a leaf that the root signed directly, and recommends `webpki` for real chains (commit 7c7d9e442) [src].
  - **Before 2026-09-14,** `TlsContext::new` defaulted to `NoVerify` (commit d70078605) [src].
- **no_std and I/O.** Defaults to `std`. With `default-features = false` it needs no allocator unless you enable `rsa`. Async `TlsConnection::new(socket, read_buf, write_buf)` over `embedded_io_async::{Read, Write}` 0.7; a blocking variant exists [src, 0.19.0 `src/asynch.rs`].
- **Suites and key exchange (0.19.0).**
  - Cipher suites: AES-128-GCM-SHA256 and AES-256-GCM-SHA384 implemented as `TlsCipherSuite` types [src `src/config.rs`].
  - Key exchange: P-256 ECDHE; X25519 and ML-KEM hybrids on main [src].
- **Verification (0.19.0).**
  - The `rustpki` `CertVerifier` walks the chain and checks the hostname against CN/SAN DNS names [src `src/pki.rs`].
  - Alternatively, `webpki` 0.101.7.
  - On main, `webpki::CertVerifier` uses rustls-webpki 0.103 without alloc and refuses a missing server name [doc, main README].
- **Resumption and 0-RTT: neither.**
  - `NewSessionTicket` is parsed and dropped (`src/common/decrypted_read_handler.rs:53`) [src].
  - The only PSK is an **external** PSK (`TlsConfig::with_psk`, with `psk_dhe_ke` mode only) [src `src/config.rs:403`, `src/handshake/client_hello.rs:107`].
  - The `early_data` extension is `Unimplemented` [src].
  - [#11 "Add support for early_data extension"](https://github.com/embassy-rs/embedded-tls/issues/11) has been open since 2021.
  - KeyUpdate is an open PR, [#230](https://github.com/embassy-rs/embedded-tls/pull/230).
- **Client certificates.** Yes in 0.19.0 [doc, CHANGELOG].
- **RAM.** No heap. The caller supplies record buffers, and the read buffer must hold a full TLS record: 16,640 B recommended (CHANGELOG 0.16.1). Smaller buffers come with "no guarantee" [doc]. If your server caps records (§7.3), a 4-8 KiB read buffer should work [inference].
- **Code size.** 98,982 B `.text` + 2,852 B `.rodata` for a minimal async client: P-256 + AES-128-GCM + rustpki, `opt-level="s"`, LTO, riscv32imac [measured-me].
- **Hardware crypto.** [#123 "HW accelerated crypto"](https://github.com/embassy-rs/embedded-tls/issues/123) is open. Main's move to `embassy-crypto` drivers is the intended route [doc, main README].
- **Deployments.** Default TLS backend in reqwless [src]. [#194](https://github.com/embassy-rs/embedded-tls/issues/194) reports an ESP32-S3 at 240 MHz, embassy-net, P-384/ECDSA chain to github.com: **9.1 s handshake, with the executor blocked for 6.8 s** [measured-other].
- **Audit.** None found.

### 4.2 rustls in no_std mode

- **Versions and activity.**
  - 0.23.48 was released 2026-12-03 ([crates.io API](https://crates.io/api/v1/crates/rustls)).
  - Main is `0.24.0-dev.3` (`rustls/Cargo.toml` on main) [src].
  - PR [#3408 "Bring back support for no_std"](https://github.com/rustls/rustls/pull/3408) was merged 2026-11-02 after earlier 0.24-dev changes had dropped it [src].
  - A rustls maintainer (djc) wrote on 2026-09-03 that "rustls will be able to function fine without `std` in 0.24 … but not without `alloc`" ([quinn#579](https://github.com/quinn-rs/quinn/issues/579)).
  - Very active: 93 open issues and PRs, many 2026 resumption fixes (#3312, #3369, #3394, #3457).
- **no_std.**
  - `std` is a cargo feature. The crate root is `#![no_std]` [src `src/lib.rs:382`].
  - Without std you must use `ClientConfig::builder_with_details(provider, time_provider)`.
  - `Resumption::default()` becomes `disabled()`. You get resumption back with `Resumption::store(Arc<dyn ClientSessionStore>)` [src `src/client/client_conn.rs:499-553`].
  - Needs `alloc` and `Arc`; riscv32imac has native atomics, so that is fine.
- **Build check.**
  - `rustls` (no default features) + `rustls-rustcrypto 0.1.0-pre.0` (`alloc`) compiles for `riscv32imac-unknown-none-elf` on Rust 1.100 stable [measured-me].
  - You must give getrandom a custom backend (`--cfg getrandom_backend="custom"`). The tree contains getrandom 0.2 (which routes to the `__getrandom_v03_custom` symbol) and 0.4 (`__getrandom_v04_custom`), so define both [measured-me].
- **I/O model.**
  - `UnbufferedClientConnection::process_tls_records(&mut [u8])` returns states: `EncodeTlsData`, `TransmitTlsData`, `BlockedHandshake`, `ReadTraffic`, `WriteTraffic`, `Closed`.
  - All record buffers are caller-owned [src `src/conn/unbuffered.rs`].
  - No embedded-io-async adapter exists on crates.io that I could find. You write about 150 lines of glue over embassy-net `TcpSocket` [inference].
- **Crypto providers.**
  - `rustls-rustcrypto` 0.1.0-pre.0 (2026-11-09) has a README banner "USE THIS AT YOUR OWN RISK! DO NOT USE THIS IN PRODUCTION" [doc]. Its `quic::HeaderProtectionKey` methods are `todo!()` [src `src/quic.rs`], so it cannot be used for QUIC as published. n0 maintains a fork for their QUIC use (§5.2).
  - `ring` and `aws-lc-rs` need C/asm and are not usable on bare-metal riscv32imac. ring's no_std build fix is [rustls#2811](https://github.com/rustls/rustls/pull/2811), but bare-metal RISC-V without a libc was not tested here [inference].
  - `rustls-graviola` targets x86_64/aarch64 only [doc].
  - `rustls-mbedcrypto-provider` (Fortanix) uses the std `mbedtls` crate [doc].
  - **Practical path: your own minimal provider.** One kx group, one verify algorithm, one suite. This is the size win (next bullet). It is also where you could later plug in esp-hal SHA/AES. ECC probably is not worth it (§6.4).
- **Code size.**
  - With the full `rustls_rustcrypto::provider()` (P-256, P-384, X25519, RSA, Ed25519, ChaCha, AES-GCM): **515,830 B `.text`** + 29 KB `.rodata` [measured-me].
  - The provider references every algorithm through statics, so LTO cannot drop any of them. The biggest are `rsa`/`crypto_bigint` (~81 KiB) and `sha2` (~50 KiB) [measured-me].
  - Trimmed provider (P-256 ECDHE, ECDSA-P256-SHA256 verify, TLS13_AES_128_GCM_SHA256): **257,992 B `.text` + 20,402 B `.rodata`** [measured-me].
  - In the trimmed build: rustls ~86 KiB, webpki ~24 KiB, p256+primeorder ~16 KiB, sha2 ~15 KiB, aes ~9 KiB, plus about 50 KiB of `core`/`alloc` and unattributed code that your firmware already partly has.
  - Expect about 180-230 KiB incremental flash [inference]. That is about half of your free flash.
- **RAM.** Host measurement with a counting allocator: unbuffered client, trimmed provider, P-256 two-certificate chain from OpenSSL 3.5.9 [measured-me, 64-bit host, so pointer-heavy structures are about 1.3-2× larger than on RV32]:
  - Config + provider + one root: **1.6 KiB**.
  - Full handshake: **peak 5.6-5.7 KiB** heap during the connection, 4.5 KiB at handshake completion.
  - Resumed handshake: **peak 4.4 KiB**, 1.8 KiB at completion.
  - Caller buffers used: 4 KiB in, 2 KiB out.
  - Crypto runs on the stack. RustCrypto P-256 stack use is not measured.
- **Verification.** webpki path validation and hostname checks [doc]. Signature algorithms come from the provider. Raw public keys (RFC 7250) are supported in 0.23; iroh uses them [doc, iroh blog].
- **Resumption and 0-RTT.**
  - Client 0-RTT through the unbuffered API: `TransmitTlsData::may_encrypt_early_data()` → `MayEncryptEarlyData::encrypt()` [src `client_conn.rs:1009-1050`].
  - **Tested** against `openssl s_server -early_data -no_anti_replay`. Resumed (`handshake_kind() == Resumed`), server log "Early data received", POST delivered in 0-RTT [measured-me].
  - With OpenSSL's default anti-replay on, the same server refused rustls's PSK and fell back to a full handshake, while it accepted OpenSSL s_client's 0-RTT. I did not find the cause (§10).
  - rustls only offers `psk_dhe_ke` (the server code requires `psk_dhe`, `src/server/tls13.rs:345-348`), so resumption still costs one ECDHE [src].
  - Tickets cannot be serialized ([rustls#2287](https://github.com/rustls/rustls/issues/2287), closed: "client session store types are not serializable"). Tickets survive only while the device stays up [src].
- **External PSK.** Not in 0.23 ([rustls#174](https://github.com/rustls/rustls/issues/174) open; [PR #3490](https://github.com/rustls/rustls/pull/3490) open for RFC 8446 §4.2.11 external PSK) [src].
- **Deployments.** n0's noq/iroh on ESP32-C6 uses rustls with RustCrypto, but under ESP-IDF std (§5.2). I found no published bare-metal esp-hal deployment of rustls.
- **Audit.** [audit/TLS-01-report.pdf](https://github.com/rustls/rustls/blob/main/audit/TLS-01-report.pdf) (Cure53) is in the repo [doc]. The RustCrypto provider is not covered.

### 4.3 mbedtls-rs (esp-rs; this is what "esp-mbedtls" became)

- **Versions and activity.**
  - [esp-rs/esp-mbedtls](https://github.com/esp-rs/esp-mbedtls) now redirects to [esp-rs/mbedtls-rs](https://github.com/esp-rs/mbedtls-rs) (identical metadata from the GitHub API).
  - Crates (all published 2026-11-27): `mbedtls-rs` 0.4.0, `mbedtls-rs-sys` 0.4.0, and the new `mbedtls-rs-sys-esp` 0.1.0 (esp-hal hardware hooks, split out in PR #191) [crates.io API, src].
  - Active: about 25 commits since July 2026. Recent ones add restartable ECC (#170), a key-exchange group allowlist (#176), DTLS 1.2 and PSK/EC-JPAKE (#190), and per-PR size reports.
- **Compatibility with your stack.**
  - `mbedtls-rs-sys-esp` depends on `esp-hal = "~1.2.0"` [src workspace `Cargo.toml`].
  - esp-radio 1.0.0-beta.1 (2026-09-16) depends on `esp-hal ~1.2.0` and `esp-rtos ^0.4` ([crates.io deps API](https://crates.io/api/v1/crates/esp-radio/1.0.0-beta.1/dependencies)). The versions line up.
  - The examples' `Cargo.toml` still pins esp-hal git with a comment that esp-radio beta.0 was on 1.1. That comment is stale [inference].
- **Engine.** Espressif's Mbed TLS fork at **3.6.5** (`build_info.h` at submodule rev ffb280b) [src]. TLS 1.2 + 1.3 client and server, plus DTLS 1.2 [doc].
- **no_std.** `no_std`, "but needs `alloc`" [doc]. Async API over `embedded_io_async::{Read, Write}`; blocking API too [src].
- **Build.**
  - Prebuilt `.a` files for `riscv32imac-unknown-none-elf`, used only with the default `tls` profile [doc].
  - Smaller record buffers or a trimmed algorithm set force an on-the-fly build. That needs clang, cmake ≥3.19 and ninja. On macOS it also needs the `llvm-tools` component or a non-Apple clang [doc, mbedtls-rs-sys README].
  - On your Nix machine that means `nix run`/devShell tooling.
- **Verification.**
  - Full X.509 chain, signature and hostname checks [doc].
  - **Validity dates are not checked unless `hook-wall-clock` is enabled and a clock installed.** Without it, "an expired or not-yet-valid peer certificate is accepted even under `AuthMode::Required`" [doc]. `mbedtls-rs-sys-esp` provides `EspRtcWallClock` [doc].
  - Your SNTP time makes this usable.
- **Resumption.** `Session::save()` → `SavedSession`, and `connect_with_session()`. The saved session is bound to the server name [src `session/asynch.rs:375-399`, `session.rs:70-123`].
  - In memory only: no `mbedtls_ssl_session_save` wrapper [src].
  - All TLS 1.3 key-exchange modes are enabled (`MBEDTLS_SSL_TLS1_3_KEY_EXCHANGE_MODE_PSK_ALL`) [src `session.rs:1019-1021`]. So **psk_ke** resumption, with no ECC at all, is possible if the server agrees [inference from Mbed TLS semantics].
  - TLS 1.3 ticket age without `MBEDTLS_HAVE_TIME` is untested (§10).
- **0-RTT.**
  - Mbed TLS 3.6 has client early data behind `MBEDTLS_SSL_EARLY_DATA`. It is commented out in the default `mbedtls_config.h` (line 1955 at that rev) [src].
  - mbedtls-rs-sys's feature-to-define map has no early-data entry, and mbedtls-rs has no API for it [src].
  - Adding it means a PR to both crates (config define + `mbedtls_ssl_write_early_data` wrapper) [inference].
- **Client certs, PSK.** Yes; `Authentication::Psk` [doc].
- **Hardware crypto (C6).** Per `mbedtls-rs-sys-esp`: SHA-1/224/256 (not SHA-384/512 on C6), AES, RSA mod-exp, ECC P-192/P-256 point multiplication and point verification [doc].
  - It runs through esp-hal's crypto work queues.
  - "An algorithm whose hook is registered, but whose esp-hal work queue is not serviced, blocks forever" [doc].
- **RAM.**
  - Default: two 16 KiB record buffers per connection, "~32 KiB of heap per connection".
  - `ssl-in-content-len-*` and `ssl-out-content-len-*` go down to 256 B. "A client lowering IN should request MFL ≤ IN" [doc].
  - Handshake heap (X.509 parse, ECP contexts) comes on top and is not measured for mbedtls-rs. Under ESP-IDF, a tuned Mbed TLS connection was measured at about 24 KiB idle and about 30 KiB under traffic, with about 155 KB of flash ([pinscope, 2026-10-13](https://pinscope.dev/guides/esp32-tls-memory)) [measured-other].
- **Code size.**
  - The repo's size bot reports about 1.08 MB FLASH for the full `client` example on esp32c6, with Wi-Fi and the full `tls` profile ([PR #191 size report](https://github.com/esp-rs/mbedtls-rs/pull/191)) [measured-other]. That is not isolated.
  - The prebuilt `libmbedcrypto.a`, `libmbedtls.a` and `libmbedx509.a` archives total about 1.8 MB before GC, which tells you nothing about linked size [measured-me].
  - The TLS increment is unknown; plan for 120-200 KiB [inference].
- **Deployments.** ESP32-C3/C6 examples in the repo and third-party demos, for example [flippette/esp-tls](https://github.com/flippette/esp-tls) (C3/C6). reqwless main has an optional `mbedtls-rs` 0.1 dependency [src].
- **Audit.** No public audit of Mbed TLS 3.6 that I found. It is fuzzed under OSS-Fuzz and is a TrustedFirmware project [inference/general knowledge].
- **Other Mbed TLS bindings.**
  - `mbedtls` 0.13.6 (Fortanix, std-oriented).
  - `embedded-mbedtls` 0.2.0 (2025-03, low activity).

  Neither is a better fit.

### 4.4 wolfSSL

- The official Rust wrapper in the wolfSSL repo is only `wolfssl-wolfcrypt`, which covers the crypto primitives and no TLS ([wrapper/rust/README.md](https://github.com/wolfSSL/wolfssl/tree/master/wrapper/rust)) [doc].
- The `wolfssl` crate 8.2.0 (expressvpn) and `wolfcrypt-tls` 0.4.0 are std wrappers [src].
- wolfSSL in C runs on ESP32 with hardware acceleration and has a QUIC API. Using it from no_std Rust means writing your own bindings and porting its build to esp-hal [inference].
- wolfSSL's own C6 benchmark shows P-256 operations at about 307-322 ms with hardware on or off (search-excerpt summary of the [wolfSSL blog](https://www.wolfssl.com/espressif-risc-v-hardware-accelerated-cryptographic-functions-up-to-1000-faster-than-software/); not fetched in full) [measured-other].
- Not recommended.

### 4.5 Newer no_std TLS clients (all unaudited)

- **krabitls 0.7.0** ([kaidokert/krabitls-rs](https://github.com/kaidokert/krabitls-rs)):
  - TLS 1.3 + DTLS 1.3, no heap, no unsafe.
  - Measured `.text` on RV32IMAC is 63.9 KiB (Ed25519/AES-GCM/X25519), with about 10.5 KiB peak stack [doc].
  - Its own README says "A hobby `no_std` TLS 1.3 client… Don't use it for anything you care about".
  - No resumption: tickets are discarded [src `client/engine.rs:917`].
  - Its footprint table is a useful lower bound for what a minimal TLS 1.3 client costs.
- **Others:** GatoPSKTLS 0.1.0 (an embedded-tls fork for PSK), `tls86`, `tlskit` (2026-12-05). Days old; ignore for now.

---

## 5. Q2: QUIC and HTTP/3 without std

### 5.1 Compile checks (stable 1.100, `--target riscv32imac-unknown-none-elf`, `default-features = false`) [measured-me]

| crate | result | cause |
|---|---|---|
| quinn-proto 0.11.19 | fails | `can't find crate std`; `src/lib.rs:108` uses `std::time::{Instant, SystemTime}` |
| noq-proto 1.6.0 | fails | same; `src/lib.rs` comment: "The crate does not (yet) support no_std" |
| s2n-quic-core 0.92.0 | builds | codecs, frames, recovery only; no connection state machine |
| s2n-quic-transport 0.92.0 | fails | not `#![no_std]`; `once_cell` and others need std |
| quiche 0.30.1 | fails | std + BoringSSL |
| h3 0.0.8 | fails | `bytes`, `futures-*`, `fastrand` pulled with std |

### 5.2 What exists

- **quinn-proto.**
  - Sans-IO, but std (`Instant` everywhere) and rustls 0.23 with ring or aws-lc-rs by default [src].
  - [quinn#579 "no_std support"](https://github.com/quinn-rs/quinn/issues/579) has been open since 2019. Maintainers in Sept 2026: no_std + alloc is "a reasonable goal, but probably still not trivial (for example, there's a lot of `Instant`)".
  - [PR #2701](https://github.com/quinn-rs/quinn/pull/2701) moves quinn to rustls 0.24-dev and is open [src].
- **noq** (n0-computer's quinn fork, 1.6.0, 2026-12-02).
  - Runs on an **ESP32-C6 under ESP-IDF (std, FreeRTOS)** with rustls + a RustCrypto provider fork, raw public keys, Ed25519/X25519 ([iroh blog, 2026-10-09](https://www.iroh.computer/blog/noq-on-an-esp32-c6); [noq-interop README](https://github.com/n0-computer/iroh-esp32-examples/tree/main/noq-interop)).
  - App image: **1,772,608 B** (1.69 MiB) at `opt-level="s"`, 1.46 MiB with `opt-level="z"` + `panic="immediate-abort"`. The biggest pieces are "noq-proto (~240 KB of symbols), rustls (~140 KB) and curve25519/ed25519 (~64 KB)" [measured-other].
  - Memory tuning to fit the C6 without PSRAM: 4 KiB stream window, 8 KiB connection windows, TLS ticket cache off, a 40 KiB main stack. The Rust heap "stays at ~31 KB" under load ([server-esp32 README](https://github.com/n0-computer/iroh-esp32-examples/blob/main/server-esp32/README.md)) [measured-other].
  - no_std work is visible in noq PRs #820, #838, #840, #847, #848 (merged) and #851 ("proto: add an Instant type for targets without std", open, 2026-10-16) [src]. The blog mentions "a very experimental fork of noq that does support embassy", with no link [doc].
  - Of all the QUIC stacks, this one is the most likely to become usable on esp-hal [inference].
- **s2n-quic.** Only `s2n-quic-core` is no_std. The transport and TLS providers are std [measured-me].
- **quiche, neqo, tquic, msquic, picoquic, ngtcp2.**
  - quiche needs std + BoringSSL. neqo needs NSS. tquic 1.6.0 was last released 2025-02-25 and is std + BoringSSL [crates.io API].
  - ngtcp2/nghttp3 are C and allocator-based, with pluggable crypto (wolfSSL, BoringSSL, OpenSSL, GnuTLS). I found no ESP-IDF or bare-metal port write-up with numbers.
  - Using any of these from esp-hal means C FFI plus a C TLS library: Mbed TLS has no ngtcp2 backend, wolfSSL does [inference].
- **Embedded-specific QUIC.**
  - **embedded-quic 0.3.0** ([microtun/embedded-quic](https://github.com/microtun/embedded-quic), first published 2026-12-02, 9 downloads): synchronous sans-IO, no allocator.
    - TLS 1.3 with `TLS_AES_128_GCM_SHA256` and P-256 raw public keys only.
    - "Unsupported: X.509… TLS PSKs, session resumption, and 0-RTT."
    - Stream buffers are 19 KiB at the defaults [doc].
    - No HTTP/3.
  - **quon** ([quic-rs/quic](https://github.com/quic-rs/quic), 0.1.0, 2026-11-28): `quon-core` is no_std/no-alloc with a "< 32 KiB embedded footprint" claim, and `quon-h3` is no_std + alloc. Its TLS crate `quon-tls-rustls` is std [doc]. Brand new, 32 downloads.
- **HTTP/3 layers.**
  - `h3` 0.0.8 (2025-05-06) is generic over a QUIC trait but async and std-bound [measured-me].
  - `quon-h3` and `h3-proto` (0.0.0) claim sans-IO no_std. They are too new to rely on.
- **Other MCU reports.**
  - **esp-http3** (ESP-IDF component, C, v1.6.3): "A QUIC HTTP/3 Client for ESP32, ported from Python implementation", TLS 1.3 via Mbed TLS. Session tickets are marked "(experimental)" and 0-RTT is not mentioned. Defaults: 64 KiB receive buffer, ≥8 KB task stack; PSRAM preferred but not required ([component page](https://components.espressif.com/components/78/esp-http3)) [doc].
  - The NDSS 2020 paper on Quant reports a QUIC client on an ESP32-DevKitC using "less than 16 KB of heap memory (plus packet buffers)" ([paper](https://www.ndss-symposium.org/wp-content/uploads/2020/04/diss2020-23001-paper.pdf)) [measured-other; from a search excerpt, not read in full].

### 5.3 What blocks QUIC on this device

1. **std.** Every mature Rust QUIC stack uses `std::time::Instant`, std collections and `std::io` (§5.1).
2. **TLS.** QUIC needs a TLS 1.3 handshake API that exports secrets per encryption level, plus header-protection keys.
   - rustls has `rustls::quic`, but the published RustCrypto provider leaves header protection as `todo!()` [src].
   - Mbed TLS 3.6 has no QUIC API.
   - embedded-tls has none.
3. **Memory.**
   - A QUIC connection needs per-stream reassembly, sent-packet tracking for recovery, and a crypto stream buffer for the server's flight.
   - The client's first datagram must be padded to ≥1200 bytes (RFC 9000 §14.1).
   - noq needed about 31 KiB of heap with tiny windows. embedded-quic's defaults are about 19 KiB plus TLS.
   - **Your free heap is about 18 KiB.**
4. **Flash.** noq-based firmware is 1.46-1.69 MiB in total. Your 2 MiB slot already holds 1.7 MiB.
5. **UDP and timers.** embassy-net UDP sockets and embassy-time are adequate. Under smoltcp each UDP socket owns RX/TX rings, about 2× MTU or more. xarxa's packet pool removes that per-socket buffer cost (see §5.4).

### 5.4 xarxa

[xarxa](https://github.com/embassy-rs/xarxa) 0.15.0 (2026-12-03) is the replacement for smoltcp. embassy-net main's features now forward to `xarxa/*` [src embassy-net `Cargo.toml` on main].
- **TLS.** No direct impact as long as you consume a `TcpSocket` through `embedded-io-async` [inference].
- **QUIC and UDP.** Its pooled, zero-copy packet buffers remove the "at least 2× MTU of RAM for each UDP … socket" cost that smoltcp imposes [doc]. That helps a future QUIC client a little.
- **Upgrade order.** Keep your TLS glue on `embedded-io-async`, so the stack change touches only socket construction.

---

## 6. Q3: 0-RTT for this workload

### 6.1 Which clients can send early data

| Client | Can send 0-RTT? | Evidence |
|---|---|---|
| rustls 0.23 (no_std, unbuffered) | Yes | `may_encrypt_early_data()`; tested against OpenSSL [measured-me] |
| mbedtls-rs 0.4 | No (C library could) | `MBEDTLS_SSL_EARLY_DATA` off, no wrapper [src] |
| embedded-tls 0.19 / main | No | issue #11 [src] |
| krabitls, embedded-quic | No | [doc] |
| noq / quinn (std) | Yes, QUIC 0-RTT | std only |

### 6.2 What the server must do

- **Issue resumable tickets with early data allowed.** The `NewSessionTicket` carries the `early_data` extension with `max_early_data_size` > 0 (RFC 8446 §4.6.1, §4.2.10). Ticket lifetime is at most 7 days (§4.6.1).
- **Accept early data in the TLS stack.** For example:
  - nginx: `ssl_early_data on`.
  - HAProxy: `allow-0rtt`.
  - rustls server: `max_early_data_size`. rustls fixed "server: only allow early data for first PSK" in [#3312](https://github.com/rustls/rustls/pull/3312), Sept 2026.
  - OpenSSL: `SSL_CTX_set_max_early_data`.

  Go's `crypto/tls` has no 0-RTT server support, to my knowledge [inference/general knowledge, not re-verified].
- **Anti-replay (RFC 8446 §8).** Single-use tickets, or ClientHello recording within a freshness window. Even then, §8 notes this protects only within one server instance or cluster with shared state, and §E.5 that the client can be induced to retry.
- **HTTP semantics (RFC 8470).**
  - A TLS-terminating proxy adds `Early-Data: 1` when forwarding early data.
  - The origin may answer **425 Too Early**. The client must then retry after the handshake completes.
  - HTTP/3 inherits this (RFC 9114 §10.9; RFC 9001 §4.6 for QUIC 0-RTT keys).
- **Record size.** Cap the server's record size. This matters for every TLS option here, not just 0-RTT (§7.3).

### 6.3 Replay safety for an "append event" POST

- **The risk.** Without protection, a replayed 0-RTT POST appends a duplicate brew. A network attacker who captured the first flight can replay it to the same or another server instance until the ticket expires (RFC 8446 §2.3, §8, §E.5).
- **The client's own retries.** When early data is rejected, the client resends the request in 1-RTT. If the server processed the early data and the response was lost, that resend is a duplicate too.
- **0-RTT data is not forward-secret.** Compromise of the server's ticket key exposes it (§2.3). For coffee counts that is acceptable [inference].
- **Fix: an idempotency key in every request.** For example, `Idempotency-Key: <device-id>:<boot-id>:<seq>`, or a UUIDv7 generated from the TRNG. Back it with a unique constraint on the server's events table, and make a duplicate return the original 2xx.
  - Replays then become no-ops whatever the TLS layer does.
  - The key is the same for HTTP/1.1, HTTP/2, HTTP/3, 0-RTT or not. **Build it first; it is the only part of the 0-RTT story that cannot be retrofitted cheaply.**
  - Add a body timestamp and have the server reject events older than the ticket lifetime. That bounds delayed replays of a dedup row you might later purge [inference].
- **Reading `Early-Data: 1`.** The server can also refuse non-idempotent requests that arrive with `Early-Data: 1` and lack a key, answering 425.

### 6.4 How much 0-RTT saves here

**Wire cost, measured locally** with `openssl s_server`/`s_client` 3.5.9 through a byte-counting proxy [measured-me]:
- Setup: TLS_AES_128_GCM_SHA256, P-256 ECDHE, and a two-certificate ECDSA P-256 chain (leaf 437 B + intermediate 400 B DER). The root (382 B) is on the device.
- The POST is 272 B.
- HTTP response bytes are excluded.

Per-message sizes for the full handshake [measured-me]:

| Message | Size |
|---|---|
| ClientHello | 268 B |
| ServerHello | 155 B |
| EncryptedExtensions | 6 B |
| Certificate | 855 B |
| CertificateVerify | 78 B |
| Finished | 36 B |
| NewSessionTicket | 65 B (OpenSSL) |

Round trips and bytes per scenario:

| Scenario | RTTs until response (TCP+TLS+HTTP) | Client → server | Server → client | Device public-key ops |
|---|---|---|---|---|
| (b) Kept-alive HTTP/1.1 (or h2) on an open TLS session | **1** | ~300 B (request + 22 B record) | response | none |
| Full TLS 1.3 handshake + request | 3 (request rides with client Finished) | 273 + 374 = ~650 B | ~1.25 KiB + ticket | ECDHE keygen + ECDH + CertificateVerify verify + 1-2 chain signatures |
| (a) PSK resumption (`psk_dhe_ke`), no early data | 3 | 368 + 80 + request ≈ 750 B | ~274 B + ticket | ECDHE keygen + ECDH; no signature verifies |
| PSK resumption `psk_ke` (Mbed TLS only) | 3 | similar | similar | none (no forward secrecy) |
| TLS 1.3 0-RTT over TCP | **2** (request in first flight after TCP SYN/ACK) | 672 B incl. request | ~278 B + ticket | as (a) |
| QUIC 1-RTT | 2 | Initial padded to ≥1200 B (RFC 9000 §14.1) | server limited to 3× until address validated (§8.1) | as full |
| (c) QUIC 0-RTT | **1** | ≥1200 B | as resumption | as (a) |

**CPU cost.** The only published C6 numbers I found are CycloneCRYPTO 2.5.0 at 160 MHz ([Oryx benchmark](https://www.oryx-embedded.com/benchmark/espressif/crypto-esp32-c6.html)) [measured-other]:

| Operation | Software | With hardware |
|---|---|---|
| P-256 ECDH keygen | 70 ms | 80 ms |
| P-256 ECDH shared secret | 70 ms | 80 ms |
| P-256 ECDSA verify | 73 ms | 77 ms |
| X25519 keygen | 17 ms | n/a |
| X25519 shared secret | 16 ms | n/a |
| Ed25519 verify | 28 ms | n/a |
| RSA-2048 verify | 57 ms | 38 ms |
| SHA-256 | 1.7 MB/s | 12.2 MB/s |
| AES-128-GCM | ~0.9 MB/s | ~0.9 MB/s |

**So the C6 ECC accelerator does not speed up P-256 in that library.** The SHA accelerator helps a lot. wolfSSL's own C6 numbers also show no P-256 gain with hardware on (§4.4) [measured-other].

Handshake estimates from those numbers [inference]:

| Handshake | Estimate |
|---|---|
| Full, P-256, 2-certificate chain (keygen + ECDH + 3 verifies) | ~360 ms |
| Full, P-256, leaf signed directly by a pinned root | ~290 ms |
| Full, X25519 + Ed25519, direct root | ~90 ms |
| `psk_dhe_ke` resumption, P-256 | ~140 ms |
| `psk_dhe_ke` resumption, X25519 | ~33 ms |

RustCrypto on RV32 is likely slower than CycloneCRYPTO, but by how much is **unknown**. The only data point is the 9.1 s ESP32-S3 handshake with a P-384 chain in embedded-tls #194.

**Conclusion for this workload** [inference]:
- **Within a burst** (a few brews per minute), keep the TLS connection open: 1 RTT and no crypto.
  - Set the server's idle timeout above the burst spacing, for example 5-10 minutes. The device closes it after the burst.
  - nginx's default `keepalive_timeout` of 75 s would otherwise close it between brews.
- **After hours of idle,** a fresh connection is needed anyway: NAT, server and Wi-Fi power-save timeouts.
  - A rustls ticket saves the certificate verifies: about 150-220 ms of P-256 CPU, and about 1 KiB less downstream.
  - 0-RTT on top saves one RTT, a few ms on Wi-Fi to a LAN or regional server.
  - The radio stays associated in any case (you run Wi-Fi + BLE coex continuously), so the radio-energy difference is negligible.
- **0-RTT is the least valuable step here.** Resumption and the choice of curve (X25519/Ed25519 vs P-256) matter about 10× more.
- **QUIC 0-RTT** would save one more RTT over TLS 0-RTT. That is irrelevant at Wi-Fi LAN RTTs.

---

## 7. Q4: The HTTP layer on the device

### 7.1 Clients over a TLS stream

- **reqwless.**
  - 0.14.0 (2026-01-12) depends on embedded-tls **0.18**, which has the #215 bypass [src].
  - Main (last commit 2026-11-30) depends on embedded-tls 0.19.0 and an optional `mbedtls-rs` **0.1** [src].
  - Takes `embedded-nal-async` `TcpConnect` + `Dns`. TLS is built in, so adding rustls means wrapping your own stream.
  - It supports HTTP/1.1 request/response with keep-alive through `HttpResource` [doc/general knowledge].
  - Not usable with mbedtls-rs 0.4 until reqwless is updated.
- **edge-http 0.9.0** (2026-11-28).
  - Already in your tree. Has `io::client::Connection` over an `edge_nal::TcpConnect` [src `src/io/client.rs`].
  - Supports keep-alive (`ConnectionType`), chunked or Content-Length bodies, and WS upgrade.
  - No TLS inside. You wrap your TLS session as a type implementing `TcpConnect` (`Read + Write + TcpShutdown + Close`) [inference].
  - This is the least-new-dependency option, and it works with any TLS library above.
  - mbedtls-rs deliberately avoids depending on edge-nal [src `session/asynch.rs:453`].
- **Hand-rolled.** A POST with fixed headers plus parsing the status line and `Content-Length` (or `httparse`, already used by reqwless) is about 100 lines. For a single endpoint you control, this is reasonable [inference].
- **HTTP/2.**
  - `micro-h2` 0.2.0 ("minimal no_std, allocation-free HTTP/2 client", 835 downloads), `h2-proto`, `zerodds-http2`.
  - All are young and unaudited [crates.io API].
  - HTTP/2 brings no benefit for one sequential POST per connection, and HPACK state costs RAM. Skip it [inference].

### 7.2 Keep-alive vs HTTP/2

HTTP/1.1 keep-alive already gives one request per RTT on an open connection. HTTP/2 multiplexing only helps with concurrent requests, which you do not have.

### 7.3 What the backend should offer

- **TLS 1.3 only.** One suite: `TLS_AES_128_GCM_SHA256`, with AES and SHA-256 hardware on the C6.
- **One key-exchange group.** X25519 if the client is software (fastest); P-256 if you want a FIPS-ish curve or the C6 ECC hook. That hook does not appear to help (§6.4).
- **Certificate.**
  - Private CA: a root pinned in firmware, leaf signed directly by it (no intermediate). That saves about 400 B and one verify.
  - Ed25519 if your client is rustls with a custom verifier: 28 ms verify vs 73 ms. ECDSA P-256 if it is mbedtls-rs or embedded-tls's default.
  - Public CAs do not issue Ed25519 leaves, so a private CA serves the device-only endpoint. You can still front browsers with a public certificate on a different hostname [inference].
- **Record size cap.** Cap records at 4 KiB (`ssl_buffer_size 4k` in nginx, `max_fragment_size` in rustls server). That lets the device use a 4-5 KiB inbound buffer.
  - Mbed TLS's README notes MFL alone does not shrink its buffers [doc].
  - embedded-tls requires the whole record in its read buffer [doc].
- **Session tickets** on, lifetime of hours to days, with `max_early_data_size` of about 1 KiB when you reach stage 3.
- **Keep-alive idle timeout** of 5-10 min on the device endpoint.
- **ALPN** `http/1.1`. Add `h3` later if ever.
- **Idempotency-key dedup** and 425 handling (§6.3).

---

## 8. Q5: Alternatives with less machinery

- **TLS 1.3 with an external PSK only (no certificates).**
  - Supported today by mbedtls-rs (`Authentication::Psk`) [doc], embedded-tls (`with_psk`, `psk_dhe_ke`) [src] and GatoPSKTLS. Not by rustls 0.23 (#174, #3490).
  - Removes X.509 parsing and verification code and the certificate bytes. With `psk_dhe_ke` you keep forward secrecy at the cost of one ECDHE.
  - The server must support external PSKs. Most web servers do not. OpenSSL-based termination can do it with a callback, which in practice means a small custom TLS terminator [inference].
  - Good fit if you are willing to run that terminator. Maturity is fine on the client side with Mbed TLS.
- **Noise.**
  - `clatter` 2.3.0 builds no_std for riscv32imac [measured-me]. `snow` 0.10.3 builds no_std with explicit `use-*` features [measured-me].
  - Noise IK or XK over a TCP or UDP socket, with the server's static X25519 key baked into firmware, gives mutual authentication and encryption in one round trip, with no certificates and no 16 KiB records.
  - A 2026 write-up moved an ESP32 device from TLS to Noise and went from 23,632 B of TLS heap to 9,584 B total ([pinscope](https://pinscope.dev/guides/esp32-tls-memory)) [measured-other].
  - You own the framing, replay protection (Noise transport nonces handle in-session replay; cross-session replay is your job, which the idempotency key already covers) and the server.
  - Most code- and RAM-efficient option. Less standard.
- **OSCORE/EDHOC over CoAP.**
  - `lakers` 0.8.0 (EDHOC, RFC 9528) builds no_std [measured-me]. Pure-Rust OSCORE: `oscore` 0.1.2, `liboscore` 0.2.7 (C). `coapcore` (Ariel OS) combines CoAP + EDHOC + OSCORE.
  - Very small messages, built for exactly this "small authenticated push" problem. OSCORE has built-in replay windows.
  - The backend needs a CoAP/OSCORE server (aiocoap, Californium).
  - Lakers' last release was 2025-02; the ecosystem is thinner than TLS.
  - Good fit, but more backend work.
- **DTLS 1.3.**
  - `dimpl` 0.9.0 (DTLS 1.2/1.3, sans-IO) does not build no_std [measured-me]. krabitls has a `dtls` feature (hobby, unaudited) [doc]. mbedtls-rs has DTLS **1.2** only [doc].
  - Brings the same certificate and handshake costs as TLS, with UDP retransmission logic added.
  - No advantage over TLS-over-TCP here.
- **WireGuard-style tunnel.**
  - `wireguard-sans-io` 1.0.0 is no_std, zero-alloc and builds [measured-me]. It is single-author, released 2026-06.
  - A tunnel needs an inner IP stack or a second embassy-net interface. That is heavy for one POST.
  - Fit is poor unless the device needs to be reachable from a remote network.
- **Application-layer AEAD or signing over plain HTTP on the LAN.**
  - For example, an HMAC-SHA256 (C6 HMAC peripheral, or SHA accelerator plus software HMAC) or AES-GCM over `{seq, ts, body}`, with a per-device key provisioned once, posted over plain HTTP/1.1 with edge-http.
  - Near-zero code and RAM. The server checks the MAC plus a monotonically increasing seq, which gives replay protection for free.
  - The cost: no confidentiality unless you encrypt, no server authentication unless you MAC the response too, and a custom protocol.
  - Honest fit for "LAN only, owner controls both ends, data is coffee counts".

---

## 9. Q6: Recommendation, budgets, staging and risks

### 9.1 The practical path today

Use **HTTPS/1.1 over TLS 1.3 to an endpoint you control**. Two candidate stacks:

- **Preferred: rustls 0.23.x no_std + `UnbufferedClientConnection` + a 3-algorithm custom provider + edge-http client (or hand-rolled HTTP).**
  - It is the only stack that has resumption, 0-RTT and real chain verification today.
  - Measured heap is small enough for your 18 KiB headroom.
- **Fallback: mbedtls-rs 0.4 + mbedtls-rs-sys-esp,** with `ssl-in-content-len-4096`, `ssl-out-content-len-2048`, `hook-wall-clock` and a trimmed algorithm set.
  - Use it if rustls's flash cost (~200 KiB) does not fit, or if RustCrypto P-256 proves too slow.
  - You lose 0-RTT, and the heap peak is likely too big for 18 KiB without freeing RAM elsewhere [inference].
- **Not today: embedded-tls,** until a release containing commit 999157ae9 is out. Even then, it has no resumption or 0-RTT.

### 9.2 Rough budgets against your numbers

| Item | rustls (trimmed) | mbedtls-rs (4K/2K bufs) | embedded-tls (main, post-fix) |
|---|---|---|---|
| Flash | ~180-230 KiB incremental (258 KiB `.text` standalone, measured) | ~120-200 KiB [inference; ESP-IDF ≈155 KB] | ~90-100 KiB (99 KiB standalone, measured on 0.19) |
| Free flash after | ~160-210 KiB | ~190-270 KiB | ~290 KiB |
| Heap, idle between bursts | config + roots ~1.6 KiB, tickets ~0.3 KiB each (no connection) | ~0-2 KiB with no session | 0 |
| Heap/RAM during a connection | ~6 KiB heap + 4K in + 2K out buffers ≈ **12-13 KiB** | 6.5 KiB buffers + handshake state; plausibly **15-25 KiB** [inference] | 4-17 KiB buffers (static or heap) |
| Fits 18 KiB headroom? | yes, with ~5 KiB margin | marginal | yes with a 4 KiB server record cap |
| Stack during handshake | RustCrypto P-256 not measured; budget 8-16 KiB on the task stack [inference; krabitls P-256 ≈12 KiB] | Mbed TLS ECP: a few KiB | same as rustls |

Allocate TLS record buffers only while a connection is open, so idle heap returns to baseline. esp-alloc fragmentation over long uptimes is a real risk: the iroh C6 port hit OOMs from fragmentation [measured-other]. Prefer one 6 KiB allocation made once, or static buffers [inference].

### 9.3 Staging (so neither side needs rework later)

0. **Backend first.** Do all of these:
   - Device endpoint on its own hostname.
   - TLS 1.3 only, `TLS_AES_128_GCM_SHA256`, X25519 (or P-256).
   - Private root → leaf (Ed25519 or P-256), records capped at 4 KiB.
   - Tickets on with `max_early_data_size=0` for now; keep-alive 5-10 min.
   - POST requires `Idempotency-Key`, with a unique constraint and dedup returning the original response.
   - Body carries `seq` and `ts`.
   - Server returns 425 for `Early-Data: 1` requests without a key.
1. **Device: full handshake + keep-alive.** rustls unbuffered + edge-http (or hand-rolled) client. SNTP-backed `TimeProvider`.
   - Open on the first brew, keep open while events are queued or within N minutes, close after.
   - Run the handshake in its own embassy task. Verification is synchronous and will block that executor for the duration (embedded-tls #194 saw 6.8 s on an S3). Put latency-sensitive tasks on another executor or priority [inference].
2. **Resumption.** Implement a one-entry `ClientSessionStore` (critical-section mutex) in RAM. That removes the certificate verifies on reconnect after idle. Nothing changes on the server.
3. **0-RTT.**
   - Server: set `max_early_data_size≈1024` and enable early data in the terminator. Make sure it sets `Early-Data: 1` upstream, or that the TLS terminator is the app itself.
   - Device: send the POST through `may_encrypt_early_data()`. Handle rejection by resending after the handshake, which is safe because of the idempotency key.
4. **HTTP/3 (not now).** What has to change first is listed in §9.4. The backend's idempotency, record-size and certificate choices carry over unchanged. Add an `h3` ALPN and a QUIC listener (quinn or quic-go) alongside.

### 9.4 What would have to change for HTTP/3 + 0-RTT on this device

- **A QUIC stack.**
  - noq-proto or quinn-proto becomes no_std + alloc (noq's #851 "Instant type for targets without std" is the visible blocker), or embedded-quic or quon matures.
  - It must have 0-RTT plus X.509 or RPK, and be audited or at least widely used.
- **A QUIC-capable no_std TLS provider.**
  - `rustls-rustcrypto` with header protection implemented: upstream is `todo!()`, the n0 fork has it.
  - Or a custom provider using the C6 AES block for header protection.
- **Flash.**
  - noq's proto alone is about 240 KB of symbols, on top of rustls's about 140 KB. Expect 350-450 KiB incremental [inference from n0's breakdown].
  - With 390 KiB free that only works with a 4 MiB flash layout (bigger OTA slots) or after removing something.
- **Heap.** Plan for 25-35 KiB per connection with tiny windows. The noq C6 port held about 31 KiB [measured-other]; embedded-quic's defaults are about 19 KiB of buffers before TLS [doc]. You would need to find about 15-20 KiB more heap.
- **A no_std HTTP/3 client.** quon-h3 or similar, or hand-rolled: QPACK static table only, one request stream, plus the control stream.
- **Effort.** Weeks of integration work, for a saving of one Wi-Fi RTT over TLS 0-RTT [inference].

### 9.5 Biggest risks and unknowns

1. **RustCrypto P-256 speed on the C6.** If it is about 1 s per handshake, use X25519/Ed25519 or mbedtls-rs. Measure first (§10).
2. **Flash.** The rustls build may cost more than 200 KiB once integrated.
3. **rustls-rustcrypto maturity.** A pre-release with a "not for production" banner. A custom minimal provider over the same RustCrypto crates (p256, aes-gcm, sha2, hkdf) avoids most of the provider code but still depends on those crates' quality. As far as I could tell, no audit of `p256` itself exists [inference].
4. **Heap fragmentation** over long uptimes with transient TLS allocations.
5. **Executor blocking** during synchronous signature verification and ECDH.
6. **OpenSSL anti-replay interop.** OpenSSL 3.5.9 with default anti-replay refused rustls 0.23.48's PSK in my test; with `-no_anti_replay` it accepted it. Cause unknown. Verify against your actual terminator.
7. **mbedtls-rs certificate dates** are not checked unless `hook-wall-clock` is on (a default-off footgun).

---

## 10. Open questions and the small experiment that settles each

| Question | Experiment |
|---|---|
| RustCrypto P-256 keygen/ECDH/verify and X25519/Ed25519 time on the C6 at 160 MHz | On-device bench binary: `p256` 0.13 `EphemeralSecret::random` + `diffie_hellman` + `VerifyingKey::verify`; `x25519-dalek`; `ed25519-dalek` verify; time with `esp_hal::time::Instant`. Half a day. |
| Real incremental flash of rustls (trimmed) and of mbedtls-rs in *your* image | Add each behind a feature flag in a throwaway branch (not in this session), build, and diff `espflash` app size and `llvm-size`. |
| rustls heap peak and stack peak on RV32 (my 5.7 KiB is from a 64-bit host) | Run the Appendix A client on the device against your backend, logging `esp_alloc::HEAP.stats()` and the stack high-water mark before and after. |
| mbedtls-rs heap peak with 4K/2K buffers | Same experiment with mbedtls-rs; needs the on-the-fly C build (clang/cmake/ninja via nix). |
| Does the C6 ECC hook speed up Mbed TLS P-256 at all? | mbedtls-rs `crypto_self_test`/bench with and without `EspAccel::with_ecc`. Oryx says no for CycloneCRYPTO. |
| Why OpenSSL (anti-replay on) refused rustls PSK | Repeat with `SSL_trace`, or test against nginx with `ssl_early_data on` / a rustls server. Check ticket age and `max_early_data` handling. |
| Mbed TLS TLS 1.3 resumption without `MBEDTLS_HAVE_TIME` (ticket age = 0) | mbedtls-rs client `save()`/`connect_with_session()` against OpenSSL and nginx with and without `hook-wall-clock`. |
| Does your terminator accept 0-RTT and forward `Early-Data: 1`? | curl `--tls-earlydata` or `openssl s_client -early_data` against the staging backend; check headers in the app log. |
| When does noq-proto build without std? | Watch [n0-computer/noq#851](https://github.com/n0-computer/noq/pull/851) and quinn#579. Re-run the §5.1 compile check. |
| Is embedded-tls's next release safe? | Check that the release includes commit 999157ae9 and that the webpki verifier is used. |

---

## Appendix A: what I built and ran (all in `/private/tmp/claude-501/s/025378118325/scratchpad/h3-research`)

**Toolchain.** Rust 1.100.0 stable, target `riscv32imac-unknown-none-elf`. Release profile: `opt-level="s"`, `lto=true`, `codegen-units=1`, `panic="abort"`. Sizes from `llvm-size -A`. Per-crate attribution by summing `llvm-nm --size-sort` symbol sizes per crate prefix.

**`t-rustls/src/bin/client.rs`**
- rustls 0.23.48 + full `rustls_rustcrypto::provider()`, `UnbufferedClientConnection`, a bump allocator and dummy MMIO I/O.
- `.text` 515,830 B, `.rodata` 29,126 B.

**`t-rustls/src/bin/trim.rs`**
- Same, with a custom provider: P-256 kx via `p256` 0.13, ECDSA-P256-SHA256 verify, `TLS13_AES_128_GCM_SHA256` from rustls-rustcrypto.
- `.text` 257,992 B, `.rodata` 20,402 B.

**`t-etls/src/bin/client.rs`**
- embedded-tls 0.19.0 `rustpki` (P-256), async `TlsConnection` with 16,640 / 4,096 B buffers and a noop-waker poll loop.
- `.text` 98,982 B, `.rodata` 2,852 B.

**`t-*` compile checks.**
- Fail: quinn-proto, noq-proto, s2n-quic-transport, quiche, h3, dimpl.
- Build: s2n-quic-core, clatter, snow (with `use-*` features), lakers, wireguard-sans-io.

**`host-rustls`** (host, std only for sockets and the counting allocator)
- Same trimmed provider, unbuffered API, a 4 KiB inbound and 2 KiB outbound buffer, and `Resumption::in_memory_sessions(1)` with `enable_early_data`.
- Run against `openssl s_server -tls1_3 -groups P-256 -ciphersuites TLS_AES_128_GCM_SHA256 -early_data -num_tickets 1` with a P-256 root → intermediate → leaf chain.
- Results:
  - Full handshake: peak 5,722 B.
  - Resumed handshake: peak 4,437-4,443 B.
  - Config/provider/root: 1,634 B.
  - With `-no_anti_replay`: "Early data received" on the server for both resumed connections.

**Handshake bytes**
- A Python asyncio byte-counting proxy (`scratchpad/scripts/countproxy.py`) between `openssl s_client` and `s_server`.
- Message sizes from `s_client -msg`.

**Caveats**
- These are standalone images, not your firmware. Shared `core`/`alloc` code is counted in full.
- Host heap numbers are 64-bit.
