# Homes

Named player homes for [VeloRS](https://github.com/velors-mc/VeloRS), written in PHP against the subprocess plugin API.

## Features

- `/sethome [name]` saves your current position as a home (default name from config)
- `/home [name]` teleports you to a home, with warmup and cooldown
- `/home` with no name uses the default home, the only home you own, or opens a form picker when you have several
- `/delhome <name>` deletes a home
- `/homes` lists your homes with coordinates
- Homes are kept per player, stored in KV as `homes:<player>`
- Cooldowns are kept in memory per player and reset on server restart
- Configurable home limit, warmup seconds and cooldown seconds in `config.toml`
- Warmup is cancelled when you move more than 1.5 blocks or change dimension
- Ampersand color codes (`&a`, `&l`, `&r`, ...) in messages

## Install

Copy the whole `plugins/homes/` folder (including `Velors.php` and `lib/velors/php-sdk/`) into your server's `plugins/` directory, then restart or run `/plugins reload`. Requires PHP 8.0+ on the host. The bundled SDK copy follows the folder-plugin convention from `plugins/scorehud/`.

## Configuration

`config.toml`:

```toml
max_homes = 3            # 0 = unlimited
warmup_seconds = 3       # 0 = instant teleport
cooldown_seconds = 10    # 0 = no cooldown
default_home_name = "home"
```

## Commands & permissions

| Command | Permission | Default |
| --- | --- | --- |
| `/sethome [name]` | `homes.use` | everyone |
| `/home [name]` | `homes.use` | everyone |
| `/delhome <name>` | `homes.use` | everyone |
| `/homes` | `homes.use` | everyone |
| `/homesreload` | `homes.admin` | op |

## Notes

- Home teleports stay inside the current dimension. The VeloRS host API has no cross-dimension teleport call for plugins yet, so `/home` refuses a home in another dimension with a clear message instead of teleporting to the wrong place.
- Players who leave during the warmup are skipped, and their pending task is cancelled when they start a new teleport or the plugin is disabled.
- Coordinates are rounded to 3 decimals when saved.
- `/homes` shows up to 50 homes and `/home` without a name opens the picker only when you have 100 homes or fewer. With more homes, use `/home <name>`.
- A malformed number in `config.toml` (for example `max_homes = "abc"`) falls back to the default value.
