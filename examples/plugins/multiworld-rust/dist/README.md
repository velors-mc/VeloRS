# MultiWorld — official velors plugin (Rust)

Multi-world management for velors, as a plugin: the core server
only exposes the lightweight `worlds.*` host calls, and every
heavy feature (command tree, form UI, per-world-group
inventories, portals) lives here — servers that do not install
this plugin pay nothing for it.

Native Rust `cdylib`, built on `sdk/rust`
(`velors-plugin-sdk`), same pattern as
`examples/plugins/hello-rust`.

## Install (one line)

**Download ONE file — `multiworld.wasm` (any platform),
`multiworld.so` (Linux) or `multiworld.dll` (Windows) —
drop it into `plugins/`, restart the server — done.**

That is the whole install. There is no zip and no sidecar
files: the manifest (`velors-plugin.toml`) and the default
config are embedded in the binary itself (descriptor
exports `velors_plugin_descriptor` /
`velors_plugin_manifest_toml` /
`velors_plugin_default_config_toml`, version 1). On first
load the plugin's own folder is created automatically:

```
plugins/
  multiworld.so            <- the single file you installed
  multiworld/              <- created on first load
    config.toml            <- edit me, then /mw reload
    data/
      portals.json         <- portals made in game
      inventories/         <- per-world-group inventories
        <player>__<group>.json
      lastworld.json       <- last world of each player
```

Everything the plugin stores lives in that folder, nowhere
else. Data files are versioned JSON (`{"version": 1, ...}`)
written through the sandboxed `files.*` host API. Upgrading
from an older install that kept portals/inventories in the
KV store migrates them into `data/` automatically on first
use; your edited `config.toml` is never overwritten.

Native plugins cannot hot-reload — installing or updating
the `.so`/`.dll` needs a server restart. `/mw reload` only
re-reads `config.toml`.

### Prebuilt binaries in this repo

`dist/multiworld.wasm.b64`, `dist/multiworld.so.b64` and
`dist/multiworld.dll.b64` are
the exact release files, base64-encoded because repo pushes
here are text-only. Decode to get the file you install
(`dist/SHA256SUMS.txt` has the hashes of the decoded
files):

```sh
base64 -d dist/multiworld.so.b64 > multiworld.so    # Linux
base64 -d dist/multiworld.dll.b64 > multiworld.dll  # Windows
base64 -d dist/multiworld.wasm.b64 > multiworld.wasm # any platform
```

The plugin store serves the decoded `.wasm`/`.so`/`.dll` directly —
the download is the single file, not a zip.

### From source

```sh
cd examples/plugins/multiworld-rust
./build-dist.sh
# -> dist/multiworld.so + dist/multiworld.dll (+ .b64 + hashes)
```

Or by hand: `cargo build --release` (Linux ->
`target/release/libmultiworld.so`, rename to
`multiworld.so`); Windows cross-build:
`cargo build --release --target x86_64-pc-windows-gnu`
(-> `multiworld.dll`). CI does exactly this on
ubuntu + windows runners with the same two commands.
Requires a Rust toolchain (`cargo`); no other dependencies —
the SDK path dependency is `../../../sdk/rust`.

## Commands

One command, `/mw` (aliases `/multiworld`, `/mv`), subcommands
parsed by the plugin. All subcommands need a `multiworld.*`
permission node (default: **op**), except `list` / `tp` /
`spawn` / `form`, which config can open to everyone
(`allow_player_list`, `allow_player_tp`, `allow_player_form`,
all default `true`). Console can run everything except
player-only actions (`form`, `setspawn`, `portal create`, and
`tp` without a player name).

| Command | Permission | What it does |
|---|---|---|
| `/mw help` | `multiworld.use` (everyone) | Command list (admin section only if you can use it) |
| `/mw list` | `multiworld.list` | All worlds: loaded state, generator, gamemode, difficulty, pvp, player count, spawn, main ★ |
| `/mw create <name> [generator] [seed] [key=value…]` | `multiworld.create` | Create a world. Generators: `normal flat void nether end`. Options: `gamemode=`, `difficulty=`, `pvp=true\|false`, `autoload=true\|false`, `seed=` |
| `/mw load <name>` | `multiworld.load` | Load a world |
| `/mw unload <name> [force]` | `multiworld.unload` | Unload (`force` kicks/moves players inside, per core) |
| `/mw delete <name>` then `/mw delete <name> confirm` | `multiworld.delete` | Permanent delete, two-step confirm within 60 s. The main world is refused |
| `/mw clone <from> <to>` | `multiworld.clone` | Copy a world (imported worlds copy their converted store) |
| `/mw import <name> [source]` | `multiworld.import` | Import a Bedrock world: `.mcworld`/`.zip` in `imports/` (or `worlds/`), or a world folder; source defaults to the world name |
| `/mw import-main <source>` then `/mw import-main <source> confirm` | `multiworld.import_main` | Replace the main world with an imported one: staged, old main backed up at next boot, restart required |
| `/mw tp <world> [player]` | `multiworld.tp` (+`.tp.others` for others) | Teleport to the world's spawn; auto-loads it first (`auto_load_on_tp`) |
| `/mw spawn <world> [player]` | `multiworld.tp` | Same as `tp` (go to spawn) |
| `/mw setspawn [world]` | `multiworld.setspawn` | Set a world's spawn to your position (default: your current world) |
| `/mw info <world>` | `multiworld.info` | World details + inventory group + players online |
| `/mw set <world> <gamemode\|difficulty\|pvp\|autoload> <value>` | `multiworld.set` | Change a world setting |
| `/mw who <world>` | `multiworld.who` | Players in a world |
| `/mw where [player]` | `multiworld.who` | Which world someone is in (+ inventory group) |
| `/mw form` | `multiworld.form` | Button form to pick a world and teleport |
| `/mw portal create <name> <target_world> [radius]` | `multiworld.portal` | Walk-in portal at your position |
| `/mw portal list` / `/mw portal remove <name>` | `multiworld.portal` | List / remove portals |
| `/mw reload` | `multiworld.reload` | Re-read `config.toml` (messages, groups, portals) |

`multiworld.admin` grants every node (children in the
manifest).

Examples:

```
/mw create plots flat
/mw create arena void 12345 gamemode=adventure pvp=false autoload=true
/mw tp plots
/mw tp plots Steve
/mw set plots gamemode creative
/mw delete arena        -> warning
/mw delete arena confirm
```

## Importing Bedrock worlds

Three ways in, all converted by the core (imported chunks are
authoritative; missing chunks generate with the imported seed
and generator):

1. Drop an unzipped Bedrock world folder (`level.dat` + `db/`)
   into `worlds/<name>/` and restart — discovered and
   registered automatically, converted on first load.
2. Put a `.mcworld`/`.zip` in `imports/` and run
   `/mw import <name> [file]`. Sources are bare names inside
   `worlds/` or `imports/` only.
3. Replace the main world with `/mw import-main <file>` +
   confirm + restart (old main folder backed up to
   `worlds/<main>.backup-<timestamp>` at boot), or simply
   drop the Bedrock folder into `worlds/<level-name>/` /
   point `level-name` at it and restart.

Seed/spawn/gamemode/difficulty come from the imported world
(explicit `server.properties` values win for the main world;
`/mw set` wins per extra world). Deleting an imported world
removes only `worlds/<name>/` — the archive in `imports/` is
never touched.


## Per-world-group inventories

With `separate_inventories = true` (default), travelling
between **inventory groups** swaps the player's whole
inventory (36 slots + armor + offhand), plus XP total
(`separate_xp`, default on) and optionally health/food
(`separate_health_food`, default off). Worlds sharing a group
share one inventory; a world in no group is its own group:

```toml
[inventory_groups]
survival = ["world", "world_nether", "world_the_end"]
creative = ["plots", "build"]
```

Saved inventories live in the plugin's own folder:
`plugins/multiworld/data/inventories/<player>__<group>.json`
(versioned JSON). Older KV-stored inventories
(`inv:<player>:<group>`) migrate into these files on first
read.
The old group is saved **before** teleporting and the new one
restored only after `worlds.teleport` succeeds; if the
inventory cannot be read, the teleport is aborted rather than
risking item loss. Join/quit also save/restore, so logging out
in one group and spawning into another keeps both inventories
intact.

**Honest limit:** the plugin API read side
(`player.inventory`) exposes item id + count + meta, but
`inventory.set_item` cannot restore meta/NBT. A swapped stack
therefore keeps **item id and count only** — durability,
enchantments, custom names and container contents are lost on
a group swap. This needs a core API addition (NBT round-trip
on inventory read/write) to fix; it is not faked here.

## Portals

Walk-in portals: stepping within `radius` blocks of the portal
point teleports the player to the target world's spawn (or to
explicit `tx/ty/tz`). Create them in game
(`/mw portal create hub-to-plots plots 2`, stored in
`data/portals.json`) or in config:

```toml
[[portals]]
name = "to-plots"
world = "world"
x = 0.5
y = 64.0
z = 0.5
radius = 1.5
target_world = "plots"
```

Detection uses the `player.move` before-event (fires on block
change) against a cached portal list — no host calls on the
move hot path unless a portal triggers.
`portal_cooldown_seconds` (default 3) stops bounce loops.
Inventory-group swapping and gamemode apply exactly like
`/mw tp`.

**Honest limit:** move/block events carry no world name, so a
portal only triggers for players this plugin tracks in the
portal's world (kept current by its own teleports, portals and
join detection). A teleport done outside the plugin (another
plugin, core nether portal, respawn into another world) can
desync that tracking until the next `/mw tp`. There is no
sign/block portal *creation* — portals are points, not frames.

## Config (`config.toml`)

Created on first load at `plugins/multiworld/config.toml`
from the default embedded in the binary (same text as
`config.default.toml` in this folder). Every key is
documented there: player access switches, `auto_load_on_tp`,
`apply_world_gamemode`, world-create defaults
(`default_generator/gamemode/difficulty/pvp/autoload`),
separate inventory/xp/health-food, portal switches
(`portals_enabled`, cooldown, default radius, message),
`[inventory_groups]`, `[[portals]]`, and `[messages]` (all
player-facing text, with `{world} {player} {name} {error}
{count}` placeholders and § colour codes). Edit and
`/mw reload`.

## For other plugins (service API)

Registered as the `multiworld` service (capability
`services`):

- `worlds` / `list` → the raw `worlds.list` result
- `teleport` with `{player, world}` → teleports with
  inventory-group swap + gamemode, returns `{ok, world}` or
  `{error}`

## Core contract used

`worlds.list/get/info/create/load/unload/delete/clone/set/
teleport` host calls (errors as `{error: "..."}`), plus the
existing plugin API: `player.inventory`, `inventory.clear`,
`inventory.set_item` (slots 0–35 / armor 36–39 / offhand 40),
`player.xp/set_xp`, `player.health/food`, `player.set_gamemode`,
`player.send_form` + `form.response`, `player.move`,
`player.join/quit/respawn`, `player.has_permission`,
`config.get`, `data_dir`, `files.read/write/exists`
(capability `filesystem.data`, own `data/` folder only),
`kv.get` (legacy migration read only), `services.register`.

Assumptions the core side should confirm:

- `worlds.set` with `key = "spawn"`, `value = [x, y, z]`
  (the plugin retries once with `{x, y, z}` on error).
- `worlds.teleport` without coords goes to the world spawn,
  and a non-error result means the teleport was accepted.
- A player's current world is detected from `player.get`
  (a `world` field, if the core adds one) or player-name lists
  in `worlds.info`; if the core only reports counts, the
  plugin falls back to its own tracking + main world. Adding
  the world name to the player record would make inventory
  swapping and portals exact instead of best-effort.
- `worlds.*` capability gating: the manifest declares
  `world_read`/`world_write` (plus `player_read/write`,
  `chat_send`, `ui_forms`, `kv`, `config`, `services`).

## خلاصه فارسی

پلاگین رسمی مولتی‌ورلد velors (Rust native): ساخت/لود/آنلود/
کلون/حذف دو مرحله‌ای دنیا، تلپورت و فرم انتخاب دنیا،
اینونتوری جدا برای هر گروه دنیا (با XP)، پورتال پیاده‌روی
(با کامند یا کانفیگ)، پرمیشن `multiworld.*` (پیش‌فرض op؛
list/tp/form با کانفیگ برای همه باز می‌شود) و پیام‌های قابل
تنظیم. نصب تک‌خطی: فقط یک فایل `multiworld.wasm` (همه پلتفرم‌ها) یا
`multiworld.so` (لینوکس) یا `multiworld.dll` (ویندوز) رو بنداز توی `plugins/` و سرور رو
ری‌استارت کن؛ پوشه `plugins/multiworld/` با `config.toml` و
`data/` (پورتال‌ها، اینونتوری‌ها) خودش ساخته می‌شود — نه زیپ،
نه فایل اضافه. محدودیت صادقانه:
meta/NBT آیتم (دوربیلیتی، اینچنت، اسم) موقع سواپ اینونتوری
برنمی‌گردد چون API هسته آن را نمی‌دهد؛ و اسم دنیای فعلی
بازیکن در رکورد بازیکن نیست، پس تشخیص آن best-effort است
(از `worlds.info` یا ترکینگ خود پلاگین).
