# M2 · Embedded dashboard lab

Use a disposable copy and private state directory. This opt-in build runs the Leptos UI, HTTP API and WebSocket service from one executable. The only persistent writes during use are to its own manager state. It cannot send game commands. The [static sample](crates/web/README.md) remains available separately.

## Dashboard languages

Choose **English**, **Русский** or **简体中文** in the header before signing in, or in the footer of the dashboard. The same built-in choices are available to VPN viewers. A browser remembers the selection for each dashboard origin. HTTP and HTTPS addresses have separate preferences. If browser storage is disabled, the selection works for the current page.

The embedded dashboard uses the English interface text as keys in [dashboard.tsv](crates/web/locales/dashboard.tsv). The next two columns are Russian and Simplified Chinese. Keep the tabs and any spaces inside labels. Messages containing variables use the checked `localized!` format strings in the views. Server-specific dictionaries uploaded in Maintenance continue to customize navigation labels.

[game.tsv](crates/web/locales/game.tsv) covers common game labels. The new-server wizard also reads scenario names and descriptions from the selected installation and mod pack, including archives. Missing scenario fields fall back to English, then to the scenario ID or a generic description. Unrecognized game identifiers, third-party content, server and player names, and file names keep their original values. Switching languages requires no change to the game or its mods.

## Deleting saves and backups

In **Saves & Backups**, choose a category, then check individual files or select the visible results of a search. Changing the filter or category clears the selection. Select up to 150 at once. To delete a single file, open its details. Review the server, category and filenames before confirming permanent deletion. There is no recycle bin. A storage error can interrupt a batch, so check the refreshed list before retrying.

Only administrators and owners on a managed host can delete archives. Backups may be removed while the game runs. Use **Save & stop** before removing saves or autosaves. Switch to another world first if you need to remove the current save. Files replaced since the listing require a fresh selection.

## Joining a hosted game

On an activated host, select the server and open **Overview**. The **Server address · UDP** panel above the metrics shows the selected game's IP and port to viewers and administrators. Use **Copy IP** and paste it into Factorio under **Multiplayer → Connect to address**. Rehearsals and preview catalogs omit this panel.

**Copy invitation** includes the game address, server name, Factorio version, available network and mod count, and a viewer link when HTTP sharing is enabled for this server. Share the game password separately. On HTTP the buttons try copying the selected text directly. If the browser refuses, select and copy the text displayed under the button.

See [Create a server](WORLDS.md#create-a-server) to select installed mods and DLC for a new game.

## Build and start

From `rust/` with the pinned toolchain, build the browser assets before the manager. Rebuild both after changing web sources.

```sh
rustup target add wasm32-unknown-unknown
cargo install wasm-bindgen-cli --version 0.2.131 --locked
python crates/web/bundle.py
cargo build --locked --features dashboard --bins --examples
target/debug/refactored dashboard init target/preview
target/debug/refactored dashboard serve target/preview 0
```

On Windows use `target\debug\refactored.exe`. Port 0 chooses a free local port. Open the printed loopback URL. The root, `/play` and `/servers` load the same dashboard. Use the setup key printed once by init to register an owner locally. Sign in, open **Users & access**, and test viewer access from a separate browser profile. Stop with Ctrl+C.

Use a directory accessible only to the operator, including on Windows where the child directory inherits its parent's ACL. Protect the contents together. The SQLite database holds server summaries, account hashes, policies, request verifiers and an audit table. The separate `manager.key` protects enrollment secrets and request codes. Losing the key makes the state unusable. Keep the key, setup output, session cookies and authenticators out of logs and source control. Never point this build at the live installation.

## Import a copy

Instead of init, use a new destination and a [verified M1 lab](README.md). A synthetic two-server example follows.

```sh
python tests/fixtures.py target/sample-source
target/debug/refactored import --source target/sample-source --destination target/sample-lab
target/debug/refactored dashboard import target/sample-lab target/sample-state
target/debug/refactored dashboard serve target/sample-state 0
```

Open the viewer and switch servers to compare A.zip and B.zip. The second server includes the synthetic example mod. The test account named `owner` has the fixture's **admin** role and [fixture password](tests/fixtures.py). Keep these public test credentials on loopback.

The importer reads proposed memberships, preserves supported password hashes and assigns fresh instance IDs in catalog order. Existing roles remain server-scoped. Ambiguous account names fail import. Setup is disabled on imports. Every imported server starts local-only. The lab cannot establish a trusted live adapter from copied Go settings, so an administrator must explicitly review and enable sharing. This preview does not activate production memberships or import Go sessions.

To include a prototype count, first run M1 discovery against `LAB/ready/snapshot` for each trusted copy. Supply `--cache DIRECTORY` after the dashboard import destination. Only a ready index matching the snapshot location, server, version, executable, game files, active mods and startup settings supplies the count. Missing or obsolete data stays unavailable. Add `--icons` after the cache path to prepare [private, loopback-only thumbnails](TELEMETRY.md#private-icons). The dashboard importer never launches discovery. Refresh reloads manager state. To change the catalog, import into a new state directory.

## Accounts and recovery

- Viewer sessions can read summary fields, mod versions and archive metadata. An optional shared viewer password gates the guest entrance. Named accounts use a separate password. New passwords need at least eight characters.
- Owner and admin accounts can manage users. Only owners can grant or modify owner accounts. Temporary credentials need replacement before sign-in. When 2FA is enabled, enroll using the displayed Base32 key in a six-digit, 30-second authenticator. Complete enrollment within five minutes. An accepted time step cannot be replayed.
- Guests can request a new admin account. Give the single-display six-digit code privately to an administrator. Use **Refresh users and requests**, verify the code, confirm identity and reauthenticate to approve. Three failed checks or 15 minutes end the request. Approval leaves the guest session read-only. Sign in again using the requested account. Status lookup is bound to the original session.
- Cookies expire after one hour. Server-side sessions are held in memory and bound to a specific server and peer. Role changes, bans, password resets, policy changes and restarts invalidate affected access. Review the local SQLite audit table for outcomes.
- Each successful account sign-in or viewer entry creates a fresh public `session_id`, independent of the authentication cookie. Snapshots and WebSocket events carry this identifier so tabs can detect session replacement, even between two guests. It grants no access. A mismatch clears the previous panels and drafts before the dashboard loads the replacement session. A denied status lookup also clears the private request code.
- For local recovery stop the manager. Run `refactored dashboard recover STATE` with one JSON object on standard input from a protected source. Supply `operator`, `instance` (the opaque ID from init or import), `username`, `password` and `confirm`. Recovery replaces or creates that owner, resets that account's authenticator, clears requests and forces private access on that server. The server-wide 2FA requirement remains in effect.

## VPN lab

By default only loopback listens. Both `dashboard serve` and `dashboard host` accept the following optional listeners after all other flags, including `--autostart`. Use the server PC's actual Radmin VPN IPv4 address in place of the documentation address below.

| Desired access | Arguments to append |
| --- | --- |
| Trusted VPN with HTTP viewing and admin sign-in, no certificate | `--trusted-vpn-http 192.0.2.1:18477` |
| Trusted VPN with optional HTTPS as well | `--https 192.0.2.1:18476 cert.pem key.pem --trusted-vpn-http 192.0.2.1:18477` |
| Certificate-free viewers and HTTPS administrators | `--https 192.0.2.1:18476 cert.pem key.pem --viewer-http 192.0.2.1:18477` |
| Certificate-free viewers with local administration only | `--viewer-http 192.0.2.1:18477` |
| HTTPS only | `--https 192.0.2.1:18476 cert.pem key.pem` |

Choose one HTTP flag. If using HTTPS as well, use the same VPN IP and a different port. HTTPS clients need a trusted certificate with the VPN IP in its subject alternative names. Keep private keys outside dashboard state. Distribute only public trust material through a verified channel and renew before expiry. The host binds every listener before game autostart. Restrict inbound TCP to this program, VPN adapter, local address, ports and intended peers in the firewall. Reverse proxies and forwarded identity headers are unsupported.

The wizard discovers settings automatically when you select a pack, confirm a mod or DLC selection or apply startup settings. If the game files change underneath a Freeplay draft, the wizard can refresh stale settings without submitting creation again. Check the result before creating. The animated bar shows the current stage and elapsed time. If you change packs during a check, the wizard waits for the server and checks only your latest selection. **Next** becomes available once the settings load. If a check fails, **Retry discovery** keeps your applied settings. **Retry without startup overrides** removes those edits from the draft.

In **Create server → Server**, select a memory preset or type a whole number of MiB. On 64-bit Windows, **Max** is the default. The manager uses the host’s usable physical RAM, leaving 2 GiB for other applications (half the RAM on hosts below 4 GiB). Limits range from 512 MiB to the lower of that budget and 1 TiB. The manager checks again before creation and treats zero from older clients as Max. Each cap applies to one Factorio process. It does not reserve memory or account for other running servers. Existing server settings remain unchanged. On hosts without cap support only unlimited mode is available.

The mod planner rechecks its inventory when you request a plan after changes to installed mods, DLC or portal downloads. The wizard lists all staged versions, but a map job uses only the exact portal versions selected. Downloading another version leaves your preview valid. Changing or removing a selected archive requires a new check and preview.

In **Map**, drag a slider or edit the number beside it on the Resources, Terrain, Enemies and Advanced tabs. Resource controls, terrain and starting area accept decimals. Rule fields use whole numbers in the displayed units. Correct any highlighted value before previewing or creating the map. Untouched controls keep their full preset values. Switching to a scenario clears unfinished Freeplay number edits so they cannot block scenario verification.

The manager verifies the executable and installed mods against the host receipt when opening a host. A background worker then checks the game data for the primary host and registered children, one host at a time. Different mod selections reuse verified installation files. Each host keeps authenticated file fingerprints in `.file-checks-v1`. A cold walk checks directory entries, file identity, size and operating system change time before reusing a digest. Missing, invalid or unsupported records fall back to reading file contents. The manager also caches parsed mod archive metadata in memory. A first scan, loading a new pack in Factorio and verifying final copies can still take time.

**Skip spawn preview** avoids Freeplay image generation and seed preloading. It leaves discovery and validation enabled. Use **Enable spawn preview** to see the map again. See [world management](WORLDS.md) for server deletion and backup retention.

Each instance keeps up to eight discovery catalogs and sixteen spawn images in its private `.map-cache-v1` folder. Each slot is limited to 8 MiB. The cache survives a manager restart, which rechecks source files before reuse. On Windows the manager watches the verified directories for changes. On Unix it compares file identities and change times. A new build, changed game files, different mod selection or startup settings require a fresh catalog. A different seed or terrain setting requires a matching image. Rule changes such as pollution, research cost, evolution or peaceful mode reuse the image, but the server still validates the full draft and issues a fresh creation token. The first check of a large installation can still take several minutes.

Use **Next seed** under the preview to advance by two, the step used by [Factorio’s native preview range](https://wiki.factorio.com/Command_line_parameters). **Randomize** still picks an independent random seed. **Recent seeds** recalls up to twelve successful seeds in this editor while keeping your current terrain settings. If auto-update is off, refresh manually after selecting a seed.

Each host starts a dedicated preview worker on demand. For Freeplay, one isolated Factorio process loads the selected mods and renders the requested seed and up to three more. The first validated image can appear while Factorio finishes the batch. Only the next three images stay in memory (up to 2 MiB each) until requested or replaced. The worker stays available between batches. Factorio exits after each range because its offline command takes fixed settings at launch. Exchange strings and seeds near the numeric limit use single renders. Scripted scenarios still use conversion.

Changing terrain while a preview runs cancels that editor’s previous offline render, even if the seed stays the same. Temporarily clearing a gameplay rule blocks creation but lets the terrain render finish. The manager checks the session, request ID and host revision. If a cancellation reaches the host first, it skips the matching preview when it arrives. For a running preview, the manager waits for the process to exit before releasing its files. It can then reuse the working mods after verification. The live game, world creation, discovery and scenario conversion are outside this cancellation path.

For a new seed or changed terrain, the manager can reuse one private copy of the mod packages from the last successful discovery or spawn preview. This working directory (`.preview-mods-v1`) takes up to another copy of the pack on the host drive. Before each reuse, the manager restores the selected mod list and startup settings, verifies the full contents, and rebuilds a damaged copy. Changing the selection or restarting the manager requires a fresh working copy. Each engine launch starts with fresh configuration, logs and output files. Saves, failed jobs and exchange export helpers never enter the reusable directory.

A custom or vanilla selection uses one separate source directory per host (`.selected-mods-v1`). Allow space for up to two retained copies of a custom pack, plus active job files. A missing or damaged selection is rebuilt from the original inputs before the next job needing it. The host checks the rebuilt contents against the discovered fingerprint.

At startup the manager retires interrupted copies only when their authenticated markers and physical directory identities match. Unrecognized folders disable retention in the affected slot. Generation can still use a fresh job directory. Older system temporary folders named `refactored-pack-*` lack ownership records and are never automatically deleted.

Map generation uses two reserved job folders per host, `.map-job-v1` and `.map-job-v1-spare`. Startup checks their ownership and the generator process records before cleanup. If the old generator is still running, the manager allows it up to four minutes to finish in the background and can use the spare folder for new work. Unconfirmed process records or unverifiable folders require inspection. If both folders are occupied, the dashboard reports a conflict until a folder becomes available. Older unmarked `.map-job-*` directories are left alone.

The cache contains encrypted results. Corrupt or missing entries are rebuilt. Preview tokens, converted scenario saves and the active draft stay in memory or temporary storage. Cached images get fresh session-bound tokens, and creating a world still requires a native Factorio job or its verified scenario save. The manager rechecks source content before publication. To clear the persistent cache, remove the instance’s `.map-cache-v1` directory while the manager is stopped.

Host sharing permits signed-in owners and admins of that instance to control the game and manage worlds. Viewers remain read-only. Sharing policy changes still require loopback. New child servers start stopped and private. If you create one over the VPN, the dashboard confirms creation. On the server PC, open the local dashboard, select the new server, sign in as its owner and enable sharing under **Users & access** before connecting remotely. The preview service never controls games.

1. As a local admin, inspect the interface in the header. This monitor only changes the local display. An up adapter alone cannot establish peer reachability or group membership.
2. Using the printed loopback address, open **Users & access** on the intended server. Choose **VPN viewer · HTTP without certificates** for read-only HTTP or **Trusted VPN · HTTP viewer and admin sign-in** for HTTP administration. Trusted VPN requires the corresponding startup flag and a separate risk confirmation. Existing policies never opt in automatically. Select the matching VPN adapter, enter the narrowest approved peer CIDR (e.g. `192.0.2.2/32` for one peer), confirm and re-enter the admin password. This ends sessions on this server. If a viewer password is required, use HTTPS sharing instead. Removing a viewer password requires explicit confirmation.
3. From the intended peer, verify the shared server appears and the unshared server stays hidden. Repeat from outside the range. Switch back to local-only and confirm the open peer view closes. This test requires a real peer for provider qualification. The Linux CI test uses a disposable virtual network.
4. This tool does not change provider connections, firewall rules, routes or the Factorio bind address.

After signing back in locally, use **Copy viewer link** under **Users & access**. Friends join the VPN and open the link directly. The viewer at `/play` stays read-only and ignores cookies, including when the same browser has an active admin session. Anyone admitted to this range can read the dashboard, including player positions and save listings.

Keep the `#server/<id>` part of a shared link. Switching servers in the same tab clears the previous controls and ends the previous dashboard session. If a link points to a server you can no longer access, the dashboard shows **Server unavailable**. Choose another server in the picker to continue.

**Trusted VPN risk.** HTTP has no browser-to-server encryption or server authentication. Admin credentials, authenticator enrollment and session cookies depend on the VPN and its endpoints for protection. Use this mode only with trusted peers, unique admin passwords and an independently verified server address. Choose HTTPS when that trust cannot be established.

Use **Copy HTTP admin link** or **Admin sign in (HTTP)** to open `/admin` on the same VPN port. Only an existing owner or administrator can sign in. Temporary-password changes and two-factor requirements still apply. If HTTPS is configured, **Admin sign in (HTTPS)** remains available with a separate secure session. Never proceed through certificate warnings.

To revoke HTTP administration, select **VPN viewer** locally and save. This clears active sessions and stops the admin stream. Open viewers update the sign-in links automatically. **Refresh** also checks the current sharing policy. Select **Local only** to close remote access entirely. Restarting without `--trusted-vpn-http` removes the HTTP admin routes.

## Optional status input

Append `--feed DIRECTORY` before any listener flags. Use a separate directory with a trusted writer and read-only dashboard access. Publish complete JSON snapshots atomically as `INSTANCE.json`, at most 8192 bytes each. Substitute the generated instance ID and current Unix observation time.

```json
{"schema":1,"instance":"INSTANCE","source":"go-preview","generation":1,"sequence":1,"observed_at":1700000000,"state":"running","players":2,"ups":60,"cpu_percent":12,"memory_mib":1024}
```

Increment the sequence for each reading and the generation on producer restart. States are running, stopped, starting, stopping and unknown. The four metrics are optional. A new full frame can bridge a source sequence gap. The client fetches a full HTTP snapshot after a broken stream or missing WebSocket sequence. After six seconds without a fresh source reading the dashboard labels the reading stale. Without a producer, process state remains unknown. There is no bundled Go status publisher. The separate [M6 telemetry lab](TELEMETRY.md) provides opt-in game reports and SQLite history through the same authorized dashboard sessions. The isolated UI never fills missing reports with sample statistics.

## Verify and roll back

```sh
cargo fmt --all -- --check
cargo clippy --locked --features dashboard --all-targets -- -D warnings
cargo test --locked --features dashboard
python -m pip install playwright==1.60.0 requests
python -m playwright install chromium webkit
cargo build --features dashboard --locked --bins --examples
cargo build --locked -p server-runtime --features lab --bin lab-engine --example runtime_lab
python tests/dashboard.py
```

The integration suite needs the debug binaries and examples built above. It covers WebSocket fallback with an active form, policy changes during sign-in, a five-second refresh retry and cancellation on server switch. Archive tests cover the default `fsm_data_dir/backups/<server-id>` location and ordering by full modification time, then filename ascending. Earlier state directories retain their imported summaries. Import the lab into a new directory to rebuild them.

[Linux CI](../.github/workflows/rust-web.yml) separately runs the HTTPS admission test in its own namespace. To roll back, stop the preview and retain or discard its private state under the operator's retention policy. No Go database, save or service changes need reversal.

## Hosted monitoring and acceptance

Hosted games use the same production history collector as runtime bindings. Rates appear after two comparable statistics readings for that server and launch. Each new process starts a separate series. A heartbeat written by the previous game during shutdown cannot supply player positions or counters for the new game.

Process readings expire six seconds after sampling, including network delay. If running status also expires, the browser shows **Stale** until it receives a fresh update.

An active host polls each supervised game once every two seconds, independently of connected browsers. Overview reports resident memory, the configured cap, uptime and game CPU as a share of available logical CPUs. CPU requires two samples. The player count comes from the authenticated loopback RCON query. UPS is an estimate from consecutive fresh game tick readings and requires the [optional exporter](TELEMETRY.md). Saved terrain alone cannot provide UPS. Process readings and telemetry expire independently. Preview and rehearsal servers never supply an invented public game address.

For the opt-in M9 rehearsal, build the dashboard and lab engine as for the browser suite. From `rust/`, run `python tests/m9_game.py --trust-game PATH_TO_HEADLESS_COPY` with a disposable, trusted Factorio 2.1.28 headless installation. The test copies game data, adds a synthetic startup setting, checks an exchange-string round trip, converts PvP and starts, measures, saves and stops a loopback-only multiplayer server. It does not connect an external player. The scripted tests in `tests/dashboard_content.py` cover desktop Chromium, phone-sized WebKit, manifests, staged updates and telemetry expiry without a Portal account.
