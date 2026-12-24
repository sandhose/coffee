# Security review

Reviewed at `4a611c83`, 2026-12-24, by reading the code. Nothing was run
against the board, the Worker or any network. Line numbers are those of that
commit. "Fixed" means a commit already below this document, "ready" one on a
side branch above it; [What changed](#what-changed) lists both. Work that landed
between the reviewed commit and this document was not reviewed.

## Do this first

**Rotate the OTA token.** Firmware was pushed to the board's public IPv6 address
over plain HTTP, so the token crossed the internet in clear. Whoever saw it can
install any firmware until it changes, and whoever captured the upload can also
read the image, which has the token compiled in as a fallback.

Setting the new token is itself a clear-text request, so send it through a
machine on the LAN:

```sh
ssh -L 8080:<board's LAN address>:80 <host on the LAN>
HOST=localhost:8080 ./config.sh set ota_token <new token>   # with the old OTA_TOKEN
HOST=localhost:8080 ./config.sh reboot
```

Then put the new token in `.envrc`, so that the next build bakes that one.
The device token was not in the exposed requests, but anyone who used the OTA
token to flash something could have read it from flash. Rotate it too if the
board shows a reboot or a build id nobody can explain.

## Who can reach what

| From | Reaches | Guard |
|---|---|---|
| Internet | Port 80 on the board's SLAAC address: `/metrics` | none |
| | `/update`, `/update/revert`, `/config`, `/reboot` | `OTA_TOKEN`, in clear |
| | Backend writes | `DEVICE_TOKEN`, TLS |
| | Backend reads | `READ_TOKEN`, TLS |
| | Dashboard | public and read-only |
| On the path to the board | the bearer token and the whole image | none |
| Coworking LAN | the same HTTP server over IPv4, mDNS | as from the internet; can also sniff or impersonate the board |
| Radio range | the setup hotspot, while Wi-Fi is down for five minutes | WPA2 passphrase |
| | the BLE dongle, and the NFC reader at a few centimetres | outside this review |
| In front of the machine | the panel, BOOT, USB | physical access |

What is worth protecting: control of the firmware, the Wi-Fi password, the
device token (it writes to the coffee log), and the board staying reachable,
because nobody is near it to recover it.

`READ_TOKEN` and `DEVICE_TOKEN` are separate. Neither the dashboard nor the
backend can reach the board; the board only makes outbound connections to them.

## Findings

### 1. Critical: the OTA token travels in clear and can be replayed

`ota.sh:79`, `config.sh`, `firmware/src/http/routes.rs:121`. The server speaks
plain HTTP, and the same static bearer token authorizes every request. Anyone
on the path (the coworking LAN, or any hop when the public address is used)
reads it once and has it for good.

*Fix.* Rotate it, and never use the public address again. Commit D (ready)
makes the board refuse such connections, so that this cannot happen by
accident; commit F (ready) makes the token insufficient to install firmware. On
the LAN the token stays readable. TLS on the board's server would fix that, but
the image has about 188 KB left in its slot until the board is repartitioned
(`docs/repartition.md`), and the board would need a certificate to manage.

### 2. Critical: the token is all it takes to run arbitrary firmware

`firmware/src/ota.rs:542`, `:686`. `apply` checks a magic number, the chip id
and the image's own trailing SHA-256. That detects corruption, not a hostile
image. With the token from finding 1, an attacker's firmware reads the Wi-Fi
password and device token from `nvs`, and can disable OTA so that only USB
recovers the board.

*Fix, ready as commit F:* images signed with ECDSA P-256. See
[Signed images](#signed-images).

### 3. High: anyone can reboot the board, and roll back an update

`firmware/src/http.rs:282`, `firmware/src/http/routes.rs:192`, `:256`, `:265`.
Two ways to hold a worker without a token:

- Send one header byte every nine seconds. The 10 s timeout is per read, so
  each byte renews it, and 2,048 header bytes last for hours.
- Send a large body with `GET /metrics`, an unknown path or an unauthorized
  `GET /config`. `edge-http` reads the body to its end before responding.

Three such connections occupy all workers, which already blocks `/update`. Five
more fill the acceptors, nothing stamps the watchdog, and after 90 s the board
resets. During a trial boot that reset rolls back a good image. It takes eight slow
connections from anywhere on the internet, and can be repeated forever.

*Fixed in commit A.* A connection must average 512 B/s after 15 s, which is
about a hundredth of what an upload does, and a body nobody asked for is
refused unread. A client without the token now holds a worker for under a
minute. Someone who keeps reconnecting can still slow the server down; only
commit D stops that from the internet.

### 4. High: the setup hotspot hands over the board

`firmware/src/net/ap.rs:166`, `:54`, `firmware/src/provisioning.rs:557`.

- The WPA2 passphrase is a constant in this repository, so seeing the panel is
  not needed to join.
- The hotspot starts after five minutes without Wi-Fi. Anyone who can jam or
  deauthenticate the network, or unplug the access point, can make it start.
- `/save` accepted every configuration key, listed on the form or not.

Someone outside the building with a laptop could thus set a new `ota_token`,
let the board rejoin and flash it; or set `push_url` and be sent the device
token.

*Fixed in commit B:* the form stores the Wi-Fi keys and the hostname only, plus
`ota_token` while the board has none. *Ready as commit E:* a passphrase drawn
at every boot and shown on the panel only. Until E, whoever joins can still move
the board to a network of their own, which takes it offline and is then in a
position to read any token sent to it.

### 5. High: `/config` could collect the device token

`firmware/src/http/settings.rs:146`. `push_url` could be set alone. The board
then sent the stored `push_token` to the new address, over plain HTTP if the
URL said so. The OTA token, which leaks more easily, was enough to get the
device token without flashing anything.

*Fixed in commit C:* a new `push_url` is refused unless `push_token` is in the
same request. `http://` stays allowed for a LAN backend.

### 6. Medium: `/metrics` tells the internet about the network and the room

`coffee-core/src/render.rs:655`, `:677`, `:1094`. Without a token it gives:

- the SSID and the access point's BSSID, which public databases turn into a
  street address;
- the board's MAC and all its addresses, the gateway and the DNS servers;
- the machine's serial number and the dongle's BLE address;
- each brew as it happens, uptime, reset reason, free heap and OTA state. That
  tells an attacker whether finding 3 worked and when a trial boot is running.

The brew times are public on the dashboard anyway; the network details are not.
The IPv6 address is derived from the MAC (EUI-64), so it stays the same
within a network and shows the vendor.

*Fix:* commit D. If a scraper needs the public address, scrape through the LAN
or a VPN.

### 7. Medium: the token can take the board off the network

`firmware/src/http/settings.rs:146`. `wifi_ssid`, `wifi_password` and
`ota_token` can be changed by whoever holds the token, and `/reboot` applies
them. That locks the owner out until someone uses the hotspot or USB. Commit F
does not help here. Commit D limits it to the LAN. Pusher traffic stays safe
even on a hostile network, because TLS verifies the Worker against pinned roots.

### 8. Low: flash is readable over USB

There is no secure boot and no flash encryption. Someone with a USB-C cable
reads the Wi-Fi password and both tokens, or flashes the board. Both features
burn eFuses, cannot be undone, and would end USB recovery as it works today.
Accepted: that person can also carry the board away.

### 9. Low: the clock is not authenticated

`firmware/src/clock.rs:197`. SNTP from the public pool sets the time used to
check certificate dates. A forged answer could make an expired certificate look
valid, but its key would still have to chain to a pinned root. The signed-image
check does not use the board's clock.

### 10. Low: backend and dashboard

- `backend/src/index.ts:442`: routes are looked up in plain objects, so a
  method named `constructor` finds an inherited function and gives a 500
  instead of a 405. `Object.hasOwn` would fix it.
- There is no rate limit. The tokens are 256 bits, so guessing is hopeless, and
  a 401 is sent before the body is read; what remains is request cost. A
  Cloudflare rate-limiting rule would cover it without code.
- The device token can insert invented brews within the validation limits and
  move cursors. It cannot delete or read.
- `dashboard/cloudflare.config.ts:14`: the dashboard has the same D1 binding as
  the backend. It only issues `SELECT`, by convention rather than by
  permission.
- `dashboard/src/server.ts:15`: there is no `Content-Security-Policy`.
- The public dashboard shows exact brew times, uptime and care history. That is
  the owner's decision. `/lab` is as public as the rest.

### 11. Low: local files

- `.envrc` and `.dev.vars` are readable by every local user. `chmod 600` them.
- `target/firmware-ota.bin` contains the OTA token. Do not share a built image.
- `firmware/src/nfc.rs:582` logs card UIDs. They only reach the serial port; a
  log ring served over HTTP must leave them out.

## What holds

- Token comparison is constant-time over the contents on the board
  (`coffee_core::request::bearer_matches`), and over SHA-256 digests on the
  backend. Only the board's token length can leak.
- Without a token configured, the guarded routes answer 404.
- Upload length is checked against the slot before a byte is read, and
  `/config` bodies are limited to 512 B and validated whole before any write.
- `/config` never returns a secret's value.
- A web page cannot forge a guarded request, because the token is in a header
  that a browser will not add.
- Every value in the backend's and the dashboard's SQL is bound. No injection
  was found.
- The pusher verifies host name and chain against pinned roots.
- CI actions are pinned by hash, and deployment needs the production
  environment.
- **Secrets in history:** the current values of the OTA token, both backend
  tokens and the UniFi key appear in no commit on any local or remote branch.
  `.envrc` and both `.dev.vars` are ignored. Values used in the past could only
  be searched for by shape; that found test tokens only. `dashboard/seed/prod.sql`
  is in local jj history only, not in a branch.

## What changed

In the firmware as of this document. None changes how the board is flashed.

| | Change | Commit |
|---|---|---|
| A | `uwrxqtmr` | Cut off HTTP clients that send too slowly or send unwanted bodies |
| B | `nxlvwzok` | Keep the setup form away from the OTA token and the push keys |
| C | `xsmnvpwx` | Refuse a new `push_url` that comes without a `push_token` |

Built on a side branch on top of this document, in this order, each needing the
owner's decision:

| | Change | Commit | What it costs |
|---|---|---|---|
| D | `npllmppn` | Serve HTTP to the local network only | Flashing and scraping over the public address stop working; the SSH hop is the only way in from elsewhere |
| E | `zxyryrvu` | Draw the setup hotspot's passphrase at every boot | With a broken panel, provisioning needs USB |
| F | `tkylptrm` | Accept only signed images on builds that carry a public key | Nothing until a key is used; from then on, losing the key means USB |

Recommended: rotate the token, flash A to C, then merge D after checking where
Prometheus scrapes from, then F. Install D while the SSH hop is known to work:
if the hop's address is not a private one or in the board's own prefix, the
board will refuse it, and only another machine on the LAN can undo that.

## LAN-only

Commit D accepts RFC 1918, 100.64.0.0/10, link-local, loopback and unique local
sources, and whatever is in the board's own IPv4 or IPv6 prefix. Everything else
is reset on accept, before a worker or a header is involved.

Dropping only the token routes for foreign sources was considered. The token
would still have crossed the internet by the time the board refused it, and
findings 3 and 6 would remain.

The source address decides, not the destination, so this relies on the router
dropping packets from outside that claim an inside address. TCP needs the
replies to come back, which makes a forged source useless for a request.

## Signed images

`OTA.md`, "Signed images", has the format and the steps. The choices:

- **P-256 rather than Ed25519.** The verifier and the ECC accelerator are
  already used by TLS. The check costs about 700 B of flash without a key and
  3 KB with one. Ed25519 would add a second curve to an image with 188 KB left.
- **In a header rather than in the image.** The board can refuse before it
  erases anything, the flash layout stays the same, and firmware without the
  check ignores the header, so the first signed upload works.
- **Replays.** A captured upload could be used to go back to an older, weaker
  build. The signature carries its time, and the board refuses one older than
  the build it runs.
- **Lockout.** An image with an unusable key would be the last one the board
  ever accepts. A malformed key fails the build, and a trial boot has to verify
  a proof made with the signing key before it is confirmed.
- **Left open.** `/update/revert` needs the token only and boots the other
  slot. After the first signed update that slot still holds an image that
  enforces nothing; after the second, both enforce.

## Not verified

None of this ran on the board. Before relying on it, with someone near the
machine or on a bench board: a full upload through commit A, the setup form
from a phone, an upload through the SSH hop with D, and for F one signed upload,
one unsigned upload that must be refused with 403, and a second signed upload.
