# M4 · Backups, recovery and world management

## Hosted dashboard

In a staged Windows **dashboard host**, sign in as an owner or administrator using loopback or the [configured VPN HTTPS listener](DASHBOARD.md#vpn-lab). Viewer sessions and the read-only dashboard service cannot submit game jobs.

### Create a map

1. Open **Saves & Backups → + New map**. The host discovers the installed planets and their available controls in a temporary working directory.
2. By default Factorio renders a 512 x 512 spawn preview before naming. The ring marks the map origin. Scripted spawns may differ. Click the image to zoom. Choose a preset and seed, then adjust **Resources**, **Terrain**, **Enemies** or **Advanced**. Controls depend on the installed prototypes. Selecting another preset or planet resets overrides and keeps the seed.
3. **Auto-update** waits for edits to settle before running another job. For slow packs, turn it off and use the refresh button. Closing the image hides it. A preview expires after 15 minutes. Only matching settings can be created. A different administrator's discovery or preview can replace the outstanding preview. The wizard refreshes changed settings automatically. Use **Retry discovery** if it fails. Enter a name using letters, numbers, spaces, hyphens or underscores. The filename will be `Map-<name>.zip`.
4. Choose **Create map**. The generator validates the new ZIP and publishes it under an unused name. The active world stays selected. Factorio supports previewing other planets, but the creation command here supports only Nauvis.

Each slider changes only its own value. For example, raising richness preserves the preset's frequency and size. The [Factorio map generation size aliases](https://lua-api.factorio.com/latest/types/MapGenSize.html) appear as numbers. The starting area slider accepts a minimum of 1/6. You can edit settings while a preview renders. During final creation, the form locks until the manager responds.

### Switch the active world

Select a managed save under **Saves & Backups** and choose **Switch world**. If the game is running, first coordinate downtime with the players and use **Save & stop**. Wait for **Stopped**, review both names, then choose **Back up & switch**. After confirmation, choose **Start**. To return to the earlier world repeat these steps with its original entry.

The initial save is `World.zip`. New saves live alongside it in `game/saves`. A successful switch records the exact filename in `active-world.json` after validating the destination and backing up the outgoing world. The manager never selects the newest ZIP automatically at startup. Host snapshots display the host’s own save and backup directories. Autosaves and backups are not switch targets.

If a launch fails, **Failed** allows a switch back to the previous world once the runtime has confirmed the process exited and released ownership. **Unknown** blocks switching. Check for an existing process and resolve ownership before retrying. The normal backup and archive checks still apply.

### Create a server

From the primary server, use **+ Create server** in the server selector or **Saves & Backups**. You can also begin at **Mods → Create server with these mods**. Drafts only affect new servers. Children show their installed content read-only.

1. **Game** — Name the server. Choose Freeplay or a multiplayer scenario discovered in the selected packages. The installation version stays pinned. Return here after changing packages to see any new scenarios. Scenarios without declared multiplayer support stay unavailable.
2. **Mods & DLC** — Keep the current pack, choose Vanilla or open **Manage mods & DLC**. Vanilla uses an empty directory with only base enabled and explicitly disables bundled expansions. Custom selections retain the parent’s copied mod files and startup settings. Review dependencies and choose an installed version in **Mod details**. **Enable all**, **Disable all** and **Reset** apply to visible packages only. Base stays enabled. Reset restores the primary selection for those rows. Review changes to hidden dependencies and newly enabled DLC before accepting bulk edits. Resolve conflicts before confirming.
3. **Map** — Freeplay automatically previews the spawn region. **Map exchange string** accepts a complete Factorio string in place of manual terrain settings. Export creates an unpublished save and reads its [native exchange string](https://lua-api.factorio.com/latest/classes/LuaGameScript.html#get_map_exchange_string) using an offline helper. The helper stays out of the child. Changes invalidate the preview. Pending edits are coalesced while a running engine job finishes. Scripted scenarios instead use offline conversion. The server validates and retains that exact save for creation. Configure scripted teams and starting conditions in game.
4. **Server** — Choose an unused UDP port, player limit, memory cap, game password and separate dashboard owner credentials. The child inherits the primary game interface. Rehearsals stay on loopback. No firewall or VPN policy changes are made.
5. **Review** — Check the server name, game address, world, enabled versions and limits. Use **Back** to make corrections. The review omits passwords. If another server already uses the port, choose a different port and review again. You can reuse the same preview until it expires or is replaced.

Rediscovering a mod pack keeps the seed and compatible terrain settings. Review any warning about missing planets, presets or resource controls before creating the server. The wizard discovers settings after you change packs, confirm a new selection or apply startup settings. It validates the current draft again after rediscovery.

For faster Freeplay setup, select **Skip spawn preview** in **Mods & DLC** before going to **Map**, or use the same button in **Map** or **New map**. This skips the image and extra seed renders. The manager still checks your configuration and issues a short-lived approval for the exact settings. **Enable spawn preview** restores image generation. Scripted scenarios still require conversion.

#### Elevated Rails and Quality without Space Age

In step 2, choose **Current mods and settings** to keep the primary pack or **Vanilla** to start from base alone. Click **Choose DLC**. Select **Elevated Rails**, **Quality** or both. On Factorio 2.1.28, Quality requires **Recycler**. Review the changes and click **Apply to draft**. Leave **Space Age** unchecked and click **Confirm selection**. Check the enabled packages on the final review screen. Players need the expansion to join a game using these packages.

The list comes from the installed game. If the primary already includes the expansion, no extra setup is necessary. For a base-only primary, the host operator can supply a second, trusted Factorio installation of the same version on the server PC. For example, this starts a local rehearsal with periodic backups.

```powershell
.\refactored.exe dashboard host .\host 18476 3600 --trust-game --expansion 'D:\Factorio-Expansion'
```

For an existing host, insert `--expansion INSTALL` after any `--activate IP:PORT` and before reporting, startup or web listener flags. Use a dedicated, offline installation outside the dashboard state directory. Keep its executable, libraries and data together. The host verifies the executable and base versions, then uses that installation for discovery, preview and creation only when a new draft selects additional bundled packages. Each such child gets a private copy of `bin` and `data`. Allow space for a full copy per child. The manager does not download expansion files or change the primary installation. Restart the manager after replacing the external installation.

If the expansion folder is missing or incompatible, existing servers can still open. The wizard shows a warning and uses the primary installation for available packages. Drafts requiring unavailable packages cannot proceed. Restore the folder and restart the manager to recheck it. Overlapping state and installation directories remain invalid.

**Startup settings** appear when the selected game declares them. Apply edits to run discovery again. The editor validates Boolean, integer, numeric and string values against the game’s declarations. Unsupported values remain read-only. Changing packages discards unapplied edits. Applied overrides carry over when editing a custom selection. If the new selection no longer accepts a value, change the selection again or choose **Remove incompatible overrides** to discard only the listed values.

**Mod packs** saves named manifests in this browser for the current dashboard origin, instance and account. Export and import transfer enabled versions and explicit startup overrides. The receiving installation must already have those versions and supplies any other settings. Review mod-specific values for sensitive information before sharing a manifest. Clearing site storage removes saved packs. See [Portal staging](WORKSHOP.md#dashboard-portal-staging) for downloads.

Choose **Create server**, sign into the new instance with its owner account and press **Start**. Each child has its own private account policy, copied installation, mod directory, settings, ownership marker, saves and backups. It starts stopped after a manager restart. The primary host alone honors the boot task’s autostart flag. Children use the same backup interval and save-report setting as the primary. Keep space for installation and mod copies. The primary supports up to 32 additional servers.

Use 0 for unlimited memory. On 64-bit Windows, a nonzero limit must be between 512 and 1048576 MiB. Correcting an invalid memory limit does not require another preview.

### Delete an additional server

1. Select the additional server and sign in as its owner. Use **Save & stop** and wait for **Stopped**. The primary host is protected.
2. Open **Settings → Server management → Danger zone**. **Keep backups** is on by default. Retained files move to `servers/retained-<instance-id>` under the dashboard state directory on the server PC. They are outside the dashboard archive list.
3. Choose **Review deletion** and check the server name and estimated file size. Disk space reclaimed can differ. Type the exact name and select **Delete server** within five minutes. If the files or server state change, review again.
4. Deletion removes that server’s accounts, worlds, mods, settings and history and releases its game port. Clearing **Keep backups** also deletes the backup directory. There is no undo.

The manager detaches the directory before committing removal. On restart it can restore a matching `servers/.retiring-<instance-id>` for a still registered child. After a committed deletion, if cleanup was interrupted or reported incomplete, inspect that directory and the retained backups on the server PC. The manager does not automatically purge unregistered directories.

### Recover an unavailable server or storage directory

If a child fails its startup checks, the manager keeps its account and UDP port reserved and shows **Unavailable**. Healthy servers remain usable. Check the affected child’s installation, settings, saves and process ownership in `servers/<instance>`. Restore missing files from a verified copy. After repairing the child, restart the manager to repeat validation.

If a running server’s save or backup listing cannot be read, the dashboard identifies the affected directory and keeps game controls available. Restore storage access and refresh the dashboard. Operations that need the missing files may still fail.

Before stopping or upgrading the manager, save and stop **every** running server. Preserve the full host tree, including `servers`, any `active-world.json` files, the SQLite database and the manager key. Dashboard account exports alone do not contain the playable worlds. Older single-world binaries ignore named selections and additional servers. Avoid starting one against this updated state.

## Offline lab

Use this workflow as the local administrator of **both** instances in a new private lab. Each invocation reads one JSON object from stdin and prints one JSON result. The manager takes an exclusive file lock for the transaction. The lab has its own index, instance directories, recovery vault, exports and temporary game jobs.

Keep the entire lab and copied installation private. Use trusted disposable game and mod directories outside the lab. The game and mods can run native or scripted code. Never point this at a live manager, service directory or a production save. Do not forward requests from a browser. Network authorization, viewer projections and live data binding remain integration work.

## Try it

Build from `rust/` with the repository toolchain. The following uses PowerShell. On Linux use `target/release/refactored` and a memory cap of zero.

```powershell
cargo build --release --locked
$cli = "target/release/refactored.exe"
$lab = "target/world-lab"
'{"op":"init"}' | & $cli worlds --lab $lab
$add = '{"op":"add","install":"D:/copies/game","mods":"D:/copies/pack","version":"2.1.28","cap_mib":8192}'
$one = ($add | & $cli worlds --lab $lab | ConvertFrom-Json).server
$two = ($add | & $cli worlds --lab $lab | ConvertFrom-Json).server
@{op="upload";server=$one;file="D:/copies/Factory.zip";name="Factory.zip"} |
    ConvertTo-Json | & $cli worlds --lab $lab
$backup = (@{op="backup";server=$one;name="Factory.zip"} |
    ConvertTo-Json | & $cli worlds --lab $lab | ConvertFrom-Json).backup
$action = @{kind="restore";source=$one;backup=$backup;destination=$two;name="Recovered.zip"}
$plan = (@{op="plan";action=$action} | ConvertTo-Json -Depth 8 |
    & $cli worlds --lab $lab | ConvertFrom-Json)
$plan | ConvertTo-Json -Depth 8
```

Review the server IDs, name, scope and digest. Apply only the reviewed action. A change in the index or recovery scope invalidates confirmation.

```powershell
@{op="apply";action=$action;confirmation=$plan.confirmation} |
    ConvertTo-Json -Depth 8 | & $cli worlds --lab $lab
@{op="rehearse";source=$one;backup=$backup;destination=$two} |
    ConvertTo-Json | & $cli worlds --lab $lab --trust-game
```

Restore publishes a new save. Rehearsal independently restores the same archive into a disposable working directory using the destination configuration. It checks the copy, starts the world, queries authenticated loopback RCON, publishes a save and confirms exit twice, including a restart from the published ZIP. The indexed saves are unchanged. A player joining from a client is a separate manual qualification.

Every trusted job checks the executable's `--version` against the pinned game version before running. Rehearse older backups again before relying on them for deletion or retention. Proofs recorded before this version check no longer qualify.

## Operations

All fields are top-level JSON properties unless shown inside an object. Use the opaque identities returned by the manager. Requests are limited to 64 KiB.

| `op` | Fields and behavior |
| --- | --- |
| `init`, `list` | Create a new lab or list existing server IDs. |
| `add` | `install`, `mods`, `version`, optional `cap_mib`. Register the installation, copy the pack and check enabled dependencies. Use the standard platform executable in `bin/x64`. |
| `status` | `server`. List logical saves, selected world, settings, configuration, catalog and schedule. |
| `settings` | `server`, `patch`. Edit `name`, `description`, `max_players` or `auto_pause` for subsequent game jobs. Preserve other template data and opaque mod settings. M3 owns credentials, visibility and saving policy. |
| `upload` | `server`, unused ZIP `name`, external regular `file`. A valid archive can still require different mods. Rehearse before relying on it. |
| `select`, `download`, `backup` | `server`, `name`. Use a logical filename or `Load Latest` for newest publication, then ascending name on ties. Selection drives scheduled backups. Downloads return a generated filename in `exports/`. |
| `backups` | Optional `server` filter. Includes the source, world, Unix timestamp, game version, mod manifest, configuration fingerprints, SHA-256, label, pin and rehearsal proof. |
| `metadata`, `export` | `source`, `backup`. Metadata accepts `pinned` and/or `label`. Export writes a checked copy to `exports/`. |
| `schedule` | `server`, `interval_seconds` from 60 through 31536000 and `keep` from 1 through 1000. Set both to zero to disable. |
| `tick` | `server`. Run one due job. For automatic scheduling run `refactored worlds --lab LAB --watch` in the foreground. It checks every ten seconds. Restart to resume. No service is installed. |
| `rehearse` | `source`, `backup`, `destination`. Requires `--trust-game`. |
| `plan`, `apply` | Both take an `action` object. Apply also requires the returned `confirmation`. |
| `discover` | `server`. Run a fresh prototype dump. Requires `--trust-game`. Failure clears prior controls and preview. |
| `preview`, `create` | `server`, unused ZIP `name`, `draft`. Both require `--trust-game`. Creation also takes the returned `preview` token. |

### Map editor

Use the output of `discover` for the current instance. Each planet lists its own available controls. A true value permits richness. Unsupported or scripted surfaces have no editable controls. An example draft using no overrides follows.

```json
{
  "planet": "nauvis",
  "settings": {
    "seed": 91234, "width": 0, "height": 0,
    "starting_area": 1, "peaceful_mode": false,
    "autoplace_controls": {}
  }
}
```

Use zero for infinite dimensions or 64–2000000 tiles. Starting area ranges from 0.17 to 6. For each control supply frequency and size, plus optional supported richness, each from 0 through 6. Preview returns a decoded and validated 512 × 512 PNG filename under `exports/`. Reuse the same name, draft, catalog, game, settings, pack and memory limit to create. Changes to the installation or copied mods require a new registration. The [Factorio command line](https://wiki.factorio.com/Command_line_parameters) supports planet choice for previews. Creation is limited to the standard starting planet. Existing terrain is unchanged.

### Recovery and cleanup

| Action kind | Required fields | Scope |
| --- | --- | --- |
| `restore` | `source`, `backup`, `destination`, `name` | A new ZIP in a stopped, matching instance. |
| `delete_save` | `server`, `name` | One exact logical save. |
| `wipe` | `server` | All indexed saves, selection, pending preview and schedule. |
| `delete_instance` | `server` | Retire the identity and remove its indexed saves. The vault, copied mods, unrecognized files and shared installation stay intact. |
| `delete_backup` | `source`, `backup` | One unpinned copy with another rehearsed recovery point for the same content. |

Save deletion, wipe and retirement require a verified independent backup that passed rehearsal for every affected save. Empty scopes are refused. The manager checks stopped state and recovery again at execution. Scheduled retention runs only after publication. It groups identical content by source, name and configuration, excludes pins and manual copies from the count, and protects a rehearsed copy even when that exceeds the requested count.

The manager prepares the full index, including the next due time, before copying a new backup. If the 8 MiB index limit is reached, retries leave the vault and schedule unchanged. Stop the watcher and review existing records before retrying.

Rehearsal, deletion and retention compare each recovery copy with the physical files of all registered saves across the lab. A hard link to any live save disqualifies that copy, even when names or recorded hashes differ. A confirmed missing save has no file to compare, so a surviving backup can still be rehearsed after losing the original. Unreadable paths, unexpected file types and unsafe links block verification until resolved.

A successful scheduled capture returns a backup ID and a separate `retention` report. `damaged` lists unverifiable or linked copies left for inspection. They do not count toward the healthy retention limit. `pruned` counts removed records, `orphans` identifies their ZIPs that could not be removed, and `error` reports a cleanup failure. Inspect these warnings before manual cleanup. The new backup stays committed.

The vault is outside every instance. Keep an independent off-host copy for disk failure. The [M3 archive checks](crates/runtime/README.md) and a 1 GiB file limit apply. ZIPs are staged and flushed before the index changes. Only indexed files participate in selection. If interrupted, preserve unreferenced files until reviewed. Failed cleanup can leave an orphan after the index commits. If `runs/SERVER` remains, reconcile the process and ownership marker before retiring that working copy. Never remove a live game's files.

**Rollback** — Stop the watcher, confirm all game jobs have exited, preserve needed exports and retire the isolated lab. No Go database, production routes or installed services change.

## Verification

```sh
cargo build --locked --workspace --bins --examples
cargo build --locked -p server-runtime --features lab --bin lab-engine
python tests/worlds.py
```

For a real game run from `rust/`, build release first. Supply a new output directory for each vanilla and modded run. This copies the game and generates a fresh world. Keep the lab private and allow disk space for the installation, two pack copies and the working copy.

```sh
python tests/worlds_lab.py --trust-game target/release/refactored.exe NEW_ROOT INSTALL PACK 2.1.28 --cap 8192
```
