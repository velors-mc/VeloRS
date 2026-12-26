//! WASM single-file plugin end-to-end proof.
//!
//! Needs a real guest module (the lane-E test plugin:
//! /wtest /wcrash /wloop /wmem /wcap + player.chat ping),
//! built with the Rust SDK for wasm32-unknown-unknown; point
//! VELORS_TEST_WASM at the .wasm:
//!
//!   VELORS_TEST_WASM=/path/wasmtest.wasm \
//!     cargo test --test wasm_single_file -- --nocapture
//!
//! Skips without it so the normal suite stays hermetic. The
//! scenario is the store flow: an empty server folder with
//! ONLY the one .wasm file in plugins/.

use pocketrust::plugins::PluginManager;
use serde_json::json;
use std::time::{Duration, Instant};

#[test]
fn wasm_single_file_end_to_end() {
    let Ok(wasm_path) = std::env::var("VELORS_TEST_WASM") else {
        eprintln!("VELORS_TEST_WASM unset; skipping wasm e2e");
        return;
    };
    let dir = std::env::temp_dir().join(format!(
        "velors-wasm-e2e-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    let plugins = dir.join("plugins");
    std::fs::create_dir_all(&plugins).unwrap();
    std::fs::copy(&wasm_path, plugins.join("wasmtest.wasm"))
        .unwrap();

    let mut mgr = PluginManager::new(dir.clone(), true);
    mgr.load_all();
    let list = mgr.plugins_command(&["list"]);
    assert!(list.contains("wasmtest"), "list: {}", list);
    assert!(list.contains("[wasm]"), "list: {}", list);

    // Data folder + config + default file materialised from
    // the embedded descriptor, nothing else was in plugins/.
    let pdir = plugins.join("wasmtest");
    assert!(std::fs::read_to_string(pdir.join("config.toml"))
        .unwrap()
        .contains("salam-wasm"));
    assert!(pdir.join("data").is_dir());
    assert_eq!(
        std::fs::read_to_string(pdir.join("data").join("note.txt"))
            .unwrap(),
        "from wasm descriptor\n"
    );

    // Command: config + kv host calls from inside the guest.
    let msg = mgr.execute_console_command("wtest").unwrap();
    assert!(msg.contains("greeting=salam-wasm"), "{}", msg);
    assert!(msg.contains("n=1"), "{}", msg);

    // Scheduler task delivered back into the guest.
    mgr.tick(10);
    let kv = mgr
        .handle_host_call(
            "wasmtest",
            "kv.get",
            &json!({"key": "task_ran"}),
        )
        .unwrap();
    assert_eq!(kv["value"], "later");

    // Real event: before-handler mutates the payload and
    // queues a reply action.
    let out = mgr.fire_before(
        "player.chat",
        json!({"player": {"name": "Steve"}, "message": "ping"}),
    );
    assert_eq!(out["message"], "ping (seen by wasm)");
    let actions = mgr.drain_actions();
    assert!(
        actions.iter().any(|a| {
            a["action"] == "player.send_message"
                && a["message"] == "pong-wasm"
        }),
        "{:?}",
        actions
    );

    // Capability gate: world.write was not declared.
    let msg = mgr.execute_console_command("wcap").unwrap();
    assert!(msg.contains("permission_denied"), "{}", msg);

    // Deliberate panic: trapped, plugin + manager survive.
    let err = mgr.execute_console_command("wcrash").unwrap_err();
    assert!(err.contains("trapped"), "{}", err);
    let msg = mgr.execute_console_command("wtest").unwrap();
    assert!(msg.contains("n=2"), "{}", msg);

    // Infinite loop: fuel traps near the deadline.
    let started = Instant::now();
    let err = mgr.execute_console_command("wloop").unwrap_err();
    assert!(err.contains("exceeded deadline"), "{}", err);
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "loop took {:?}",
        started.elapsed()
    );

    // Memory past the 16 MiB cap: guest traps, host fine.
    let _ = mgr.execute_console_command("wmem");
    let msg = mgr.execute_console_command("wtest").unwrap();
    assert!(msg.contains("wtest ok"), "{}", msg);

    // Hot reload with a user config edit in place: the edit
    // wins, the new instance reads it.
    std::fs::write(
        pdir.join("config.toml"),
        "greeting = \"edited-by-user\"\n",
    )
    .unwrap();
    let out = mgr.reload(Some("wasmtest"));
    assert!(out.contains("reloaded"), "{}", out);
    assert!(std::fs::read_to_string(pdir.join("config.toml"))
        .unwrap()
        .contains("edited-by-user"));
    let msg = mgr.execute_console_command("wtest").unwrap();
    assert!(msg.contains("greeting=edited-by-user"), "{}", msg);

    // Disable is a real unload; enable re-instantiates.
    mgr.disable("wasmtest").unwrap();
    mgr.enable("wasmtest").unwrap();
    let msg = mgr.execute_console_command("wtest").unwrap();
    assert!(msg.contains("wtest ok"), "{}", msg);
    mgr.disable("wasmtest").unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}
