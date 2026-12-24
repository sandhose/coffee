# Memory

Where the board's RAM goes, what uses it at its peak, and what is left. Sizes come from the release image of 2026-12-24 (`scripts/memory-report.py` prints them again). Figures marked *board* were measured on it; those marked *derived* follow from a board figure and a change made since.

## Map

The linker gets 452,112 B of the 512 KiB, from `0x40800000` to `0x4086E610`. The 64 KiB above belong to the second-stage bootloader until the app runs and are the reclaimed heap region afterwards.

| Part | Bytes | Notes |
|---|---|---|
| Code in RAM | 83,036 | 76,344 of it the Wi-Fi driver's |
| `.data` | 24,308 | also stored in the image |
| `.bss`, heap region | 135,168 | 132 KiB, `bsp::init` |
| `.bss`, the rest | 154,440 | about 135,000 the firmware's, 15,000 to 24,000 the radio blobs' |
| Main stack | 55,152 | what is left; 6,000 over the floor (`sim` build: 5,032) |
| Reclaimed heap region | 65,536 | outside the linker's RAM |

The stack is the remainder, so every static byte comes out of it, and so does the heap's second region. The heap is 196 KiB in all, and esp-alloc fills the reclaimed region first.

## Largest statics

| Static | Bytes |
|---|---|
| HTTP server's TCP buffers, 8 sockets of 1 KiB + 2 KiB | 24,585 |
| `history::DETAIL` | 18,448 |
| `scratch::SCRATCH`, lent to `/metrics` and the pusher | 16,912 |
| `http::server::serve`'s future | 8,888 |
| SPI2 transmit DMA buffer | 8,192 |
| Station network stack's sockets and tables | 8,016 |
| HTTP server's request heads, 3 of 2 KiB | 6,145 |
| Setup network stack's sockets and tables | 5,976 |
| `ota::ENGINE`, one flash sector and its state | 4,116 |
| BLE host's packet pool (in `.data`) | 4,036 |
| Station mDNS socket and packets | 6,224 |

## Task futures

Each is a static the size of the largest state its task can be in.

| Task | Bytes |
|---|---|
| `http::server::serve` | 8,888 |
| `display::run` | 2,688 |
| `nfc::run` | 2,480 |
| `history::run` | 2,448 |
| `ble::app::run` | 2,296 |
| `main` | 1,528 |
| `mdns::respond` | 1,304 |
| `push::run` | 1,304 |
| `ble::host_runner` | 1,224 |
| `provisioning::lease` | 848 |
| `clock::sync` | 720 |
| `net::connection_task` | 528 |
| `provisioning::hijack_dns` | 424 |
| `led::led_task` | 376 |
| the other nine | under 200 each |

`provisioning::serve` and `mdns::respond_setup` keep about 140 B each here and put the rest on the heap when the hotspot comes up.

## Stack

The executor and every task on it, the idle loop and interrupt handlers share the main stack. The Wi-Fi and BLE controller threads have stacks of their own on the heap (6 to 6.5 KiB and 4 KiB).

### Deepest chains

Read from the disassembly, following direct calls only. Dynamic calls inside rustls were joined by hand. A task's frame is on the stack only while it is polled, so chains do not add up.

| Chain | Bytes |
|---|---|
| TLS handshake whose certificate chain has an RSA-4096 signature | about 25,500 |
| The same with the chain the backend serves today (P-256, P-384) | about 18,500 |
| HTTP request that reaches flash (`/update`, `/config`) | 18,416 |
| `main` during boot, reading flash | 15,536 |
| Setup form writing to flash | 12,368 |
| Pusher reading a ring | 10,416 |
| History writing a record | 9,232 |
| Network stack answering a packet | 7,952 |
| Card reader | 7,440 |
| Display | 6,624 |

The RSA chain is `push::run` 4,240, `process_tls_records` 752, the handshake state 560, `verify_server_cert` 2,048, `build_chain_inner` 1,904 twice, then 13,840 in the software modular exponentiation. The accelerator takes RSA keys of 2,048 and 3,072 bits only.

The largest single frames are the HTTP server's poll (11,696) and `main` (10,576). `esp-storage` has a 4,192-byte sector buffer in its read and write functions, which is why every flash path is at least that deep.

### The floor

`firmware/build.rs` fails the link under 48 KiB. That was chosen as four times `main`'s frame. Against the chains above it is nearly twice the deepest one, which leaves about 23 KiB for interrupts, which nest by priority, and for indirect calls the reading missed. An 18.6 KiB stack is known to overflow (*board*).

It may be more than needed, but no measurement supports lowering it yet. `stack_min` below is that measurement: once it has covered an OTA update, a full TLS handshake, a brew and a Wi-Fi reconnect, the floor can follow it.

## Heap

| User | Bytes | When |
|---|---|---|
| `Gray4Frame`, `BwFrame`, brewing stage | 60 KiB | always, one allocation each at task start |
| Radio: Wi-Fi and BLE buffers, queues and thread stacks | about 72 KiB (*board*, the rest of what is in use) | always; receive buffers vary with traffic |
| TLS configuration, roots and session ticket | 4 to 5 KiB | from the first connection on |
| TLS connection | 12.6 KiB (*board*) at the peak of a full handshake, 9 KiB resumed | while pushing |
| RSA verification | 1.5 to 2.5 KiB | within a handshake |
| Setup hotspot: buffers and two futures | 39 KiB | from the access point coming up until the reboot |
| NFC reports | short `Vec`s | while a card is read |

The TCP, TLS record and request buffers of a push are not here: they are carved from `SCRATCH`.

| Situation | Free |
|---|---|
| Idle | 62 to 65 KiB (*derived*; 26 to 29 KiB on the board with a 160 KiB heap) |
| Lowest during a TLS handshake | 49 to 50 KiB (*derived*; 13 to 14 KiB on the board) |
| Setup hotspot up | 23 to 26 KiB (*derived*), less what the driver takes for access-point mode, which has not been measured |

The hotspot is what limits a new permanent allocation. 8 KiB more is safe; more than that should wait for a `heap_min` read from a board in setup mode.

The setup buffers are separate allocations, the largest 12.3 KiB, so they need no large free block. A new buffer of several KiB should be allocated once at boot, before the heap fragments, or be able to fail.

### When an allocation fails

- In Rust code, it panics. The panic handler logs a backtrace and spins with interrupts off until the watchdog resets the board, within 8 s.
- In the Wi-Fi and BLE blobs, `malloc` returns null and the driver drops the packet.
- In `memory::claim`, it is logged and retried every 5 s. The setup hotspot's tasks use it.

A TLS request cannot be failed instead: rustls allocates through `Vec`, `Box` and `Arc`, which have no error path, and panics do not unwind here. What there is instead is `TlsConnector::ready`, which starts no connection under 18 KiB free (`HEAP_FLOOR`). A global allocator that keeps a reserve and gives it up on the first failure would let the connection be closed in order; with 49 KiB left at the lowest point it is not worth its complexity.

## Low-water marks

`firmware/src/memory.rs` paints the unused stack at the top of `main` and tracks the lowest free heap at every allocation, both since boot.

- Every heartbeat carries `heap`, `heap_min` and `stack_min`. The backend keeps the last ones in `contacts`.
- The log has the same figures with each heartbeat, and a `boot:` line once `main` has started everything, which shows how deep the boot went.
- `/metrics` has the lowest free heap during TLS connections only (`jura_push_tls_heap_free_min_bytes`).

`stack_min` counts the untouched bytes at the bottom, so a frame that reserves space without writing to it can hide a little depth.

## Possible savings

None is needed now.

| Change | Saves | Costs |
|---|---|---|
| `HTTP_SOCKETS` 8 to 6 | 6 KiB static and part of the server's future and frame | two fewer connections in the accept backlog |
| SPI2 DMA buffer 8 to 4 KiB | 4 KiB static | more, shorter transfers per frame |
| BLE packet pool, `TROUBLE_HOST_DEFAULT_PACKET_POOL_SIZE` | up to 3 KiB of `.data`, so also of the image | needs a test against the machine |
| Setup network stack built when the hotspot starts | 6 KiB static | restructuring `net::start` |
| `ota::ENGINE` on the heap | 4 KiB static | an update could be refused for lack of memory, and an update is how such a board gets fixed |
