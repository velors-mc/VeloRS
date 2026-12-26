//! MultiWorld — official velors plugin (Rust, native cdylib).
//!
//! Heavy multi-world features live here, in a plugin, so the
//! core server stays light for owners who do not install it.
//! The core only exposes the `worlds.*` host calls:
//!
//!   worlds.list{}            -> {worlds:[{name,seed,generator,
//!                               gamemode,difficulty,pvp,
//!                               spawn:[x,y,z],loaded,autoload,
//!                               players,main}]}
//!   worlds.get{name}         worlds.info{name}
//!   worlds.create{name,seed?,generator?,gamemode?,
//!                 difficulty?,pvp?,autoload?}
//!   worlds.load{name}        worlds.unload{name,force?}
//!   worlds.delete{name}      worlds.clone{from,to}
//!   worlds.set{name,key,value}
//!   worlds.teleport{player,world,x?,y?,z?}
//!   errors: {error:"..."}
//!
//! On top of that this plugin provides the /mw command tree,
//! a form world-picker, per-world-group inventories (via
//! player.inventory + inventory.set_item/clear) and walk-in
//! portals (via the player.move before-event).
//!
//! Single-file install: drop ONE file into `plugins/` —
//! `multiworld.wasm` (any platform), `multiworld.so` on
//! Linux, `multiworld.dll` on Windows —
//! and restart. The manifest + default config are embedded
//! in the binary (descriptor exports below); on first load
//! the plugin's own folder is created:
//!
//!   plugins/multiworld.so     (the file you installed)
//!   plugins/multiworld/
//!     config.toml             (from the embedded default)
//!     data/portals.json       (portals made in game)
//!     data/inventories/       (per-world-group inventories)
//!     data/lastworld.json     (last world of each player)
//!
//! Data files go through the sandboxed `files.*` host API
//! (the plugin's own data/ folder only). Old KV data
//! (portals / inv:* / lastworld:*) is migrated into data/
//! on first use and then left untouched.
//!
//! Build: cargo build --release (see build-dist.sh;
//! wasm: scripts/build-wasm-plugin.sh . multiworld.wasm)
//! Native plugins cannot hot-reload. See README.md.

use std::collections::HashMap;
use std::path::PathBuf;
// now_ms() instead of std::time::Instant: the same source
// builds native and WASM (guest std has no clock).

use velors_plugin_sdk::serde_json::{json, Value as Json};
use velors_plugin_sdk::*;

const GENERATORS: &[&str] = &["normal", "flat", "void", "nether", "end"];
const SET_KEYS: &[&str] = &["gamemode", "difficulty", "pvp", "autoload"];

// ---------------------------------------------------------------------------
// Embedded descriptor (single-file contract)
//
// The loader reads these exports from the bare .so/.dll in
// plugins/ — no sidecar manifest/config files are installed.
// It creates plugins/multiworld/ with config.toml from
// `default_config_toml`; the plugin also self-bootstraps the
// same folder on load, so either side alone is enough.
// ---------------------------------------------------------------------------

pub const PLUGIN_ID: &str = "multiworld";
pub const PLUGIN_VERSION: &str = "1.0.0";
pub const DESCRIPTOR_VERSION: u32 = 1;
pub const MANIFEST_TOML: &str = include_str!("../velors-plugin.toml");
pub const DEFAULT_CONFIG_TOML: &str =
    include_str!("../config.default.toml");

/// Descriptor as JSON: everything the loader needs to register
/// the plugin and create its folder, without running plugin code.
pub fn descriptor_json() -> Json {
    json!({
        "descriptor_version": DESCRIPTOR_VERSION,
        "id": PLUGIN_ID,
        "name": "MultiWorld",
        "version": PLUGIN_VERSION,
        "api": "0.1",
        "kind": "native",
        "single_file": true,
        "entry": "multiworld.so",
        "entry_windows": "multiworld.dll",
        "folder": "multiworld",
        "config_file": "config.toml",
        "data_dir": "data",
        "manifest_toml": MANIFEST_TOML,
        "default_config_toml": DEFAULT_CONFIG_TOML,
    })
}

fn static_cstr(text: String) -> *const std::ffi::c_char {
    use std::sync::OnceLock;
    // One leaked CString per distinct call site is fine: the
    // descriptor is immutable for the life of the process.
    static CACHE: OnceLock<std::sync::Mutex<
        HashMap<String, usize>>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| std::sync::Mutex::new(HashMap::new()));
    let mut map = cache.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(ptr) = map.get(&text) {
        return *ptr as *const std::ffi::c_char;
    }
    let ptr = std::ffi::CString::new(text.clone())
        .map(|c| c.into_raw() as usize)
        .unwrap_or(0);
    map.insert(text, ptr);
    ptr as *const std::ffi::c_char
}

/// Loader entry: JSON descriptor (see `descriptor_json`).
/// Returned pointer is process-lifetime; do not free.
#[no_mangle]
pub extern "C" fn velors_plugin_descriptor()
    -> *const std::ffi::c_char
{
    static_cstr(descriptor_json().to_string())
}

/// Loader entry: embedded velors-plugin.toml text.
#[no_mangle]
pub extern "C" fn velors_plugin_manifest_toml()
    -> *const std::ffi::c_char
{
    static_cstr(MANIFEST_TOML.to_string())
}

/// Loader entry: embedded default config.toml text.
#[no_mangle]
pub extern "C" fn velors_plugin_default_config_toml()
    -> *const std::ffi::c_char
{
    static_cstr(DEFAULT_CONFIG_TOML.to_string())
}

#[no_mangle]
pub extern "C" fn velors_plugin_descriptor_version() -> u32 {
    DESCRIPTOR_VERSION
}

// ---------------------------------------------------------------------------
// Data-folder storage (data/ via the files.* host API)
//
// Stable, versioned JSON formats:
//   data/portals.json            {"version":1,"portals":[...]}
//   data/inventories/<player>__<group>.json
//                                {"version":1,"player":..,"group":..,
//                                 "slots":[...],"armor":[...],
//                                 "offhand":[...],"xp_total":..}
//   data/lastworld.json          {"version":1,"players":{name:world}}
// ---------------------------------------------------------------------------

const DATA_VERSION: u64 = 1;

fn file_component(name: &str) -> String {
    name.chars().map(|c| {
        if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
            c.to_ascii_lowercase()
        } else {
            '_'
        }
    }).collect()
}

fn read_data_json(ctx: &mut Context, rel: &str) -> Option<Json> {
    let text = ctx.file_read(rel)?;
    serde_json::from_str(&text).ok()
}

fn write_data_json(ctx: &mut Context, rel: &str, value: &Json) -> bool {
    // files.write creates parent folders server-side.
    ctx.file_write(rel, &value.to_string());
    ctx.file_exists(rel)
}

#[derive(Default)]
struct MultiWorld {
    /// Cached config.toml (re-read on enable and /mw reload;
    /// config.get itself re-reads the file server-side).
    config: Json,
    /// form_id -> (player name, world names in button order)
    pending_forms: HashMap<u64, (String, Vec<String>)>,
    /// lowercase player name -> world we last saw them in.
    /// The player record has no world field yet, so this map
    /// (fed by our own teleports/portals/join detection) plus
    /// worlds.info player lists are the source of truth here.
    player_world: HashMap<String, String>,
    /// lowercase player name -> last portal teleport time
    portal_cooldown: HashMap<String, i64>,
    /// lowercase sender name -> (world, when asked) for the
    /// two-step /mw delete confirmation.
    delete_pending: HashMap<String, (String, i64)>,
    /// lowercase sender name -> (source, when asked) for
    /// the two-step /mw import-main confirmation.
    import_main_pending: HashMap<String, (String, i64)>,
    /// Merged portal list (config [[portals]] + data/portals.json),
    /// cached so the player.move hot path does no host calls.
    portals: Vec<Json>,
    /// plugins/multiworld/ (parent of the data_dir host path),
    /// resolved on bootstrap; None until then / if unavailable.
    plugin_dir: Option<PathBuf>,
    bootstrapped: bool,
    /// lowercase player name -> last world (data/lastworld.json)
    last_world: HashMap<String, String>,
}

// ---------------------------------------------------------------------------
// Small JSON helpers
// ---------------------------------------------------------------------------

fn err_of(v: &Json) -> Option<String> {
    match v.get("error") {
        Some(Json::String(s)) if !s.is_empty() => Some(s.clone()),
        Some(other) if !other.is_null() => Some(other.to_string()),
        _ => None,
    }
}

fn s(v: &Json, key: &str) -> String {
    match v.get(key) {
        Some(Json::String(t)) => t.clone(),
        Some(Json::Number(n)) => n.to_string(),
        Some(Json::Bool(b)) => b.to_string(),
        _ => String::new(),
    }
}

fn b(v: &Json, key: &str) -> bool {
    v.get(key).and_then(|x| x.as_bool()).unwrap_or(false)
}

/// players field is a count in worlds.list, but be liberal:
/// accept a number, an array of names, or an array of records.
fn player_names(v: &Json) -> Option<Vec<String>> {
    let arr = v.get("players")?.as_array()?;
    Some(arr.iter().filter_map(|p| match p {
        Json::String(n) => Some(n.clone()),
        other => other.get("name")
            .and_then(|n| n.as_str()).map(str::to_string),
    }).collect())
}

fn player_count(v: &Json) -> i64 {
    match v.get("players") {
        Some(Json::Number(n)) => n.as_i64().unwrap_or(0),
        Some(Json::Array(a)) => a.len() as i64,
        _ => 0,
    }
}

fn spawn_str(v: &Json) -> String {
    match v.get("spawn") {
        Some(Json::Array(a)) if a.len() >= 3 => format!(
            "{}, {}, {}",
            a[0].as_f64().unwrap_or(0.0),
            a[1].as_f64().unwrap_or(0.0),
            a[2].as_f64().unwrap_or(0.0)),
        Some(o) if o.is_object() => format!(
            "{}, {}, {}",
            o.get("x").and_then(|x| x.as_f64()).unwrap_or(0.0),
            o.get("y").and_then(|x| x.as_f64()).unwrap_or(0.0),
            o.get("z").and_then(|x| x.as_f64()).unwrap_or(0.0)),
        _ => "?".into(),
    }
}

fn gamemode_id(v: &Json) -> Option<i64> {
    match v {
        Json::Number(n) => n.as_i64(),
        Json::String(t) => match t.to_lowercase().as_str() {
            "survival" | "0" | "s" => Some(0),
            "creative" | "1" | "c" => Some(1),
            "adventure" | "2" | "a" => Some(2),
            "spectator" | "3" => Some(3),
            _ => None,
        },
        _ => None,
    }
}

fn valid_world_name(name: &str) -> bool {
    !name.is_empty() && name.len() <= 64
        && name.chars().all(|c| c.is_ascii_alphanumeric()
            || c == '_' || c == '-')
}

fn pos_of(v: &Json) -> Option<(f64, f64, f64)> {
    match v {
        Json::Array(a) if a.len() >= 3 => Some((
            a[0].as_f64()?, a[1].as_f64()?, a[2].as_f64()?)),
        Json::Object(_) => Some((
            v.get("x")?.as_f64()?,
            v.get("y")?.as_f64()?,
            v.get("z")?.as_f64()?)),
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// Config / messages / permissions
// ---------------------------------------------------------------------------

impl MultiWorld {
    fn ensure_config(&mut self, ctx: &mut Context) {
        if !self.bootstrapped {
            self.bootstrap(ctx);
        }
        if self.config.is_null() {
            self.config = ctx.config();
            self.refresh_portals(ctx);
        }
    }

    /// First-load folder bootstrap: plugins/multiworld/ with
    /// config.toml (embedded default, only when missing/empty —
    /// user edits are never overwritten) and data/ +
    /// data/inventories/. The loader normally creates this from
    /// the descriptor; doing it here too makes the bare single
    /// file work even before/without loader support. Data files
    /// themselves go through the files.* API; direct fs is only
    /// for the folder + config.toml next to data/.
    fn bootstrap(&mut self, ctx: &mut Context) {
        self.bootstrapped = true;
        let data_path = ctx.host_call("data_dir", json!({}))
            .get("path").and_then(|v| v.as_str())
            .map(str::to_string);
        if let Some(data_path) = data_path {
            let data_dir = PathBuf::from(&data_path);
            if let Some(plugin_dir) = data_dir.parent() {
                self.plugin_dir = Some(plugin_dir.to_path_buf());
                // WASM guests have no filesystem: the loader
                // already created config.toml + data/ from the
                // descriptor, and data files go through files.*.
                if cfg!(not(target_arch = "wasm32")) {
                let _ = std::fs::create_dir_all(
                    plugin_dir.join("data").join("inventories"));
                let config_path = plugin_dir.join("config.toml");
                let needs_default = match std::fs::metadata(&config_path) {
                    Ok(m) => m.len() == 0,
                    Err(_) => true,
                };
                if needs_default {
                    match std::fs::write(&config_path,
                                         DEFAULT_CONFIG_TOML) {
                        Ok(()) => ctx.info(
                            "multiworld: created plugins/multiworld/\
                             config.toml from embedded default"),
                        Err(e) => ctx.log("warn", &format!(
                            "multiworld: cannot write {}: {} \
                             (built-in defaults still apply)",
                            config_path.display(), e)),
                    }
                }
                }
            }
        }
        // lastworld: data file first, KV migration fallback.
        if let Some(doc) = read_data_json(ctx, "lastworld.json") {
            if let Some(players) = doc.get("players")
                .and_then(|v| v.as_object())
            {
                for (name, world) in players {
                    if let Some(w) = world.as_str() {
                        self.last_world
                            .insert(name.to_lowercase(), w.to_string());
                    }
                }
            }
        }
    }

    fn save_last_world(&mut self, ctx: &mut Context,
                       player: &str, world: &str) {
        self.last_world.insert(player.to_lowercase(),
                               world.to_string());
        let players: serde_json::Map<String, Json> = self.last_world
            .iter().map(|(k, v)| (k.clone(), json!(v))).collect();
        write_data_json(ctx, "lastworld.json", &json!({
            "version": DATA_VERSION, "players": players,
        }));
    }

    fn last_world_of(&mut self, ctx: &mut Context,
                     player: &str) -> Option<String> {
        if let Some(w) = self.last_world.get(&player.to_lowercase()) {
            return Some(w.clone());
        }
        // Migration: pre-single-file installs kept this in KV.
        let legacy = ctx.kv_get(
            &format!("lastworld:{}", player.to_lowercase()));
        if let Some(w) = legacy.as_str() {
            let w = w.to_string();
            self.save_last_world(ctx, player, &w);
            return Some(w);
        }
        None
    }

    /// Portals stored in data/portals.json; migrates the old
    /// KV "portals" list on first use.
    fn stored_portals(&mut self, ctx: &mut Context) -> Vec<Json> {
        if let Some(doc) = read_data_json(ctx, "portals.json") {
            return doc.get("portals").and_then(|v| v.as_array())
                .cloned().unwrap_or_default();
        }
        let legacy = ctx.kv_get("portals");
        if let Some(list) = legacy.as_array() {
            if !list.is_empty() {
                let list = list.clone();
                self.save_stored_portals(ctx, &list);
                ctx.info(&format!(
                    "multiworld: migrated {} portal(s) from KV \
                     to data/portals.json", list.len()));
                return list;
            }
        }
        Vec::new()
    }

    fn save_stored_portals(&self, ctx: &mut Context,
                           portals: &[Json]) {
        write_data_json(ctx, "portals.json", &json!({
            "version": DATA_VERSION, "portals": portals,
        }));
    }

    fn inventory_rel(player: &str, group: &str) -> String {
        format!("inventories/{}__{}.json",
                file_component(player), file_component(group))
    }

    /// Saved inventory for a group: data file first, legacy KV
    /// key migrated into the file on first read.
    fn load_saved_inventory(&self, ctx: &mut Context,
                            player: &str, group: &str) -> Json {
        let rel = Self::inventory_rel(player, group);
        if let Some(doc) = read_data_json(ctx, &rel) {
            return doc;
        }
        let legacy = ctx.kv_get(&format!(
            "inv:{}:{}", player.to_lowercase(), group));
        if legacy.is_object() {
            let mut doc = legacy.clone();
            doc["version"] = json!(DATA_VERSION);
            doc["player"] = json!(player.to_lowercase());
            doc["group"] = json!(group);
            write_data_json(ctx, &rel, &doc);
            return doc;
        }
        json!(null)
    }

    fn store_saved_inventory(&self, ctx: &mut Context,
                             player: &str, group: &str,
                             mut saved: Json) {
        saved["version"] = json!(DATA_VERSION);
        saved["player"] = json!(player.to_lowercase());
        saved["group"] = json!(group);
        let rel = Self::inventory_rel(player, group);
        if !write_data_json(ctx, &rel, &saved) {
            // Data folder unavailable: keep the old KV route so
            // items are never silently dropped.
            ctx.log("warn", &format!(
                "multiworld: data/ write failed for {}, \
                 falling back to KV", rel));
            ctx.kv_set(&format!("inv:{}:{}",
                                player.to_lowercase(), group), saved);
        }
    }

    fn cfg_bool(&self, key: &str, default: bool) -> bool {
        self.config.get(key).and_then(|v| v.as_bool())
            .unwrap_or(default)
    }

    fn cfg_str(&self, key: &str, default: &str) -> String {
        self.config.get(key).and_then(|v| v.as_str())
            .unwrap_or(default).to_string()
    }

    fn msg(&self, key: &str, default: &str,
           vars: &[(&str, &str)]) -> String {
        let messages = self.config.get("messages")
            .cloned().unwrap_or_else(|| json!({}));
        let prefix = messages.get("prefix")
            .and_then(|p| p.as_str()).unwrap_or("§6[MultiWorld]§r ");
        let mut text = messages.get(key)
            .and_then(|t| t.as_str()).unwrap_or(default).to_string();
        for (k, v) in vars {
            text = text.replace(&format!("{{{}}}", k), v);
        }
        format!("{}{}", prefix, text)
    }

    fn no_perm(&self) -> String {
        self.msg("no_permission",
                 "§cYou do not have permission for that.", &[])
    }

    /// op/console always pass; then the permission node; then
    /// an optional config switch that opens it to everyone.
    fn can(&self, ctx: &mut Context, sender: &PlayerRef,
           node: &str, config_allow: Option<bool>) -> bool {
        if sender.op || sender.name == "CONSOLE" {
            return true;
        }
        if config_allow == Some(true) {
            return true;
        }
        ctx.has_permission(sender, node)
    }

    fn refresh_portals(&mut self, ctx: &mut Context) {
        let mut portals: Vec<Json> = self.config.get("portals")
            .and_then(|p| p.as_array()).cloned().unwrap_or_default();
        for p in portals.iter_mut() {
            p["source"] = json!("config");
        }
        for p in self.stored_portals(ctx) {
            let mut p = p.clone();
            p["source"] = json!("data");
            portals.push(p);
        }
        self.portals = portals;
    }

    // -----------------------------------------------------------------------
    // worlds.* host calls
    // -----------------------------------------------------------------------

    fn worlds(&self, ctx: &mut Context) -> Result<Vec<Json>, String> {
        let res = ctx.host_call("worlds.list", json!({}));
        if let Some(e) = err_of(&res) {
            return Err(e);
        }
        Ok(res.get("worlds").and_then(|w| w.as_array())
            .cloned().unwrap_or_default())
    }

    fn find_world(&self, ctx: &mut Context, name: &str)
        -> Result<Option<Json>, String>
    {
        Ok(self.worlds(ctx)?.into_iter()
            .find(|w| s(w, "name").eq_ignore_ascii_case(name)))
    }

    fn main_world(&self, ctx: &mut Context) -> Option<String> {
        self.worlds(ctx).ok()?.iter()
            .find(|w| b(w, "main"))
            .map(|w| s(w, "name"))
    }

    /// Explicit world of a player from live data only (no
    /// guessing): player.get world field if the core ever
    /// adds one, else worlds.info player lists.
    fn detect_world(&self, ctx: &mut Context, player: &str)
        -> Option<String>
    {
        let rec = ctx.host_call("player.get",
                                json!({"player": player}));
        for key in ["world", "current_world", "world_name"] {
            if let Some(w) = rec.get(key).and_then(|v| v.as_str()) {
                if !w.is_empty() {
                    return Some(w.to_string());
                }
            }
        }
        for w in self.worlds(ctx).ok()? {
            let name = s(&w, "name");
            if let Some(names) = player_names(&w) {
                if names.iter().any(|n| n.eq_ignore_ascii_case(player)) {
                    return Some(name);
                }
            }
            let info = ctx.host_call("worlds.info",
                                     json!({"name": name}));
            if let Some(names) = player_names(&info) {
                if names.iter().any(|n| n.eq_ignore_ascii_case(player)) {
                    return Some(name);
                }
            }
        }
        None
    }

    /// Best-known current world: live detection, then our
    /// tracked map, then the main world (join default).
    fn current_world(&mut self, ctx: &mut Context, player: &str)
        -> Option<String>
    {
        if let Some(w) = self.detect_world(ctx, player) {
            self.player_world
                .insert(player.to_lowercase(), w.clone());
            return Some(w);
        }
        if let Some(w) = self.player_world.get(&player.to_lowercase()) {
            return Some(w.clone());
        }
        self.main_world(ctx)
    }

    // -----------------------------------------------------------------------
    // Per-world-group inventories
    // -----------------------------------------------------------------------

    fn group_of(&self, world: &str) -> String {
        if let Some(groups) = self.config.get("inventory_groups")
            .and_then(|g| g.as_object())
        {
            for (group, worlds) in groups {
                if let Some(list) = worlds.as_array() {
                    if list.iter().any(|w| w.as_str()
                        .map(|w| w.eq_ignore_ascii_case(world))
                        .unwrap_or(false))
                    {
                        return group.clone();
                    }
                }
            }
        }
        world.to_string()
    }

    fn separate(&self) -> bool {
        self.cfg_bool("separate_inventories", true)
    }

    /// Save the player's live inventory (+xp/health/food per
    /// config) under a group. Fails loudly instead of saving
    /// an empty inventory over a good one.
    fn save_inventory(&self, ctx: &mut Context, player: &str,
                      group: &str) -> Result<(), String> {
        let res = ctx.host_call("player.inventory",
                                json!({"player": player}));
        if let Some(e) = err_of(&res) {
            return Err(format!("cannot read inventory of {}: {}",
                               player, e));
        }
        let inv = res.get("inventory").cloned()
            .unwrap_or_else(|| res.clone());
        if inv.get("slots").and_then(|v| v.as_array()).is_none() {
            return Err(format!(
                "inventory of {} has no slots (not_available)",
                player));
        }
        let mut saved = json!({
            "slots": inv.get("slots").cloned().unwrap_or(json!([])),
            "armor": inv.get("armor").cloned().unwrap_or(json!([])),
            "offhand": inv.get("offhand").cloned().unwrap_or(json!([])),
        });
        if self.cfg_bool("separate_xp", true) {
            let xp = ctx.host_call("player.xp",
                                   json!({"player": player}));
            if let Some(total) = xp.get("total") {
                saved["xp_total"] = total.clone();
            }
        }
        if self.cfg_bool("separate_health_food", false) {
            let hp = ctx.host_call("player.health",
                                   json!({"player": player}));
            if let Some(h) = hp.get("health") {
                saved["health"] = h.clone();
            }
            let food = ctx.host_call("player.food",
                                     json!({"player": player}));
            if let Some(f) = food.get("food") {
                saved["food"] = f.clone();
            }
        }
        self.store_saved_inventory(ctx, player, group, saved);
        Ok(())
    }

    /// Replace the player's inventory with the group's saved
    /// one (empty + xp 0 when the group was never visited).
    /// Slot numbering of inventory.set_item: 0-35 inventory,
    /// 36-39 armor, 40 offhand. Item meta/NBT cannot be
    /// restored — the read side does not expose it.
    fn restore_inventory(&self, ctx: &mut Context, player: &str,
                         group: &str) {
        let saved = self.load_saved_inventory(ctx, player, group);
        ctx.host_call("inventory.clear", json!({"player": player}));
        let set_slot = |ctx: &mut Context, slot: i64, stack: &Json| {
            if let Some(item) = stack.get("item")
                .and_then(|i| i.as_str())
            {
                if !item.is_empty() {
                    ctx.host_call("inventory.set_item", json!({
                        "player": player, "slot": slot,
                        "item": item,
                        "count": stack.get("count")
                            .and_then(|c| c.as_i64()).unwrap_or(1),
                    }));
                }
            }
        };
        if let Some(slots) = saved.get("slots")
            .and_then(|v| v.as_array())
        {
            for (idx, stack) in slots.iter().enumerate().take(36) {
                set_slot(ctx, idx as i64, stack);
            }
        }
        if let Some(armor) = saved.get("armor")
            .and_then(|v| v.as_array())
        {
            for (idx, stack) in armor.iter().enumerate().take(4) {
                set_slot(ctx, 36 + idx as i64, stack);
            }
        }
        if let Some(offhand) = saved.get("offhand")
            .and_then(|v| v.as_array())
        {
            if let Some(stack) = offhand.first() {
                set_slot(ctx, 40, stack);
            }
        }
        if self.cfg_bool("separate_xp", true) {
            let total = saved.get("xp_total")
                .and_then(|t| t.as_i64()).unwrap_or(0);
            ctx.host_call("player.set_xp",
                          json!({"player": player, "total": total}));
        }
        if self.cfg_bool("separate_health_food", false) {
            let health = saved.get("health")
                .and_then(|h| h.as_f64()).unwrap_or(20.0);
            let food = saved.get("food")
                .and_then(|f| f.as_i64()).unwrap_or(20);
            ctx.host_call("player.set_health",
                          json!({"player": player, "health": health}));
            ctx.host_call("player.set_food",
                          json!({"player": player, "food": food}));
        }
    }

    // -----------------------------------------------------------------------
    // Teleport (shared by /mw tp, /mw spawn, form, portals, service)
    // -----------------------------------------------------------------------

    /// Move a player to a world (spawn, or explicit coords),
    /// swapping the inventory group when it changes. The
    /// inventory is only touched after worlds.teleport
    /// succeeds, and the old group's inventory is saved
    /// before anything moves — a failed save aborts the
    /// teleport instead of risking item loss.
    fn teleport_player(&mut self, ctx: &mut Context, player: &str,
                       target: &Json,
                       coords: Option<(f64, f64, f64)>)
        -> Result<String, String>
    {
        let target_name = s(target, "name");
        if !b(target, "loaded") {
            if self.cfg_bool("auto_load_on_tp", true) {
                let res = ctx.host_call("worlds.load",
                                        json!({"name": target_name}));
                if let Some(e) = err_of(&res) {
                    return Err(format!("cannot load {}: {}",
                                       target_name, e));
                }
            } else {
                return Err(format!(
                    "world '{}' is not loaded (/mw load {})",
                    target_name, target_name));
            }
        }

        let from_world = self.current_world(ctx, player);
        let from_group = from_world.as_deref().map(|w| self.group_of(w));
        let to_group = self.group_of(&target_name);
        let swap = self.separate()
            && from_group.as_deref() != Some(to_group.as_str());

        if swap {
            if let Some(group) = &from_group {
                self.save_inventory(ctx, player, group)?;
            }
        }

        let mut args = json!({"player": player, "world": target_name});
        if let Some((x, y, z)) = coords {
            args["x"] = json!(x);
            args["y"] = json!(y);
            args["z"] = json!(z);
        }
        let res = ctx.host_call("worlds.teleport", args);
        if let Some(e) = err_of(&res) {
            return Err(e);
        }

        if swap {
            self.restore_inventory(ctx, player, &to_group);
        }
        if self.cfg_bool("apply_world_gamemode", true) {
            if let Some(mode) = target.get("gamemode")
                .and_then(gamemode_id)
            {
                ctx.host_call("player.set_gamemode", json!({
                    "player": player, "gamemode": mode}));
            }
        }
        self.player_world.insert(player.to_lowercase(),
                                 target_name.clone());
        self.save_last_world(ctx, player, &target_name);
        Ok(target_name)
    }

    fn world_line(&self, w: &Json) -> String {
        format!(
            "{}§a{}§r [{}] gen={} mode={} diff={} pvp={} \
             players={} spawn=({}){}",
            if b(w, "main") { "§e★ " } else { "" },
            s(w, "name"),
            if b(w, "loaded") { "loaded" } else { "unloaded" },
            s(w, "generator"),
            s(w, "gamemode"),
            s(w, "difficulty"),
            if b(w, "pvp") { "on" } else { "off" },
            player_count(w),
            spawn_str(w),
            if b(w, "autoload") { " autoload" } else { "" },
        )
    }

    fn help_text(&self, admin: bool) -> String {
        let mut lines = vec![
            "§6MultiWorld commands:".to_string(),
            "/mw list — list worlds".into(),
            "/mw tp <world> [player] — teleport to a world's spawn".into(),
            "/mw spawn <world> — go to a world's spawn".into(),
            "/mw form — pick a world from a form".into(),
            "/mw who <world> — players in a world".into(),
            "/mw where [player] — which world someone is in".into(),
            "/mw info <world> — world details".into(),
        ];
        if admin {
            lines.extend([
                "/mw create <name> [generator] [seed] \
                 [gamemode=..] [difficulty=..] [pvp=true|false] \
                 [autoload=true|false]".into(),
                "  generators: normal flat void nether end".into(),
                "/mw load <name> | /mw unload <name> [force]".into(),
                "/mw delete <name> (then /mw delete <name> confirm)".into(),
                "/mw clone <from> <to>".into(),
                "/mw import <name> [source] — import a Bedrock \
                 world (.mcworld/.zip in imports/, or a world \
                 folder in worlds/)".into(),
                "/mw import-main <source> — replace the main \
                 world (confirm step, backup, restart)".into(),
                "/mw set <world> <gamemode|difficulty|pvp|autoload> <value>".into(),
                "/mw setspawn [world] — set spawn to your position".into(),
                "/mw portal create <name> <target_world> [radius]".into(),
                "/mw portal list | /mw portal remove <name>".into(),
                "/mw reload — re-read config.toml".into(),
            ]);
        }
        lines.join("\n")
    }
}

// ---------------------------------------------------------------------------
// Plugin trait
// ---------------------------------------------------------------------------

impl Plugin for MultiWorld {
    const EVENTS: &'static [EventSpec] = &[
        EventSpec::after("player.join"),
        EventSpec::after("player.quit"),
        EventSpec::after("player.respawn"),
        // Portal trigger. Fires when block coords change;
        // the handler itself does no host calls unless a
        // portal is actually hit.
        EventSpec::before("player.move"),
        EventSpec::after("form.response"),
    ];

    const COMMANDS: &'static [CommandSpec] = &[
        CommandSpec::new("mw",
            "MultiWorld: manage and travel between worlds (/mw help)")
            .permission("multiworld.use")
            .params(&["args:message:optional"]),
    ];

    fn on_load(&mut self, ctx: &mut Context) {
        self.bootstrap(ctx);
    }

    fn on_enable(&mut self, ctx: &mut Context) {
        self.ensure_config(ctx);
        self.config = ctx.config();
        self.refresh_portals(ctx);
        match self.worlds(ctx) {
            Ok(worlds) => {
                let main = worlds.iter().find(|w| b(w, "main"))
                    .map(|w| s(w, "name")).unwrap_or_default();
                // Players already online are assumed to be in
                // the main world until we see them move/tp.
                let online = ctx.host_call("players.list", json!({}));
                if let Some(list) = online.get("players")
                    .and_then(|p| p.as_array())
                {
                    for p in list {
                        let name = match p {
                            Json::String(n) => n.clone(),
                            other => s(other, "name"),
                        };
                        if !name.is_empty() && !main.is_empty() {
                            self.player_world
                                .insert(name.to_lowercase(), main.clone());
                        }
                    }
                }
                ctx.info(&format!(
                    "multiworld enabled: {} world(s), {} portal(s), \
                     separate inventories {}",
                    worlds.len(), self.portals.len(),
                    if self.separate() { "on" } else { "off" }));
            }
            Err(e) => ctx.log("warn", &format!(
                "multiworld enabled but worlds.list failed: {} \
                 (core worlds.* host calls not available yet?)", e)),
        }
        ctx.register_service("multiworld", "1.0.0", 0);
    }

    fn on_join(&mut self, ctx: &mut Context, e: &mut JoinEvent) {
        self.ensure_config(ctx);
        let player = e.player.name.clone();
        if player.is_empty() || player == "CONSOLE" {
            return;
        }
        let join_world = self.current_world(ctx, &player);
        let last_world = self.last_world_of(ctx, &player);
        // The inventory the server restored belongs to the
        // group they logged out in. If they spawn into a
        // different group, park it and restore that group's.
        if self.separate() {
            if let (Some(join_w), Some(last_w)) =
                (&join_world, &last_world)
            {
                let join_group = self.group_of(join_w);
                let last_group = self.group_of(last_w);
                if join_group != last_group {
                    match self.save_inventory(ctx, &player, &last_group) {
                        Ok(()) => self.restore_inventory(
                            ctx, &player, &join_group),
                        Err(err) => ctx.log("warn", &format!(
                            "multiworld: join inventory swap for {} \
                             skipped: {}", player, err)),
                    }
                }
            }
        }
        if let Some(w) = join_world {
            self.player_world.insert(player.to_lowercase(), w.clone());
            self.save_last_world(ctx, &player, &w);
        }
    }

    fn on_event(&mut self, ctx: &mut Context, e: &mut GenericEvent) {
        self.ensure_config(ctx);
        match e.name.as_str() {
            "player.quit" => {
                let player = e.player().name;
                if player.is_empty() {
                    return;
                }
                if self.separate() {
                    if let Some(world) = self.player_world
                        .get(&player.to_lowercase()).cloned()
                    {
                        let group = self.group_of(&world);
                        if let Err(err) =
                            self.save_inventory(ctx, &player, &group)
                        {
                            ctx.log("warn", &format!(
                                "multiworld: quit inventory save \
                                 for {} skipped: {}", player, err));
                        }
                    }
                }
                self.player_world.remove(&player.to_lowercase());
                self.portal_cooldown.remove(&player.to_lowercase());
            }
            "player.respawn" => {
                // Only trust explicit live data here; respawn
                // world rules belong to the core.
                let player = e.player().name;
                if !player.is_empty() {
                    if let Some(w) = self.detect_world(ctx, &player) {
                        self.player_world
                            .insert(player.to_lowercase(), w);
                    }
                }
            }
            "form.response" => self.on_form_response(ctx, e),
            "player.move" => self.on_move(ctx, e),
            _ => {}
        }
    }

    fn on_command(&mut self, ctx: &mut Context, cmd: &CommandContext)
        -> Result<String, String>
    {
        self.ensure_config(ctx);
        // One /mw command; the rest of the line arrives as
        // the `message` param, subcommands parsed here.
        let line = cmd.args.join(" ");
        let parts: Vec<&str> = line.split_whitespace().collect();
        let sub = parts.first().map(|p| p.to_lowercase())
            .unwrap_or_else(|| "help".into());
        let args: Vec<&str> = parts.iter().skip(1).cloned().collect();
        let sender = &cmd.sender;
        let console = sender.name == "CONSOLE";

        let allow_list = self.cfg_bool("allow_player_list", true);
        let allow_tp = self.cfg_bool("allow_player_tp", true);
        let allow_form = self.cfg_bool("allow_player_form", true);

        match sub.as_str() {
            "help" | "?" => {
                let admin = self.can(ctx, sender,
                                     "multiworld.admin", None);
                Ok(self.help_text(admin))
            }
            "list" | "ls" => {
                if !self.can(ctx, sender, "multiworld.list",
                             Some(allow_list)) {
                    return Ok(self.no_perm());
                }
                let mut worlds = self.worlds(ctx)
                    .map_err(|e| self.msg("error", "§c{error}",
                                          &[("error", &e)]))?;
                worlds.sort_by(|wa, wb| {
                    b(wb, "main").cmp(&b(wa, "main"))
                        .then(s(wa, "name").cmp(&s(wb, "name")))
                });
                if worlds.is_empty() {
                    return Ok(self.msg("error", "§c{error}",
                        &[("error", "no worlds (core returned none)")]));
                }
                let mut out = format!("§6Worlds ({})§r", worlds.len());
                for w in &worlds {
                    out.push('\n');
                    out.push_str(&self.world_line(w));
                }
                Ok(out)
            }
            "create" => {
                if !self.can(ctx, sender, "multiworld.create", None) {
                    return Ok(self.no_perm());
                }
                let Some(name) = args.first() else {
                    return Ok("Usage: /mw create <name> [generator] \
                               [seed] [key=value...]".into());
                };
                if !valid_world_name(name) {
                    return Ok(self.msg("error", "§c{error}", &[("error",
                        "world name must be [A-Za-z0-9_-], max 64")]));
                }
                let mut req = json!({
                    "name": name,
                    "gamemode": self.cfg_str(
                        "default_gamemode", "survival"),
                    "difficulty": self.cfg_str(
                        "default_difficulty", "normal"),
                    "pvp": self.cfg_bool("default_pvp", true),
                    "autoload": self.cfg_bool(
                        "default_autoload", true),
                });
                let mut generator = self.cfg_str(
                    "default_generator", "normal");
                for tok in &args[1..] {
                    if let Some((k, v)) = tok.split_once('=') {
                        match k.to_lowercase().as_str() {
                            "gamemode" | "difficulty" =>
                                req[k.to_lowercase()] = json!(v),
                            "pvp" | "autoload" =>
                                req[k.to_lowercase()] =
                                    json!(v.eq_ignore_ascii_case("true")),
                            "seed" => req["seed"] =
                                v.parse::<i64>().map(|n| json!(n))
                                    .unwrap_or_else(|_| json!(v)),
                            "generator" => generator = v.to_string(),
                            other => return Ok(self.msg(
                                "error", "§c{error}", &[("error",
                                &format!("unknown option '{}'", other))])),
                        }
                    } else if GENERATORS.contains(
                        &tok.to_lowercase().as_str())
                    {
                        generator = tok.to_lowercase();
                    } else if req.get("seed").is_none() {
                        req["seed"] = tok.parse::<i64>()
                            .map(|n| json!(n))
                            .unwrap_or_else(|_| json!(tok));
                    } else {
                        return Ok(format!(
                            "Usage: /mw create <name> [generator] \
                             [seed] [key=value...] (bad token '{}')",
                            tok));
                    }
                }
                if !GENERATORS.contains(&generator.as_str()) {
                    return Ok(self.msg("error", "§c{error}", &[("error",
                        &format!("generator must be one of: {}",
                                 GENERATORS.join(", ")))]));
                }
                req["generator"] = json!(generator);
                let res = ctx.host_call("worlds.create", req);
                match err_of(&res) {
                    Some(e) => Ok(self.msg("error", "§c{error}",
                                           &[("error", &e)])),
                    None => Ok(self.msg("created",
                        "World §a{world}§r created.",
                        &[("world", name)])),
                }
            }
            "load" | "unload" => {
                let node = if sub == "load" {
                    "multiworld.load"
                } else {
                    "multiworld.unload"
                };
                if !self.can(ctx, sender, node, None) {
                    return Ok(self.no_perm());
                }
                let Some(name) = args.first() else {
                    return Ok(format!("Usage: /mw {} <name>{}", sub,
                        if sub == "unload" { " [force]" } else { "" }));
                };
                let res = if sub == "load" {
                    ctx.host_call("worlds.load", json!({"name": name}))
                } else {
                    let force = args.get(1)
                        .map(|a| a.eq_ignore_ascii_case("force"))
                        .unwrap_or(false);
                    ctx.host_call("worlds.unload",
                                  json!({"name": name, "force": force}))
                };
                match err_of(&res) {
                    Some(e) => Ok(self.msg("error", "§c{error}",
                                           &[("error", &e)])),
                    None => Ok(self.msg(
                        if sub == "load" { "loaded" } else { "unloaded" },
                        if sub == "load" {
                            "World §a{world}§r loaded."
                        } else {
                            "World §a{world}§r unloaded."
                        },
                        &[("world", name)])),
                }
            }
            "delete" | "remove" => {
                if !self.can(ctx, sender, "multiworld.delete", None) {
                    return Ok(self.no_perm());
                }
                let Some(name) = args.first() else {
                    return Ok("Usage: /mw delete <name> \
                               (then /mw delete <name> confirm)".into());
                };
                let world = self.find_world(ctx, name)
                    .map_err(|e| e)?;
                let Some(world) = world else {
                    return Ok(self.msg("world_not_found",
                        "§cWorld '{world}' does not exist.",
                        &[("world", name)]));
                };
                if b(&world, "main") {
                    return Ok(self.msg("error", "§c{error}", &[("error",
                        "the main world cannot be deleted")]));
                }
                let confirmed = args.get(1)
                    .map(|a| a.eq_ignore_ascii_case("confirm"))
                    .unwrap_or(false);
                let key = sender.name.to_lowercase();
                let pending_ok = self.delete_pending.get(&key)
                    .map(|(w, when)| {
                        w.eq_ignore_ascii_case(name)
                            && now_ms() - when < 60_000
                    }).unwrap_or(false);
                if !confirmed || !pending_ok {
                    self.delete_pending
                        .insert(key, (name.to_string(), now_ms()));
                    return Ok(self.msg("delete_confirm",
                        "§cThis permanently deletes world '{world}' \
                         ({count} player(s) inside). Run \
                         /mw delete {world} confirm within 60s.",
                        &[("world", name),
                          ("count", &player_count(&world).to_string())]));
                }
                self.delete_pending.remove(&key);
                let res = ctx.host_call("worlds.delete",
                                        json!({"name": name}));
                match err_of(&res) {
                    Some(e) => Ok(self.msg("error", "§c{error}",
                                           &[("error", &e)])),
                    None => Ok(self.msg("deleted",
                        "World §a{world}§r deleted.",
                        &[("world", name)])),
                }
            }
            "clone" => {
                if !self.can(ctx, sender, "multiworld.clone", None) {
                    return Ok(self.no_perm());
                }
                let (Some(from), Some(to)) = (args.first(), args.get(1))
                else {
                    return Ok("Usage: /mw clone <from> <to>".into());
                };
                if !valid_world_name(to) {
                    return Ok(self.msg("error", "§c{error}", &[("error",
                        "world name must be [A-Za-z0-9_-], max 64")]));
                }
                let res = ctx.host_call("worlds.clone",
                                        json!({"from": from, "to": to}));
                match err_of(&res) {
                    Some(e) => Ok(self.msg("error", "§c{error}",
                                           &[("error", &e)])),
                    None => Ok(self.msg("cloned",
                        "World §a{world}§r cloned to §a{name}§r.",
                        &[("world", from), ("name", to)])),
                }
            }
            "import" => {
                if !self.can(ctx, sender, "multiworld.import", None) {
                    return Ok(self.no_perm());
                }
                let Some(name) = args.first() else {
                    return Ok("Usage: /mw import <name> [source] \
                               — source is a .mcworld/.zip file \
                               or world folder name in imports/ \
                               or worlds/ (default: guessed from \
                               <name>)".into());
                };
                if !valid_world_name(name) {
                    return Ok(self.msg("error", "§c{error}", &[("error",
                        "world name must be [A-Za-z0-9_-], max 64")]));
                }
                let mut req = json!({"name": name});
                if let Some(source) = args.get(1) {
                    req["source"] = json!(source);
                }
                let res = ctx.host_call("worlds.import", req);
                match err_of(&res) {
                    Some(e) => Ok(self.msg("error", "§c{error}",
                                           &[("error", &e)])),
                    None => Ok(self.msg("importing",
                        "§e{error}",
                        &[("error", &s(&res, "message"))]))
                }
            }
            "import-main" | "import_main" => {
                if !self.can(ctx, sender,
                             "multiworld.import_main", None) {
                    return Ok(self.no_perm());
                }
                let Some(source) = args.first() else {
                    return Ok("Usage: /mw import-main <source> \
                               (then /mw import-main <source> \
                               confirm) — source is a \
                               .mcworld/.zip or world folder in \
                               imports/ or worlds/".into());
                };
                let confirmed = args.get(1)
                    .map(|a| a.eq_ignore_ascii_case("confirm"))
                    .unwrap_or(false);
                let key = sender.name.to_lowercase();
                let pending_ok = self.import_main_pending
                    .get(&key)
                    .map(|(src, when)| {
                        src == source
                            && now_ms() - when < 60_000
                    }).unwrap_or(false);
                if !confirmed || !pending_ok {
                    // Ask the core for the warning text
                    // (nothing is converted or touched).
                    let res = ctx.host_call(
                        "worlds.import_main",
                        json!({"source": source}));
                    if let Some(e) = err_of(&res) {
                        return Ok(self.msg("error", "§c{error}",
                                           &[("error", &e)]));
                    }
                    self.import_main_pending.insert(
                        key, (source.to_string(),
                              now_ms()));
                    return Ok(self.msg("import_main_confirm",
                        "§c{error} Run §f/mw import-main \
                         {name} confirm§c within 60s.",
                        &[("error", &s(&res, "warning")),
                          ("name", source)]));
                }
                self.import_main_pending.remove(&key);
                let res = ctx.host_call(
                    "worlds.import_main",
                    json!({"source": source, "confirm": true}));
                match err_of(&res) {
                    Some(e) => Ok(self.msg("error", "§c{error}",
                                           &[("error", &e)])),
                    None => Ok(self.msg("import_main_staged",
                        "§e{error}",
                        &[("error", &s(&res, "message"))])),
                }
            }
            "tp" | "teleport" | "spawn" => {
                if !self.can(ctx, sender, "multiworld.tp",
                             Some(allow_tp)) {
                    return Ok(self.no_perm());
                }
                let Some(name) = args.first() else {
                    return Ok(format!(
                        "Usage: /mw {} <world> [player]", sub));
                };
                let target_player = match args.get(1) {
                    Some(p) => {
                        if !p.eq_ignore_ascii_case(&sender.name)
                            && !self.can(ctx, sender,
                                         "multiworld.tp.others", None)
                        {
                            return Ok(self.no_perm());
                        }
                        p.to_string()
                    }
                    None if console => {
                        return Ok(self.msg("console_only_player",
                            "§cConsole must name a player.", &[]));
                    }
                    None => sender.name.clone(),
                };
                let world = self.find_world(ctx, name)
                    .map_err(|e| e)?;
                let Some(world) = world else {
                    return Ok(self.msg("world_not_found",
                        "§cWorld '{world}' does not exist.",
                        &[("world", name)]));
                };
                // No coords: core teleports to the world spawn.
                match self.teleport_player(ctx, &target_player,
                                           &world, None) {
                    Ok(w) => {
                        if target_player
                            .eq_ignore_ascii_case(&sender.name)
                        {
                            Ok(self.msg("teleported",
                                "Teleported to §a{world}§r.",
                                &[("world", &w)]))
                        } else {
                            Ok(self.msg("teleported_other",
                                "Teleported §a{player}§r to \
                                 §a{world}§r.",
                                &[("player", &target_player),
                                  ("world", &w)]))
                        }
                    }
                    Err(e) => Ok(self.msg("error", "§c{error}",
                                          &[("error", &e)])),
                }
            }
            "setspawn" => {
                if !self.can(ctx, sender, "multiworld.setspawn", None) {
                    return Ok(self.no_perm());
                }
                if console {
                    return Ok(self.msg("error", "§c{error}", &[("error",
                        "setspawn needs a player position; \
                         run it in game")]));
                }
                let world_name = match args.first() {
                    Some(n) => n.to_string(),
                    None => match self.current_world(ctx, &sender.name) {
                        Some(w) => w,
                        None => return Ok(self.msg("error", "§c{error}",
                            &[("error",
                              "cannot tell your current world; \
                               use /mw setspawn <world>")])),
                    },
                };
                let (x, y, z) = sender.position;
                let res = ctx.host_call("worlds.set", json!({
                    "name": world_name, "key": "spawn",
                    "value": [x, y, z]}));
                let res = if err_of(&res).is_some() {
                    // Spawn is [x,y,z] in worlds.list; if the
                    // core wants an object instead, retry once.
                    ctx.host_call("worlds.set", json!({
                        "name": world_name, "key": "spawn",
                        "value": {"x": x, "y": y, "z": z}}))
                } else {
                    res
                };
                match err_of(&res) {
                    Some(e) => Ok(self.msg("error", "§c{error}",
                                           &[("error", &e)])),
                    None => Ok(self.msg("spawn_set",
                        "Spawn of §a{world}§r set to your position.",
                        &[("world", &world_name)])),
                }
            }
            "info" => {
                if !self.can(ctx, sender, "multiworld.info",
                             Some(allow_list)) {
                    return Ok(self.no_perm());
                }
                let Some(name) = args.first() else {
                    return Ok("Usage: /mw info <world>".into());
                };
                let mut info = ctx.host_call("worlds.info",
                                             json!({"name": name}));
                if err_of(&info).is_some() || info.get("name").is_none() {
                    match self.find_world(ctx, name).map_err(|e| e)? {
                        Some(w) => info = w,
                        None => return Ok(self.msg("world_not_found",
                            "§cWorld '{world}' does not exist.",
                            &[("world", name)])),
                    }
                }
                let mut out = self.world_line(&info);
                out.push_str(&format!(
                    "\nseed={} group={} (inventory)",
                    s(&info, "seed"),
                    self.group_of(&s(&info, "name"))));
                if let Some(names) = player_names(&info) {
                    out.push_str(&format!(
                        "\nplayers online: {}",
                        if names.is_empty() {
                            "none".into()
                        } else {
                            names.join(", ")
                        }));
                }
                Ok(out)
            }
            "set" => {
                if !self.can(ctx, sender, "multiworld.set", None) {
                    return Ok(self.no_perm());
                }
                let (Some(name), Some(key), Some(value)) =
                    (args.first(), args.get(1), args.get(2))
                else {
                    return Ok("Usage: /mw set <world> \
                        <gamemode|difficulty|pvp|autoload> <value>"
                        .into());
                };
                let key = key.to_lowercase();
                if !SET_KEYS.contains(&key.as_str()) {
                    return Ok(self.msg("error", "§c{error}", &[("error",
                        &format!("key must be one of: {} \
                                  (spawn: /mw setspawn)",
                                 SET_KEYS.join(", ")))]));
                }
                let value_json = match key.as_str() {
                    "pvp" | "autoload" => match value
                        .to_lowercase().as_str()
                    {
                        "true" | "on" | "yes" | "1" => json!(true),
                        "false" | "off" | "no" | "0" => json!(false),
                        _ => return Ok(self.msg("error", "§c{error}",
                            &[("error", "value must be true or false")])),
                    },
                    _ => json!(value.to_lowercase()),
                };
                let res = ctx.host_call("worlds.set", json!({
                    "name": name, "key": key, "value": value_json}));
                match err_of(&res) {
                    Some(e) => Ok(self.msg("error", "§c{error}",
                                           &[("error", &e)])),
                    None => Ok(self.msg("set_done",
                        "§a{world}§r: {name} = {count}.",
                        &[("world", name), ("name", &key),
                          ("count", value)])),
                }
            }
            "who" => {
                if !self.can(ctx, sender, "multiworld.who",
                             Some(allow_list)) {
                    return Ok(self.no_perm());
                }
                let Some(name) = args.first() else {
                    return Ok("Usage: /mw who <world>".into());
                };
                let world = self.find_world(ctx, name)
                    .map_err(|e| e)?;
                let Some(world) = world else {
                    return Ok(self.msg("world_not_found",
                        "§cWorld '{world}' does not exist.",
                        &[("world", name)]));
                };
                let info = ctx.host_call("worlds.info",
                                         json!({"name": name}));
                let names = player_names(&info)
                    .or_else(|| player_names(&world));
                match names {
                    Some(names) => Ok(format!(
                        "§6{}§r ({}): {}", s(&world, "name"),
                        names.len(),
                        if names.is_empty() {
                            "nobody".into()
                        } else {
                            names.join(", ")
                        })),
                    None => {
                        // Core gives only a count; fall back to
                        // who this plugin has tracked there.
                        let tracked: Vec<String> = self.player_world
                            .iter()
                            .filter(|(_, w)| w.eq_ignore_ascii_case(name))
                            .map(|(p, _)| p.clone()).collect();
                        Ok(format!(
                            "§6{}§r: {} player(s) (core reports a \
                             count only; tracked by MultiWorld: {})",
                            s(&world, "name"), player_count(&world),
                            if tracked.is_empty() {
                                "none".into()
                            } else {
                                tracked.join(", ")
                            }))
                    }
                }
            }
            "where" => {
                if !self.can(ctx, sender, "multiworld.who",
                             Some(allow_list)) {
                    return Ok(self.no_perm());
                }
                let player = args.first().map(|p| p.to_string())
                    .unwrap_or_else(|| sender.name.clone());
                match self.current_world(ctx, &player) {
                    Some(w) => Ok(format!(
                        "§a{}§r is in §a{}§r (inventory group: {})",
                        player, w, self.group_of(&w))),
                    None => Ok(self.msg("error", "§c{error}", &[("error",
                        &format!("cannot tell which world {} is in",
                                 player))])),
                }
            }
            "form" | "gui" | "menu" => {
                if console {
                    return Ok(self.msg("error", "§c{error}", &[("error",
                        "forms are in-game only")]));
                }
                if !self.can(ctx, sender, "multiworld.form",
                             Some(allow_form && allow_tp)) {
                    return Ok(self.no_perm());
                }
                let worlds = self.worlds(ctx).map_err(|e| e)?;
                if worlds.is_empty() {
                    return Ok(self.msg("error", "§c{error}",
                        &[("error", "no worlds")]));
                }
                let current = self.current_world(ctx, &sender.name)
                    .unwrap_or_else(|| "?".into());
                let names: Vec<String> =
                    worlds.iter().map(|w| s(w, "name")).collect();
                let buttons: Vec<String> = worlds.iter().map(|w| {
                    format!("{}{} ({} players)",
                        s(w, "name"),
                        if b(w, "loaded") { "" } else { " §7[unloaded]§r" },
                        player_count(w))
                }).collect();
                let button_refs: Vec<&str> =
                    buttons.iter().map(|b| b.as_str()).collect();
                let title = self.msg("form_title",
                                     "Travel to a world", &[]);
                let content = self.msg("form_content",
                    "You are in §a{world}§r. Pick a destination:",
                    &[("world", &current)]);
                let form_id = ctx.send_simple_form(
                    sender, &title, &content, &button_refs);
                if form_id == 0 {
                    return Ok(self.msg("error", "§c{error}", &[("error",
                        "could not open the form")]));
                }
                self.pending_forms
                    .insert(form_id, (sender.name.clone(), names));
                Ok(String::new())
            }
            "portal" => self.portal_command(ctx, sender, &args),
            "reload" => {
                if !self.can(ctx, sender, "multiworld.reload", None) {
                    return Ok(self.no_perm());
                }
                self.config = ctx.config();
                self.refresh_portals(ctx);
                Ok(self.msg("reloaded",
                            "MultiWorld config reloaded.", &[]))
            }
            other => Ok(format!(
                "Unknown subcommand '{}'. /mw help lists them all.",
                other)),
        }
    }

    fn on_service(&mut self, ctx: &mut Context, method: &str,
                  payload: Json) -> Json {
        self.ensure_config(ctx);
        match method {
            "worlds" | "list" => {
                ctx.host_call("worlds.list", json!({}))
            }
            "teleport" => {
                let player = s(&payload, "player");
                let world_name = s(&payload, "world");
                if player.is_empty() || world_name.is_empty() {
                    return json!({"error":
                        "needs {player, world}"});
                }
                match self.find_world(ctx, &world_name) {
                    Ok(Some(world)) => match self.teleport_player(
                        ctx, &player, &world, None)
                    {
                        Ok(w) => json!({"ok": true, "world": w}),
                        Err(e) => json!({"error": e}),
                    },
                    Ok(None) => json!({"error": format!(
                        "world '{}' does not exist", world_name)}),
                    Err(e) => json!({"error": e}),
                }
            }
            _ => json!({"error": format!(
                "unknown method '{}' (worlds|teleport)", method)}),
        }
    }
}

// ---------------------------------------------------------------------------
// Portals + form responses
// ---------------------------------------------------------------------------

impl MultiWorld {
    fn portal_command(&mut self, ctx: &mut Context,
                      sender: &PlayerRef, args: &[&str])
        -> Result<String, String>
    {
        let sub = args.first().map(|a| a.to_lowercase())
            .unwrap_or_else(|| "list".into());
        match sub.as_str() {
            "list" => {
                if !self.can(ctx, sender, "multiworld.portal",
                             Some(self.cfg_bool("allow_player_list", true)))
                {
                    return Ok(self.no_perm());
                }
                if self.portals.is_empty() {
                    return Ok("No portals. Create one: \
                               /mw portal create <name> <target_world>"
                        .into());
                }
                let mut out = format!("§6Portals ({})§r",
                                      self.portals.len());
                for p in &self.portals {
                    out.push_str(&format!(
                        "\n§a{}§r: {} ({}, {}, {}) r={} -> {} [{}]",
                        s(p, "name"), s(p, "world"),
                        p.get("x").and_then(|v| v.as_f64()).unwrap_or(0.0),
                        p.get("y").and_then(|v| v.as_f64()).unwrap_or(0.0),
                        p.get("z").and_then(|v| v.as_f64()).unwrap_or(0.0),
                        p.get("radius").and_then(|v| v.as_f64())
                            .unwrap_or(1.5),
                        s(p, "target_world"), s(p, "source")));
                }
                Ok(out)
            }
            "create" => {
                if !self.can(ctx, sender, "multiworld.portal", None) {
                    return Ok(self.no_perm());
                }
                if sender.name == "CONSOLE" {
                    return Ok(self.msg("error", "§c{error}", &[("error",
                        "portal create uses your position; \
                         run it in game")]));
                }
                let (Some(name), Some(target)) =
                    (args.get(1), args.get(2))
                else {
                    return Ok("Usage: /mw portal create <name> \
                               <target_world> [radius]".into());
                };
                if self.find_world(ctx, target)
                    .map_err(|e| e)?.is_none()
                {
                    return Ok(self.msg("world_not_found",
                        "§cWorld '{world}' does not exist.",
                        &[("world", target)]));
                }
                if self.portals.iter().any(|p| s(p, "name")
                    .eq_ignore_ascii_case(name))
                {
                    return Ok(self.msg("error", "§c{error}", &[("error",
                        &format!("portal '{}' already exists", name))]));
                }
                let default_radius = self.config
                    .get("portal_default_radius")
                    .and_then(|v| v.as_f64()).unwrap_or(1.5);
                let radius = args.get(3)
                    .and_then(|r| r.parse::<f64>().ok())
                    .unwrap_or(default_radius).clamp(0.5, 16.0);
                let world = self.current_world(ctx, &sender.name)
                    .unwrap_or_default();
                let (x, y, z) = sender.position;
                let mut stored = self.stored_portals(ctx);
                stored.push(json!({
                    "name": name, "world": world,
                    "x": x, "y": y, "z": z, "radius": radius,
                    "target_world": target,
                }));
                self.save_stored_portals(ctx, &stored);
                self.refresh_portals(ctx);
                Ok(self.msg("portal_created",
                    "Portal §a{name}§r created -> §a{world}§r.",
                    &[("name", name), ("world", target)]))
            }
            "remove" | "delete" => {
                if !self.can(ctx, sender, "multiworld.portal", None) {
                    return Ok(self.no_perm());
                }
                let Some(name) = args.get(1) else {
                    return Ok("Usage: /mw portal remove <name>".into());
                };
                let mut stored = self.stored_portals(ctx);
                let before = stored.len();
                stored.retain(|p| !s(p, "name")
                    .eq_ignore_ascii_case(name));
                if stored.len() == before {
                    let in_config = self.portals.iter().any(|p| {
                        s(p, "name").eq_ignore_ascii_case(name)
                            && s(p, "source") == "config"
                    });
                    return Ok(self.msg("error", "§c{error}", &[("error",
                        if in_config {
                            "that portal is defined in config.toml; \
                             remove it there and /mw reload"
                        } else {
                            "no such portal"
                        })]));
                }
                self.save_stored_portals(ctx, &stored);
                self.refresh_portals(ctx);
                Ok(self.msg("portal_removed",
                    "Portal §a{name}§r removed.",
                    &[("name", name)]))
            }
            _ => Ok("Usage: /mw portal \
                     <create <name> <target_world> [radius]|list|\
                     remove <name>>".into()),
        }
    }

    fn on_form_response(&mut self, ctx: &mut Context,
                        e: &mut GenericEvent) {
        let form_id = e.data.get("form_id")
            .and_then(|f| f.as_u64()).unwrap_or(0);
        let Some((player, worlds)) = self.pending_forms.remove(&form_id)
        else {
            return; // not ours / already answered
        };
        if b(&e.data, "closed") {
            return;
        }
        let responder = e.player().name;
        if !responder.is_empty()
            && !responder.eq_ignore_ascii_case(&player)
        {
            return;
        }
        let Some(idx) = e.data.get("response")
            .and_then(|r| r.as_u64())
        else {
            return;
        };
        let Some(world_name) = worlds.get(idx as usize).cloned() else {
            return;
        };
        let pref = PlayerRef { name: player.clone(), ..Default::default() };
        match self.find_world(ctx, &world_name) {
            Ok(Some(world)) => {
                match self.teleport_player(ctx, &player, &world, None) {
                    Ok(w) => {
                        let text = self.msg("teleported",
                            "Teleported to §a{world}§r.",
                            &[("world", &w)]);
                        ctx.send_message(&pref, &text);
                    }
                    Err(err) => {
                        let text = self.msg("error", "§c{error}",
                                            &[("error", &err)]);
                        ctx.send_message(&pref, &text);
                    }
                }
            }
            _ => {
                let text = self.msg("world_not_found",
                    "§cWorld '{world}' does not exist.",
                    &[("world", &world_name)]);
                ctx.send_message(&pref, &text);
            }
        }
    }

    /// player.move before-event: walk-in portal check.
    /// Pure local math against the cached portal list — no
    /// host calls unless a portal actually triggers. The
    /// event carries no world name, so a portal with a
    /// `world` set only triggers for players this plugin
    /// tracks in that world (teleports/portals/join keep the
    /// map current; an outside teleport can desync it until
    /// the next /mw tp).
    fn on_move(&mut self, ctx: &mut Context, e: &mut GenericEvent) {
        if self.portals.is_empty()
            || !self.cfg_bool("portals_enabled", true)
        {
            return;
        }
        let player = e.player().name;
        if player.is_empty() {
            return;
        }
        let cooldown = self.config
            .get("portal_cooldown_seconds")
            .and_then(|v| v.as_f64()).unwrap_or(3.0);
        if let Some(last) = self.portal_cooldown
            .get(&player.to_lowercase())
        {
            if ((now_ms() - *last) as f64) < cooldown.max(0.0) * 1000.0 {
                return;
            }
        }
        let Some(to) = e.data.get("to_position")
            .and_then(pos_of)
            .or_else(|| e.data.get("position").and_then(pos_of))
        else {
            return;
        };
        let tracked = self.player_world
            .get(&player.to_lowercase()).cloned();
        let hit = self.portals.iter().find(|p| {
            let portal_world = s(p, "world");
            if !portal_world.is_empty() {
                match &tracked {
                    Some(w) if w.eq_ignore_ascii_case(&portal_world)
                        => {}
                    _ => return false,
                }
            }
            let (px, py, pz) = (
                p.get("x").and_then(|v| v.as_f64()).unwrap_or(0.0),
                p.get("y").and_then(|v| v.as_f64()).unwrap_or(0.0),
                p.get("z").and_then(|v| v.as_f64()).unwrap_or(0.0),
            );
            let radius = p.get("radius")
                .and_then(|v| v.as_f64()).unwrap_or(1.5);
            let (dx, dy, dz) = (to.0 - px, to.1 - py, to.2 - pz);
            dx * dx + dy * dy + dz * dz <= radius * radius
        }).cloned();
        let Some(portal) = hit else { return };
        let target_name = s(&portal, "target_world");
        if target_name.is_empty() {
            return;
        }
        // Stamp the cooldown before teleporting so the move
        // events of the arrival cannot bounce straight back.
        self.portal_cooldown
            .insert(player.to_lowercase(), now_ms());
        let coords = match (portal.get("tx"), portal.get("ty"),
                            portal.get("tz")) {
            (Some(x), Some(y), Some(z)) => Some((
                x.as_f64().unwrap_or(0.0),
                y.as_f64().unwrap_or(0.0),
                z.as_f64().unwrap_or(0.0))),
            _ => None,
        };
        let pref = PlayerRef { name: player.clone(), ..Default::default() };
        match self.find_world(ctx, &target_name) {
            Ok(Some(world)) => {
                match self.teleport_player(ctx, &player, &world, coords) {
                    Ok(w) => {
                        if self.cfg_bool("portal_message", true) {
                            let text = self.msg("teleported",
                                "Teleported to §a{world}§r.",
                                &[("world", &w)]);
                            ctx.send_message(&pref, &text);
                        }
                    }
                    Err(err) => ctx.log("warn", &format!(
                        "multiworld: portal '{}' teleport of {} \
                         failed: {}", s(&portal, "name"), player, err)),
                }
            }
            _ => ctx.log("warn", &format!(
                "multiworld: portal '{}' targets missing world '{}'",
                s(&portal, "name"), target_name)),
        }
    }
}

// Embedded descriptor (manifest + default config, kept in
// sync with velors-plugin.toml + config.default.toml): the
// one compiled file in plugins/ is the whole plugin, native
// (.so/.dll) or WASM (.wasm); the server creates
// plugins/multiworld/ (config.toml + data/) on first load.
export_plugin!(MultiWorld, descriptor = r##"{
  "id": "multiworld",
  "name": "MultiWorld",
  "version": "1.0.0",
  "api": "0.1",
  "authors": [
    "EXBY"
  ],
  "description": "Official multi-world plugin: create/load/unload/clone/delete worlds, teleport + form UI, per-world-group inventories, walk-in portals",
  "capabilities": [
    "chat.send",
    "player.read",
    "player.write",
    "world.read",
    "world.write",
    "ui.forms",
    "kv",
    "config",
    "services",
    "filesystem.data"
  ],
  "commands": [
    {
      "name": "mw",
      "description": "MultiWorld: manage and travel between worlds (/mw help)",
      "usage": "/mw <help|list|create|load|unload|delete|clone|import|import-main|tp|spawn|setspawn|info|set|who|where|form|portal|reload> [args...]",
      "aliases": [
        "multiworld",
        "mv"
      ],
      "permission": "multiworld.use",
      "params": [
        "args:message:optional"
      ]
    }
  ],
  "permissions": {
    "multiworld.use": {
      "default": "everyone"
    },
    "multiworld.list": {
      "default": "op"
    },
    "multiworld.tp": {
      "default": "op"
    },
    "multiworld.tp.others": {
      "default": "op"
    },
    "multiworld.form": {
      "default": "op"
    },
    "multiworld.info": {
      "default": "op"
    },
    "multiworld.who": {
      "default": "op"
    },
    "multiworld.create": {
      "default": "op"
    },
    "multiworld.load": {
      "default": "op"
    },
    "multiworld.unload": {
      "default": "op"
    },
    "multiworld.delete": {
      "default": "op"
    },
    "multiworld.clone": {
      "default": "op"
    },
    "multiworld.set": {
      "default": "op"
    },
    "multiworld.setspawn": {
      "default": "op"
    },
    "multiworld.portal": {
      "default": "op"
    },
    "multiworld.reload": {
      "default": "op"
    },
    "multiworld.import": {
      "default": "op"
    },
    "multiworld.import_main": {
      "default": "op"
    },
    "multiworld.admin": {
      "default": "op",
      "children": [
        "multiworld.use",
        "multiworld.list",
        "multiworld.tp",
        "multiworld.tp.others",
        "multiworld.form",
        "multiworld.info",
        "multiworld.who",
        "multiworld.create",
        "multiworld.load",
        "multiworld.unload",
        "multiworld.delete",
        "multiworld.clone",
        "multiworld.set",
        "multiworld.setspawn",
        "multiworld.portal",
        "multiworld.reload",
        "multiworld.import",
        "multiworld.import_main"
      ]
    }
  },
  "runtime": {
    "event_deadline_ms": 250,
    "wasm_memory_mb": 64
  },
  "default_config": "# MultiWorld (official velors plugin) — config.toml\n#\n# This file is created for you on first load, inside the\n# plugin's own folder:\n#\n#   plugins/multiworld.wasm/.so/.dll <- the single file you install\n#   plugins/multiworld/          <- created automatically\n#     config.toml                <- this file (edit freely)\n#     data/\n#       portals.json             <- portals made in game\n#       inventories/             <- per-world-group inventories\n#       lastworld.json           <- last world of each player\n#\n# Edit, then run /mw reload in game/console (no restart needed\n# for config changes; installing/updating the .so/.dll itself\n# needs a restart).\n\n# ----------------------------------------------------------------\n# Player access\n# ----------------------------------------------------------------\n# Open these subcommands to regular (non-op) players.\n# Permission nodes multiworld.list / multiworld.tp /\n# multiworld.form still work when these are false.\nallow_player_list = true\nallow_player_tp = true\nallow_player_form = true\n\n# ----------------------------------------------------------------\n# Worlds\n# ----------------------------------------------------------------\n# /mw tp (and portals / form) to an unloaded world loads it first.\nauto_load_on_tp = true\n\n# Apply the destination world's gamemode to the player on\n# teleport (in case the core does not do it itself).\napply_world_gamemode = true\n\n# Defaults for /mw create when an option is not given on the\n# command line. generator: normal | flat | void | nether | end\n# gamemode: survival | creative | adventure | spectator\n# difficulty: peaceful | easy | normal | hard\ndefault_generator = \"normal\"\ndefault_gamemode = \"survival\"\ndefault_difficulty = \"normal\"\ndefault_pvp = true\ndefault_autoload = true\n\n# ----------------------------------------------------------------\n# Separate inventories per world group\n# ----------------------------------------------------------------\n# Worlds that share a group share one inventory; a world in no\n# group is its own group. Saved inventories live in\n# data/inventories/<player>__<group>.json inside this plugin's\n# folder. NOTE: item meta/NBT (durability, enchantments, custom\n# names) is not exposed by the plugin API read side, so a\n# swapped stack keeps item id + count only.\nseparate_inventories = true\n# Also swap XP total with the inventory group.\nseparate_xp = true\n# Also swap health/food with the inventory group.\nseparate_health_food = false\n\n# Inventory groups: group name = [worlds sharing one inventory].\n# Example (uncomment and rename to your worlds):\n[inventory_groups]\n# survival = [\"world\", \"world_nether\", \"world_the_end\"]\n# creative = [\"plots\", \"build\"]\n\n# ----------------------------------------------------------------\n# Walk-in portals\n# ----------------------------------------------------------------\n# Master switch for portal triggering (creation still works).\nportals_enabled = true\n# Seconds a player must wait between portal teleports\n# (stops bounce loops when two portals face each other).\nportal_cooldown_seconds = 3\n# Default radius (blocks) for /mw portal create when none given.\nportal_default_radius = 1.5\n# Send the \"teleported\" message when a portal triggers.\nportal_message = true\n\n# Portals defined here: stepping within `radius` blocks of\n# (x,y,z) in `world` teleports the player to `target_world`'s\n# spawn (or to tx/ty/tz when given). Portals can also be created\n# in game with /mw portal create — those are stored in\n# data/portals.json, not here.\n# [[portals]]\n# name = \"to-plots\"\n# world = \"world\"\n# x = 0.5\n# y = 64.0\n# z = 0.5\n# radius = 1.5\n# target_world = \"plots\"\n# tx = 0.5\n# ty = 65.0\n# tz = 0.5\n\n# ----------------------------------------------------------------\n# Messages\n# ----------------------------------------------------------------\n# Placeholders: {world} {player} {name} {error} {count} {group}.\n# Bedrock section-sign colour codes work.\n[messages]\nprefix = \"§6[MultiWorld]§r \"\nno_permission = \"§cYou do not have permission for that.\"\nconsole_only_player = \"§cConsole must name a player: /mw tp <world> <player>\"\nworld_not_found = \"§cWorld '{world}' does not exist. /mw list shows all worlds.\"\nteleported = \"Teleported to §a{world}§r.\"\nteleported_other = \"Teleported §a{player}§r to §a{world}§r.\"\ncreated = \"World §a{world}§r created.\"\nloaded = \"World §a{world}§r loaded.\"\nunloaded = \"World §a{world}§r unloaded.\"\ndeleted = \"World §a{world}§r deleted.\"\ncloned = \"World §a{world}§r cloned to §a{name}§r.\"\nimported = \"World §a{world}§r imported from {name} ({count} chunks). /mw tp {world} to visit it.\"\nimport_main_confirm = \"§c{error} Run §f/mw import-main {name} confirm§c within 60s.\"\nimport_main_staged = \"§e{error}\"\nimporting = \"§e{error}\"\ndelete_confirm = \"§cThis permanently deletes world '{world}' ({count} player(s) inside). Run §f/mw delete {world} confirm§c within 60s to confirm.\"\nspawn_set = \"Spawn of §a{world}§r set to your position.\"\nset_done = \"§a{world}§r: {name} = {count}.\"\nreloaded = \"MultiWorld config reloaded.\"\nportal_created = \"Portal §a{name}§r created -> §a{world}§r.\"\nportal_removed = \"Portal §a{name}§r removed.\"\nform_title = \"Travel to a world\"\nform_content = \"You are in §a{world}§r. Pick a destination:\"\nerror = \"§c{error}\"\n"
}"##);

// ---------------------------------------------------------------------------
// Tests: descriptor contract + fake-host smoke test
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::{c_char, c_void, CStr, CString};
    use std::sync::Mutex;

    #[test]
    fn descriptor_embeds_manifest_and_config() {
        let d = descriptor_json();
        assert_eq!(d["id"], "multiworld");
        assert_eq!(d["single_file"], true);
        assert_eq!(d["entry"], "multiworld.so");
        assert_eq!(d["entry_windows"], "multiworld.dll");
        assert_eq!(d["folder"], "multiworld");
        let manifest = d["manifest_toml"].as_str().unwrap();
        assert!(manifest.contains("id = \"multiworld\""));
        assert!(manifest.contains("entry = \"multiworld.so\""));
        assert!(manifest.contains("multiworld.admin"));
        assert!(manifest.contains("\"filesystem.data\" = true"));
        let config = d["default_config_toml"].as_str().unwrap();
        for key in [
            "allow_player_tp", "auto_load_on_tp",
            "default_generator", "default_gamemode",
            "separate_inventories", "separate_xp",
            "portals_enabled", "portal_cooldown_seconds",
            "[inventory_groups]", "[messages]",
            "plugins/multiworld/",
        ] {
            assert!(config.contains(key), "config missing {key}");
        }
        // C exports agree with the Rust constants.
        unsafe {
            let text = CStr::from_ptr(velors_plugin_descriptor())
                .to_str().unwrap().to_string();
            let parsed: Json = serde_json::from_str(&text).unwrap();
            assert_eq!(parsed["id"], "multiworld");
            assert_eq!(
                CStr::from_ptr(velors_plugin_manifest_toml())
                    .to_str().unwrap(),
                MANIFEST_TOML);
            assert_eq!(
                CStr::from_ptr(
                    velors_plugin_default_config_toml())
                    .to_str().unwrap(),
                DEFAULT_CONFIG_TOML);
        }
        assert_eq!(velors_plugin_descriptor_version(), 1);
    }

    #[test]
    fn file_component_sanitizes() {
        assert_eq!(file_component("Steve"), "steve");
        assert_eq!(file_component("../etc"), "___etc");
        assert_eq!(
            MultiWorld::inventory_rel("Steve", "Plots"),
            "inventories/steve__plots.json");
    }

    // -- fake host --------------------------------------------------
    struct FakeState {
        data_dir: PathBuf,
        kv: HashMap<String, Json>,
        worlds: Vec<Json>,
        calls: Vec<String>,
    }
    static FAKE: Mutex<Option<FakeState>> = Mutex::new(None);

    fn fake_world(name: &str, main: bool, gamemode: &str) -> Json {
        json!({"name": name, "main": main, "loaded": true,
               "generator": "normal", "gamemode": gamemode,
               "difficulty": "normal", "pvp": true,
               "autoload": true, "players": 1,
               "spawn": [0.5, 64.0, 0.5], "seed": 42})
    }

    unsafe extern "C" fn fake_log(
        _level: *const c_char, _msg: *const c_char,
    ) {}

    unsafe extern "C" fn fake_call(
        call: *const c_char, args: *const c_char,
    ) -> *const c_char {
        let call = CStr::from_ptr(call).to_str().unwrap().to_string();
        let args: Json = serde_json::from_str(
            CStr::from_ptr(args).to_str().unwrap())
            .unwrap_or(json!({}));
        let mut guard = FAKE.lock().unwrap();
        let st = guard.as_mut().unwrap();
        st.calls.push(call.clone());
        let out: Json = match call.as_str() {
            "data_dir" => json!({
                "path": st.data_dir.to_string_lossy()}),
            "config.get" => json!({}),
            "kv.get" => json!({"value": st.kv
                .get(args["key"].as_str().unwrap_or(""))
                .cloned().unwrap_or(json!(null))}),
            "kv.set" => {
                st.kv.insert(
                    args["key"].as_str().unwrap_or("").into(),
                    args["value"].clone());
                json!({"ok": true})
            }
            "files.read" => {
                let path = st.data_dir
                    .join(args["path"].as_str().unwrap_or(""));
                match std::fs::read_to_string(&path) {
                    Ok(content) => json!({"content": content}),
                    Err(e) => json!({"error": e.to_string()}),
                }
            }
            "files.write" => {
                let path = st.data_dir
                    .join(args["path"].as_str().unwrap_or(""));
                if let Some(parent) = path.parent() {
                    let _ = std::fs::create_dir_all(parent);
                }
                let _ = std::fs::write(
                    &path, args["content"].as_str().unwrap_or(""));
                json!({"ok": true})
            }
            "files.exists" => {
                let path = st.data_dir
                    .join(args["path"].as_str().unwrap_or(""));
                json!({"exists": path.exists()})
            }
            "worlds.list" => json!({"worlds": st.worlds}),
            "worlds.info" => {
                let name = args["name"].as_str().unwrap_or("");
                st.worlds.iter()
                    .find(|w| s(w, "name") == name)
                    .cloned().unwrap_or(json!({"error": "no"}))
            }
            "worlds.create" => {
                let name = args["name"].as_str().unwrap_or("");
                st.worlds.push(fake_world(name, false, "survival"));
                json!({"ok": true})
            }
            "worlds.teleport" | "worlds.load" | "worlds.unload"
            | "worlds.delete" | "worlds.clone" | "worlds.set"
            | "inventory.clear" | "inventory.set_item"
            | "player.set_gamemode" | "player.set_xp"
            | "player.send_message" | "services.register" =>
                json!({"ok": true}),
            "players.list" => json!({"players": [{"name": "Steve"}]}),
            "player.get" => json!({"name": "Steve"}),
            "player.inventory" => json!({"inventory": {
                "slots": [{"item": "minecraft:stone", "count": 5}],
                "armor": [], "offhand": []}}),
            "player.xp" => json!({"total": 42}),
            "player.has_permission" => json!({"result": true}),
            "player.send_form" => json!({"form_id": 7}),
            _ => json!({"error": format!("unknown call {call}")}),
        };
        CString::new(out.to_string()).unwrap().into_raw()
    }

    struct Harness {
        vtable: VTable,
        plugin: *mut c_void,
        root: PathBuf,
    }

    impl Harness {
        fn command(&mut self, args: &[&str]) -> String {
            let name = CString::new("mw").unwrap();
            let sender = CString::new(json!({
                "name": "Steve", "op": true,
                "position": {"x": 1.5, "y": 64.0, "z": 1.5},
            }).to_string()).unwrap();
            let args_json = CString::new(
                json!(args).to_string()).unwrap();
            unsafe {
                let ptr = (self.vtable.handle_command.unwrap())(
                    self.plugin, name.as_ptr(),
                    sender.as_ptr(), args_json.as_ptr());
                let text = CStr::from_ptr(ptr)
                    .to_str().unwrap().to_string();
                (self.vtable.free_string.unwrap())(
                    self.plugin, ptr);
                let parsed: Json =
                    serde_json::from_str(&text).unwrap();
                parsed["message"].as_str().unwrap_or("")
                    .to_string()
            }
        }
        fn event(&mut self, name: &str, data: Json) {
            let n = CString::new(name).unwrap();
            let phase = CString::new("before").unwrap();
            let payload = CString::new(data.to_string()).unwrap();
            unsafe {
                let ptr = (self.vtable.handle_event.unwrap())(
                    self.plugin, n.as_ptr(), phase.as_ptr(),
                    payload.as_ptr());
                (self.vtable.free_string.unwrap())(
                    self.plugin, ptr);
            }
        }
    }

    #[test]
    fn fake_host_single_file_smoke() {
        let root = std::env::temp_dir().join(format!(
            "mw-singlefile-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap().as_nanos()));
        let data_dir = root.join("plugins/multiworld/data");
        // Legacy KV from a pre-single-file install.
        let mut kv = HashMap::new();
        kv.insert("portals".to_string(), json!([{
            "name": "legacy", "world": "world",
            "x": 100.5, "y": 64.0, "z": 100.5, "radius": 1.5,
            "target_world": "plots"}]));
        kv.insert("inv:steve:plots".to_string(), json!({
            "slots": [{"item": "minecraft:diamond", "count": 3}],
            "armor": [], "offhand": [], "xp_total": 9}));
        kv.insert("lastworld:steve".to_string(), json!("world"));
        *FAKE.lock().unwrap() = Some(FakeState {
            data_dir: data_dir.clone(),
            kv,
            worlds: vec![
                fake_world("world", true, "survival"),
                fake_world("plots", false, "creative"),
            ],
            calls: Vec::new(),
        });

        let host = Box::leak(Box::new(HostApi {
            abi_version: ABI_VERSION,
            log: fake_log,
            host_call: fake_call,
        }));
        let mut vtable: VTable = unsafe { std::mem::zeroed() };
        let mut plugin: *mut c_void = std::ptr::null_mut();
        let rc = unsafe {
            velors_plugin_init(host, &mut vtable, &mut plugin)
        };
        assert_eq!(rc, 0);
        let mut h = Harness { vtable, plugin, root: root.clone() };
        unsafe {
            let ptr = (h.vtable.on_load.unwrap())(h.plugin);
            let text = CStr::from_ptr(ptr).to_str().unwrap()
                .to_string();
            (h.vtable.free_string.unwrap())(h.plugin, ptr);
            assert!(text.contains("\"mw\""), "commands: {text}");
            (h.vtable.on_enable.unwrap())(h.plugin);
        }

        // Folder bootstrap: config.toml + data/inventories.
        let plugin_dir = root.join("plugins/multiworld");
        let config = std::fs::read_to_string(
            plugin_dir.join("config.toml")).unwrap();
        assert_eq!(config, DEFAULT_CONFIG_TOML);
        assert!(plugin_dir.join("data/inventories").is_dir());
        // KV portals migrated into data/portals.json.
        let portals: Json = serde_json::from_str(
            &std::fs::read_to_string(
                data_dir.join("portals.json")).unwrap()).unwrap();
        assert_eq!(portals["version"], 1);
        assert_eq!(portals["portals"][0]["name"], "legacy");

        // Commands all still work.
        assert!(h.command(&["help"]).contains("/mw list"));
        assert!(h.command(&["list"]).contains("plots"));
        assert!(h.command(&["create", "arena", "flat"])
            .contains("arena"));
        assert!(h.command(&["info", "plots"]).contains("plots"));
        assert!(h.command(&["who", "world"]).contains("world"));
        assert!(h.command(&["where"]).contains("Steve"));
        assert!(h.command(&["set", "plots", "pvp", "false"])
            .contains("pvp"));
        assert!(h.command(&["setspawn", "world"])
            .contains("Spawn"));
        assert!(h.command(&["load", "plots"]).contains("loaded"));
        assert!(h.command(&["clone", "plots", "plots2"])
            .contains("cloned"));
        assert!(h.command(&["form"]).is_empty());
        assert!(h.command(&["reload"]).contains("reloaded"));
        assert!(h.command(&["portal", "list"])
            .contains("legacy"));

        // Portal create writes data/portals.json.
        assert!(h.command(&["portal", "create", "hub", "plots"])
            .contains("hub"));
        let portals: Json = serde_json::from_str(
            &std::fs::read_to_string(
                data_dir.join("portals.json")).unwrap()).unwrap();
        assert_eq!(portals["portals"].as_array().unwrap().len(), 2);

        // Teleport swaps inventory group: world-group inventory
        // saved to its file; plots inventory migrated from KV.
        assert!(h.command(&["tp", "plots"]).contains("plots"));
        let saved_world: Json = serde_json::from_str(
            &std::fs::read_to_string(data_dir
                .join("inventories/steve__world.json"))
                .unwrap()).unwrap();
        assert_eq!(saved_world["version"], 1);
        assert_eq!(saved_world["slots"][0]["item"],
                   "minecraft:stone");
        assert_eq!(saved_world["xp_total"], 42);
        let saved_plots: Json = serde_json::from_str(
            &std::fs::read_to_string(data_dir
                .join("inventories/steve__plots.json"))
                .unwrap()).unwrap();
        assert_eq!(saved_plots["slots"][0]["item"],
                   "minecraft:diamond");
        // lastworld persisted in data/, not KV.
        let last: Json = serde_json::from_str(
            &std::fs::read_to_string(
                data_dir.join("lastworld.json")).unwrap())
            .unwrap();
        assert_eq!(last["players"]["steve"], "plots");

        // Walk-in portal at Steve's position (1.5,64,1.5 in
        // plots -> world): create then step into it.
        assert!(h.command(&["portal", "create", "back", "world"])
            .contains("back"));
        h.event("player.move", json!({
            "player": {"name": "Steve", "op": true},
            "to_position": [1.5, 64.0, 1.5],
        }));
        let last: Json = serde_json::from_str(
            &std::fs::read_to_string(
                data_dir.join("lastworld.json")).unwrap())
            .unwrap();
        assert_eq!(last["players"]["steve"], "world");

        // Portal remove + delete two-step + unload.
        assert!(h.command(&["portal", "remove", "back"])
            .contains("removed"));
        assert!(h.command(&["delete", "arena"])
            .contains("confirm"));
        assert!(h.command(&["delete", "arena", "confirm"])
            .contains("deleted"));
        assert!(h.command(&["unload", "plots"])
            .contains("unloaded"));
        assert!(h.command(&["spawn", "world"])
            .contains("world"));

        unsafe {
            (h.vtable.on_disable.unwrap())(h.plugin);
            (h.vtable.destroy.unwrap())(h.plugin);
        }
        let _ = std::fs::remove_dir_all(&h.root);
    }
}
