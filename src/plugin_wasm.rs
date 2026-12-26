//! WASM single-file plugin runtime (lane E) — see docs/PLUGINS.md.
//!
//! A `.wasm` plugin is ONE file dropped into `plugins/`: the
//! manifest + default config + default files are embedded in the
//! module itself (custom section `velors`, same descriptor JSON
//! as the native `.so`/`.dll` form), and on first load the server
//! creates `plugins/<id>/` with `config.toml` + `data/` exactly
//! like the other single-file forms. A folder plugin with
//! `kind = "wasm"` and a `.wasm` entry runs through here too.
//!
//! Engine choice: `wasmi` (pure-Rust interpreter) over wasmtime.
//! wasmtime's JIT + Cranelift adds far more to every binary/APK
//! and is a lower support tier on Android; wasmi adds ~1.2 MB
//! stripped (measured lane-E), compiles for Android, and still
//! gives the
//! three things a sandboxed transport needs:
//!
//! * **fuel** — every handler call runs on a fuel budget derived
//!   from the manifest deadline, so an infinite loop traps
//!   instead of freezing the tick (native code cannot be
//!   preempted at all);
//! * **memory cap** — `StoreLimits` bounds linear-memory growth
//!   (manifest `runtime.wasm_memory_mb`, default 64 MiB), and a
//!   module whose *initial* memory already exceeds the cap is
//!   refused before instantiation;
//! * **isolation** — a trap/panic in the guest is an `Err` here,
//!   struck by the caller like any handler error; it can never
//!   take the server down, and the module can be dropped and
//!   re-instantiated, which is what makes hot reload real.
//!
//! The guest has no WASI and no ambient authority: the only
//! imports are the `velors.*` host functions below, and every
//! host call goes through the same capability-gated
//! `PluginManager::handle_host_call` the subprocess and native
//! transports use, so a WASM plugin gets the full Plugin API
//! (events, commands, forms, scoreboard, scheduler, kv, files,
//! worlds, …) with the same declared-capability rules.
//!
//! Guest ABI v1 (the Rust SDK generates all of it; other
//! languages can implement it directly — docs/PLUGINS.md):
//!
//! Imports (module `velors`):
//! * `host_call(call_ptr, call_len, args_ptr, args_len) -> i32`
//!   — run one host call (name + JSON args in guest memory);
//!   returns the result JSON length, or -1 on a bad pointer.
//! * `host_result_read(dst_ptr, dst_len) -> i32` — copy the
//!   pending host-call result into guest memory; returns bytes
//!   copied.
//! * `now_ms() -> i64` — wall clock (guest std has no clock).
//! * `abi_version() -> i32` — this ABI's version (1).
//!
//! Exports (guest must provide):
//! * `memory`, `velors_alloc(len) -> ptr`,
//!   `velors_free(ptr, len)`;
//! * optional handlers returning a packed `(ptr << 32) | len`
//!   JSON string the host reads then frees with `velors_free`
//!   (0 = no result): `velors_on_load()`,
//!   `velors_handle_event(event, phase, data_json)`,
//!   `velors_handle_command(name, sender_json, args_json)`,
//!   `velors_handle_service(method, payload_json, caller)`
//!   — each string argument is a `(ptr, len)` pair;
//! * optional `velors_on_enable()`, `velors_on_disable()`,
//!   `velors_handle_task(task_id: i64, name_ptr, name_len)`.

use serde_json::{json, Value as Json};
use std::path::Path;
use std::sync::OnceLock;
use wasmi::{
    Caller, Config, Engine, Linker, Memory, Module, Store,
    StoreLimits, StoreLimitsBuilder, TypedFunc,
};

pub const WASM_ABI_VERSION: u32 = 1;
/// A plugin module larger than this is refused before parsing:
/// translation cost is bounded by file size, and no honest
/// plugin needs 32 MiB of bytecode.
pub const MAX_WASM_MODULE_BYTES: usize = 32 * 1024 * 1024;
pub const DEFAULT_WASM_MEMORY_MB: u64 = 64;
pub const MAX_WASM_MEMORY_MB: u64 = 512;
/// Fuel granted per millisecond of handler deadline. Measured
/// lane-E (wasmi 2.0.6, this VM class): a tight guest loop
/// burns ~830k fuel/ms in a release build and ~9k fuel/ms in a
/// debug build (interpreter + unoptimized host). Half the
/// release rate leaves headroom for memory-heavy handlers
/// (fuel costs are weighted) while still trapping a hung
/// handler inside its deadline; the debug rate keeps a dev
/// build from freezing for a minute on the same budget. The
/// wall-clock deadline is still recorded by the caller.
const FUEL_PER_MS: u64 =
    if cfg!(debug_assertions) { 10_000 } else { 400_000 };
/// Host calls one handler invocation may make. Host time is not
/// fuel-metered, so without this a guest could loop host calls
/// past its deadline; the cap returns an error JSON to the
/// guest instead of trapping it.
const MAX_HOST_CALLS_PER_HANDLER: u32 = 8192;
/// Caps on strings crossing the boundary either way.
const MAX_GUEST_STRING_BYTES: usize = 1024 * 1024;
const MAX_HOST_RESULT_BYTES: usize = 4 * 1024 * 1024;
const MAX_DESCRIPTOR_BYTES: usize = 1024 * 1024;

fn engine() -> &'static Engine {
    static ENGINE: OnceLock<Engine> = OnceLock::new();
    ENGINE.get_or_init(|| {
        let mut config = Config::default();
        config.consume_fuel(true);
        // No multi-memory / memory64 guests: the ABI is one
        // 32-bit linear memory, and refusing the rest keeps the
        // memory cap meaningful.
        config.wasm_multi_memory(false);
        config.wasm_memory64(false);
        Engine::new(&config)
    })
}

// ---------------------------------------------------------------------------
// Descriptor + initial-memory scan (no instantiation)
// ---------------------------------------------------------------------------

fn read_leb_u32(bytes: &[u8], pos: &mut usize) -> Option<u32> {
    let mut result: u64 = 0;
    let mut shift = 0;
    loop {
        let byte = *bytes.get(*pos)?;
        *pos += 1;
        result |= ((byte & 0x7f) as u64) << shift;
        if byte & 0x80 == 0 {
            break;
        }
        shift += 7;
        if shift >= 35 {
            return None;
        }
    }
    u32::try_from(result).ok()
}

fn read_leb_u64(bytes: &[u8], pos: &mut usize) -> Option<u64> {
    let mut result: u64 = 0;
    let mut shift = 0;
    loop {
        let byte = *bytes.get(*pos)?;
        *pos += 1;
        if shift == 63 && byte & 0x7e != 0 {
            return None;
        }
        result |= ((byte & 0x7f) as u64) << shift;
        if byte & 0x80 == 0 {
            break;
        }
        shift += 7;
        if shift >= 70 {
            return None;
        }
    }
    Some(result)
}

/// Walk the top-level sections of a core wasm module.
/// `f(section_id, payload)`; malformed input stops the walk.
fn walk_sections(bytes: &[u8], mut f: impl FnMut(u8, &[u8])) {
    if bytes.len() < 8 || &bytes[0..4] != b"\0asm" {
        return;
    }
    // Core module version 1; a component-model binary has a
    // different layer word and is refused by Module::new later.
    if bytes[4..8] != [1, 0, 0, 0] {
        return;
    }
    let mut pos = 8usize;
    while pos < bytes.len() {
        let id = bytes[pos];
        pos += 1;
        let Some(size) = read_leb_u32(bytes, &mut pos) else {
            return;
        };
        let end = pos.saturating_add(size as usize);
        if end > bytes.len() {
            return;
        }
        f(id, &bytes[pos..end]);
        pos = end;
    }
}

/// The embedded descriptor: custom section `velors` holding the
/// same JSON object as the native descriptor symbol. `Ok(None)`
/// = no such section (caller falls back to the
/// `velors-plugin: {json}` marker / file-name defaults); a
/// present-but-broken section is an error, never silent
/// defaults — the author embedded one and it must be honoured.
pub fn descriptor_from_wasm(
    bytes: &[u8],
) -> Result<Option<Json>, String> {
    let mut found: Option<Result<Json, String>> = None;
    walk_sections(bytes, |id, payload| {
        if id != 0 || found.is_some() {
            return;
        }
        let mut pos = 0usize;
        let Some(name_len) = read_leb_u32(payload, &mut pos)
        else {
            return;
        };
        let name_end = pos.saturating_add(name_len as usize);
        if name_end > payload.len() {
            return;
        }
        // Canonical name is `velors`; Rust/LLVM spells the
        // link_section ".custom_section.velors" and keeps the
        // whole string as the section name, and lane A's
        // descriptor test used "velors.plugin" — accept all
        // three spellings of the same section.
        let name = &payload[pos..name_end];
        if name != b"velors"
            && name != b".custom_section.velors"
            && name != b"velors.plugin"
        {
            return;
        }
        let body = &payload[name_end..];
        if body.len() > MAX_DESCRIPTOR_BYTES {
            found = Some(Err(format!(
                "velors descriptor section over {} bytes",
                MAX_DESCRIPTOR_BYTES)));
            return;
        }
        found = Some(
            serde_json::from_slice::<Json>(body).map_err(|e| {
                format!("velors descriptor section JSON: {}", e)
            }),
        );
    });
    match found {
        Some(Ok(v)) => Ok(Some(v)),
        Some(Err(e)) => Err(e),
        None => Ok(None),
    }
}

/// Total initial linear memory declared by the module (memory
/// section), so a module asking for gigabytes up front is
/// refused before wasmi allocates anything. Imported memories
/// are not provided by the linker, so they fail instantiation
/// on their own.
fn initial_memory_bytes(bytes: &[u8]) -> u64 {
    let mut total: u64 = 0;
    walk_sections(bytes, |id, payload| {
        if id != 5 {
            return;
        }
        let mut pos = 0usize;
        let Some(count) = read_leb_u32(payload, &mut pos) else {
            return;
        };
        for _ in 0..count.min(64) {
            let Some(flags) = read_leb_u32(payload, &mut pos)
            else {
                return;
            };
            // flags: 0x01 has-max, 0x02 shared, 0x04 memory64,
            // 0x08 custom page size (page-size LEB follows max).
            let min_pages = if flags & 0x04 != 0 {
                read_leb_u64(payload, &mut pos)
            } else {
                read_leb_u32(payload, &mut pos).map(u64::from)
            };
            let Some(min_pages) = min_pages else { return };
            total = total.saturating_add(
                min_pages.saturating_mul(65_536));
            if flags & 0x01 != 0 {
                let max = if flags & 0x04 != 0 {
                    read_leb_u64(payload, &mut pos)
                } else {
                    read_leb_u32(payload, &mut pos).map(u64::from)
                };
                if max.is_none() {
                    return;
                }
            }
            if flags & 0x08 != 0
                && read_leb_u32(payload, &mut pos).is_none()
            {
                return;
            }
        }
    });
    total
}

// ---------------------------------------------------------------------------
// Runtime
// ---------------------------------------------------------------------------

struct HostState {
    plugin_id: String,
    /// Pending host-call result JSON for `host_result_read`.
    result: Vec<u8>,
    host_calls: u32,
    limits: StoreLimits,
}

fn guest_memory(caller: &Caller<'_, HostState>) -> Option<Memory> {
    caller.get_export("memory")?.into_memory()
}

fn read_guest_string(
    caller: &Caller<'_, HostState>,
    ptr: i32,
    len: i32,
) -> Option<String> {
    if ptr < 0 || len < 0 || len as usize > MAX_GUEST_STRING_BYTES {
        return None;
    }
    let memory = guest_memory(caller)?;
    let mut buf = vec![0u8; len as usize];
    memory.read(caller, ptr as usize, &mut buf).ok()?;
    String::from_utf8(buf).ok()
}

pub struct WasmPlugin {
    store: Store<HostState>,
    memory: Memory,
    alloc: TypedFunc<i32, i32>,
    free: TypedFunc<(i32, i32), ()>,
    on_load: Option<TypedFunc<(), i64>>,
    on_enable: Option<TypedFunc<(), ()>>,
    on_disable: Option<TypedFunc<(), ()>>,
    handle_event: Option<TypedFunc<(i32, i32, i32, i32, i32, i32), i64>>,
    handle_command:
        Option<TypedFunc<(i32, i32, i32, i32, i32, i32), i64>>,
    handle_service:
        Option<TypedFunc<(i32, i32, i32, i32, i32, i32), i64>>,
    handle_task: Option<TypedFunc<(i64, i32, i32), ()>>,
    memory_cap_bytes: usize,
}

impl WasmPlugin {
    /// Read, validate and instantiate one `.wasm` plugin.
    /// `memory_mb` is the manifest cap (already clamped).
    pub fn load(
        plugin_id: &str,
        path: &Path,
        memory_mb: u64,
    ) -> Result<WasmPlugin, String> {
        let meta = std::fs::metadata(path).map_err(|e| {
            format!("wasm plugin {}: {}", path.display(), e)
        })?;
        if meta.len() > MAX_WASM_MODULE_BYTES as u64 {
            return Err(format!(
                "wasm plugin {}: module over {} bytes",
                path.display(), MAX_WASM_MODULE_BYTES));
        }
        let bytes = std::fs::read(path).map_err(|e| {
            format!("wasm plugin {}: {}", path.display(), e)
        })?;
        Self::from_bytes(plugin_id, &bytes, memory_mb)
            .map_err(|e| format!("{}: {}", path.display(), e))
    }

    pub fn from_bytes(
        plugin_id: &str,
        bytes: &[u8],
        memory_mb: u64,
    ) -> Result<WasmPlugin, String> {
        let memory_cap_bytes =
            (memory_mb.clamp(1, MAX_WASM_MEMORY_MB) as usize)
                * 1024 * 1024;
        let initial = initial_memory_bytes(bytes);
        if initial > memory_cap_bytes as u64 {
            return Err(format!(
                "initial memory {} bytes exceeds the {} MiB cap \
                 (runtime.wasm_memory_mb)",
                initial, memory_mb));
        }
        let engine = engine();
        let module = Module::new(engine, bytes).map_err(|e| {
            format!("invalid wasm module: {}", e)
        })?;
        let limits = StoreLimitsBuilder::new()
            .memory_size(memory_cap_bytes)
            .table_elements(100_000)
            .instances(1)
            .memories(1)
            .tables(4)
            .build();
        let mut store = Store::new(engine, HostState {
            plugin_id: plugin_id.to_string(),
            result: Vec::new(),
            host_calls: 0,
            limits,
        });
        store.limiter(|state| &mut state.limits);
        // Instantiation (incl. any start function) runs on the
        // same fuel budget shape as a lifecycle call.
        store.set_fuel(1000 * FUEL_PER_MS)
            .map_err(|e| e.to_string())?;

        let mut linker = <Linker<HostState>>::new(engine);
        linker.func_wrap(
            "velors",
            "host_call",
            |mut caller: Caller<'_, HostState>,
             call_ptr: i32, call_len: i32,
             args_ptr: i32, args_len: i32|
             -> i32 {
                let Some(call) =
                    read_guest_string(&caller, call_ptr, call_len)
                else {
                    return -1;
                };
                let Some(args_text) =
                    read_guest_string(&caller, args_ptr, args_len)
                else {
                    return -1;
                };
                let plugin_id = caller.data().plugin_id.clone();
                let state = caller.data_mut();
                state.host_calls += 1;
                let over_cap =
                    state.host_calls > MAX_HOST_CALLS_PER_HANDLER;
                let result = if over_cap {
                    json!({"error": format!(
                        "host call limit {} per handler exceeded",
                        MAX_HOST_CALLS_PER_HANDLER)})
                } else {
                    let args: Json =
                        serde_json::from_str(&args_text)
                            .unwrap_or_else(|_| json!({}));
                    crate::plugins::wasm_host_dispatch(
                        &plugin_id, &call, &args)
                };
                let mut text = result.to_string().into_bytes();
                if text.len() > MAX_HOST_RESULT_BYTES {
                    text = json!({"error":
                        "host call result over size cap"})
                        .to_string().into_bytes();
                }
                let len = text.len() as i32;
                caller.data_mut().result = text;
                len
            },
        ).map_err(|e| e.to_string())?;
        linker.func_wrap(
            "velors",
            "host_result_read",
            |mut caller: Caller<'_, HostState>,
             dst_ptr: i32, dst_len: i32|
             -> i32 {
                if dst_ptr < 0 || dst_len < 0 {
                    return -1;
                }
                let Some(memory) = guest_memory(&caller) else {
                    return -1;
                };
                let result = caller.data().result.clone();
                let n = result.len().min(dst_len as usize);
                match memory.write(
                    &mut caller, dst_ptr as usize, &result[..n])
                {
                    Ok(()) => n as i32,
                    Err(_) => -1,
                }
            },
        ).map_err(|e| e.to_string())?;
        linker.func_wrap(
            "velors",
            "now_ms",
            |_caller: Caller<'_, HostState>| -> i64 {
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_millis() as i64)
                    .unwrap_or(0)
            },
        ).map_err(|e| e.to_string())?;
        linker.func_wrap(
            "velors",
            "abi_version",
            |_caller: Caller<'_, HostState>| -> i32 {
                WASM_ABI_VERSION as i32
            },
        ).map_err(|e| e.to_string())?;

        let instance = linker
            .instantiate_and_start(&mut store, &module)
            .map_err(|e| {
                format!(
                    "instantiate failed (only velors.* imports \
                     are provided, no WASI): {}", e)
            })?;
        let memory = instance.get_memory(&store, "memory")
            .ok_or_else(|| {
                "module does not export `memory`".to_string()
            })?;
        if memory.data_size(&store) > memory_cap_bytes {
            return Err(format!(
                "memory {} bytes exceeds the {} MiB cap \
                 (runtime.wasm_memory_mb)",
                memory.data_size(&store), memory_mb));
        }
        let alloc = instance
            .get_typed_func::<i32, i32>(&store, "velors_alloc")
            .map_err(|_| {
                "module does not export velors_alloc(i32) -> i32 \
                 (build with the velors Rust SDK or implement \
                 the ABI in docs/PLUGINS.md)".to_string()
            })?;
        let free = instance
            .get_typed_func::<(i32, i32), ()>(&store, "velors_free")
            .map_err(|_| {
                "module does not export velors_free(i32, i32)"
                    .to_string()
            })?;
        Ok(WasmPlugin {
            on_load: instance
                .get_typed_func::<(), i64>(&store, "velors_on_load")
                .ok(),
            on_enable: instance
                .get_typed_func::<(), ()>(&store, "velors_on_enable")
                .ok(),
            on_disable: instance
                .get_typed_func::<(), ()>(&store, "velors_on_disable")
                .ok(),
            handle_event: instance.get_typed_func::<
                (i32, i32, i32, i32, i32, i32), i64>(
                &store, "velors_handle_event").ok(),
            handle_command: instance.get_typed_func::<
                (i32, i32, i32, i32, i32, i32), i64>(
                &store, "velors_handle_command").ok(),
            handle_service: instance.get_typed_func::<
                (i32, i32, i32, i32, i32, i32), i64>(
                &store, "velors_handle_service").ok(),
            handle_task: instance.get_typed_func::<
                (i64, i32, i32), ()>(
                &store, "velors_handle_task").ok(),
            store,
            memory,
            alloc,
            free,
            memory_cap_bytes,
        })
    }

    pub fn memory_bytes(&self) -> usize {
        self.memory.data_size(&self.store)
    }

    pub fn memory_cap_bytes(&self) -> usize {
        self.memory_cap_bytes
    }

    fn begin_call(&mut self, deadline_ms: u64) {
        let fuel = deadline_ms.max(1).saturating_mul(FUEL_PER_MS);
        let _ = self.store.set_fuel(fuel);
        self.store.data_mut().host_calls = 0;
        self.store.data_mut().result.clear();
    }

    fn trap_error(what: &str, deadline_ms: u64, e: wasmi::Error)
        -> String
    {
        let text = e.to_string();
        if text.to_lowercase().contains("fuel") {
            format!(
                "wasm handler {} exceeded deadline \
                 ({} ms fuel budget exhausted)",
                what, deadline_ms)
        } else {
            format!("wasm handler {} trapped: {}", what, text)
        }
    }

    /// Copy one string into guest memory; returns (ptr, len).
    /// The caller frees it with `free_guest` after the call.
    fn write_guest(&mut self, text: &str)
        -> Result<(i32, i32), String>
    {
        if text.len() > MAX_GUEST_STRING_BYTES {
            return Err("payload over guest string cap".into());
        }
        let len = text.len().max(1) as i32;
        let ptr = self.alloc.call(&mut self.store, len)
            .map_err(|e| Self::trap_error("alloc", 0, e))?;
        if ptr <= 0 {
            return Err(
                "wasm plugin velors_alloc returned null \
                 (out of memory?)".into());
        }
        self.memory
            .write(&mut self.store, ptr as usize, text.as_bytes())
            .map_err(|e| format!("write guest memory: {}", e))?;
        Ok((ptr, text.len() as i32))
    }

    fn free_guest(&mut self, ptr: i32, len: i32) {
        if ptr > 0 {
            let _ = self.free.call(
                &mut self.store, (ptr, len.max(1)));
        }
    }

    /// Read a packed `(ptr << 32) | len` JSON result and free it.
    fn read_result(&mut self, packed: i64)
        -> Result<Json, String>
    {
        if packed == 0 {
            return Ok(json!(null));
        }
        let ptr = (packed >> 32) as u32 as i32;
        let len = (packed & 0xffff_ffff) as u32;
        if ptr <= 0 || len as usize > MAX_HOST_RESULT_BYTES {
            return Err(format!(
                "wasm plugin returned a bad result pointer \
                 (ptr {}, len {})", ptr, len));
        }
        let mut buf = vec![0u8; len as usize];
        let read = self.memory
            .read(&self.store, ptr as usize, &mut buf);
        self.free_guest(ptr, len as i32);
        read.map_err(|e| format!("read guest result: {}", e))?;
        let text = String::from_utf8(buf).map_err(|_| {
            "wasm plugin result is not UTF-8".to_string()
        })?;
        serde_json::from_str(&text).map_err(|e| {
            format!("wasm plugin bad JSON result: {}", e)
        })
    }

    /// Mirror of the native transport's `native_call_json`:
    /// `what` is on_load | event | command | service, `args`
    /// the same string arguments. A missing export answers
    /// null, exactly like a missing native vtable entry.
    pub fn call_json(
        &mut self,
        what: &str,
        args: &[&str],
        deadline_ms: u64,
    ) -> Result<Json, String> {
        self.begin_call(deadline_ms);
        let packed = match what {
            "on_load" => match &self.on_load {
                Some(f) => f.call(&mut self.store, ())
                    .map_err(|e| {
                        Self::trap_error(what, deadline_ms, e)
                    })?,
                None => return Ok(json!(null)),
            },
            "event" | "command" | "service" => {
                let f = match what {
                    "event" => &self.handle_event,
                    "command" => &self.handle_command,
                    _ => &self.handle_service,
                };
                let Some(f) = f.clone() else {
                    return Ok(json!(null));
                };
                let mut written: Vec<(i32, i32)> = Vec::new();
                let mut params = [0i32; 6];
                for i in 0..3 {
                    let text = args.get(i).copied().unwrap_or("");
                    match self.write_guest(text) {
                        Ok((ptr, len)) => {
                            params[i * 2] = ptr;
                            params[i * 2 + 1] = len;
                            written.push((ptr, len));
                        }
                        Err(e) => {
                            for (ptr, len) in written {
                                self.free_guest(ptr, len);
                            }
                            return Err(e);
                        }
                    }
                }
                let result = f.call(
                    &mut self.store,
                    (params[0], params[1], params[2], params[3],
                     params[4], params[5]),
                );
                for (ptr, len) in written {
                    self.free_guest(ptr, len);
                }
                result.map_err(|e| {
                    Self::trap_error(what, deadline_ms, e)
                })?
            }
            _ => return Ok(json!(null)),
        };
        self.read_result(packed)
    }

    /// Lifecycle enable/disable (missing export = no-op).
    pub fn call_void(
        &mut self,
        what: &str,
        deadline_ms: u64,
    ) -> Result<(), String> {
        self.begin_call(deadline_ms);
        let f = if what == "enable" {
            &self.on_enable
        } else {
            &self.on_disable
        };
        if let Some(f) = f.clone() {
            f.call(&mut self.store, ()).map_err(|e| {
                Self::trap_error(
                    &format!("lifecycle.{}", what),
                    deadline_ms, e)
            })?;
        }
        Ok(())
    }

    pub fn call_task(
        &mut self,
        task_id: u64,
        name: &str,
        deadline_ms: u64,
    ) -> Result<(), String> {
        self.begin_call(deadline_ms);
        let Some(f) = self.handle_task.clone() else {
            return Ok(());
        };
        let (ptr, len) = self.write_guest(name)?;
        let result = f.call(
            &mut self.store, (task_id as i64, ptr, len));
        self.free_guest(ptr, len);
        result.map_err(|e| {
            Self::trap_error("task", deadline_ms, e)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn leb(mut v: u32) -> Vec<u8> {
        let mut out = Vec::new();
        loop {
            let mut byte = (v & 0x7f) as u8;
            v >>= 7;
            if v != 0 {
                byte |= 0x80;
            }
            out.push(byte);
            if v == 0 {
                break;
            }
        }
        out
    }

    fn section(id: u8, payload: &[u8]) -> Vec<u8> {
        let mut out = vec![id];
        out.extend(leb(payload.len() as u32));
        out.extend_from_slice(payload);
        out
    }

    fn custom(name: &str, body: &[u8]) -> Vec<u8> {
        let mut payload = leb(name.len() as u32);
        payload.extend_from_slice(name.as_bytes());
        payload.extend_from_slice(body);
        section(0, &payload)
    }

    #[test]
    fn descriptor_custom_section_roundtrip() {
        let mut module = b"\0asm\x01\0\0\0".to_vec();
        module.extend(custom("name", b"junk"));
        module.extend(custom(
            "velors",
            br#"{"id":"hello","version":"1.0.0"}"#));
        let v = descriptor_from_wasm(&module).unwrap().unwrap();
        assert_eq!(v["id"], "hello");
        // No velors section -> None (defaults/marker fallback).
        let mut bare = b"\0asm\x01\0\0\0".to_vec();
        bare.extend(custom("name", b"junk"));
        assert!(descriptor_from_wasm(&bare).unwrap().is_none());
        // Broken JSON is an error, not silent defaults.
        let mut broken = b"\0asm\x01\0\0\0".to_vec();
        broken.extend(custom("velors", b"{nope"));
        assert!(descriptor_from_wasm(&broken).is_err());
        // Not wasm at all.
        assert!(descriptor_from_wasm(b"hello").unwrap().is_none());
    }

    #[test]
    fn initial_memory_scan() {
        let mut module = b"\0asm\x01\0\0\0".to_vec();
        // memory section: 1 memory, flags=1 (has max), min=16
        // pages, max=32 pages.
        module.extend(section(5, &[1, 1, 16, 32]));
        assert_eq!(initial_memory_bytes(&module), 16 * 65_536);
        assert_eq!(initial_memory_bytes(b"\0asm\x01\0\0\0"), 0);
    }
}
