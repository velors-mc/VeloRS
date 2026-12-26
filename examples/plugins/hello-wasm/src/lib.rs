//! Hello plugin (Rust -> WASM single file).
//!
//! Build:  ./build.sh        (or scripts/build-wasm-plugin.sh .)
//! Install: copy the ONE file `hello.wasm` into `plugins/` and
//! restart (or `/plugins reload`). The descriptor below is
//! embedded in the module's `velors` custom section; on first
//! load the server creates `plugins/hello-wasm/` with
//! `config.toml` (from `default_config`), `data/` and the
//! declared default files. User edits are never overwritten.
//!
//! Same `Plugin` trait + `Context` API as the native example
//! (examples/plugins/hello-rust) — only the cargo target
//! differs. This build is sandboxed (fuel + memory caps, host
//! calls only), hot-reloadable, and runs on Android too.
//! See docs/PLUGINS.md.
use velors_plugin_sdk::*;

#[derive(Default)]
struct Hello;

impl Plugin for Hello {
    const EVENTS: &'static [EventSpec] = &[
        EventSpec::after("player.join"),
        EventSpec::before("player.chat"),
    ];
    const COMMANDS: &'static [CommandSpec] = &[
        CommandSpec::new("hello", "Say hello from the WASM plugin")
            .params(&["message:message:optional"]),
    ];

    fn on_enable(&mut self, ctx: &mut Context) {
        ctx.info("hello-wasm enabled (sandboxed)");
    }

    fn on_join(&mut self, ctx: &mut Context, e: &mut JoinEvent) {
        ctx.send_message(
            &e.player, "khosh umadi! /hello ro emtehan kon");
    }

    fn on_chat(&mut self, ctx: &mut Context, e: &mut ChatEvent) {
        if e.message.trim().eq_ignore_ascii_case("ping") {
            ctx.send_message(&e.player, "pong! (az hello-wasm)");
        }
    }

    fn on_command(
        &mut self,
        ctx: &mut Context,
        cmd: &CommandContext,
    ) -> Result<String, String> {
        let greeting = ctx.config()
            .get("greeting")
            .and_then(|g| g.as_str())
            .unwrap_or("salam")
            .to_string();
        let count = ctx.kv_get("hellos").as_i64().unwrap_or(0) + 1;
        ctx.kv_set("hellos", serde_json::json!(count));
        let block = ctx.host_call(
            "world.get_block",
            serde_json::json!({"x": 0, "y": 64, "z": 0}));
        let block = block.get("block").and_then(|b| b.as_str())
            .unwrap_or("?");
        Ok(format!(
            "{} {}! (hello-wasm #{}, block={}, now_ms={})",
            greeting, cmd.sender.name, count, block, now_ms()))
    }
}

export_plugin!(Hello, descriptor = r#"{
  "id": "hello-wasm", "name": "Hello (WASM)", "version": "1.0.0",
  "api": "0.1", "authors": ["EXBY"],
  "description": "Example WASM single-file plugin: join/chat/command, sandboxed",
  "capabilities": ["chat.send", "player.read", "world.read",
                   "kv", "config", "filesystem.data"],
  "commands": [{"name": "hello",
                "description": "Say hello from the WASM plugin",
                "usage": "/hello [message]",
                "permission": "hello.use",
                "params": ["message:message:optional"]}],
  "permissions": {"hello.use": {"default": "everyone"}},
  "runtime": {"event_deadline_ms": 250, "wasm_memory_mb": 64},
  "default_config": "greeting = \"salam\"\n",
  "default_files": {"data/motd.txt": "welcome to hello-wasm!\n"}
}"#);
