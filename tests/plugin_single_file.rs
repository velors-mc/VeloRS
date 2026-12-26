//! Single-file plugin loader tests (lane A): every ordinary
//! plugin form — folder, native/script/binary/WASM single
//! file — with embedded manifest/config and a per-plugin data
//! folder; archives (.zip/.rsar/…) refused. These run without
//! the `core-tests` feature (whose in-crate test build is
//! currently broken upstream in unrelated modules); the same
//! coverage also lives as unit tests in src/plugins.rs.

use std::path::{Path, PathBuf};

use pocketrust::plugins::PluginManager;
use serde_json::json;

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "velors-single-file-test-{}-{}", tag, std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("plugins")).unwrap();
    dir
}

fn write_single_python(dir: &Path, version: &str,
                       default_config: &str, greeting: &str) {
    let header = json!({
        "id": "hello", "name": "Hello", "version": version,
        "api": "0.1", "authors": ["test"],
        "capabilities": ["chat.send", "config", "kv",
                         "filesystem.data"],
        "commands": [{"name": "hello",
                      "description": "Say hello"}],
        "default_config": default_config,
        "default_files": {
            "data/motd.txt": "welcome!\n",
            "lang/fa.txt": "salam\n",
        },
    });
    std::fs::write(dir.join("plugins").join("hello.py"), format!(
        "# velors-plugin: {}\n\
         from velors import Plugin, on, command\n\
         class Hello(Plugin):\n\
         \x20   def on_enable(self):\n\
         \x20       self.kv_set(\"enabled\", True)\n\
         \x20   @on(\"player.chat\")\n\
         \x20   def chat(self, e):\n\
         \x20       if e.message == \"ping\":\n\
         \x20           e.player.send_message(\"pong\")\n\
         \x20   @command(\"hello\", description=\"Say hello\")\n\
         \x20   def hello(self, sender, args):\n\
         \x20       return \"{} \" + sender.name\n\
         if __name__ == \"__main__\":\n\
         \x20   Hello().run()\n",
        header, greeting)).unwrap();
}

#[test]
fn single_file_python_end_to_end_and_update_merge() {
    let dir = temp_dir("py");
    write_single_python(&dir, "1.0.0",
        "greeting = \"salam\"\ncount = 3\n", "salam");
    let mut mgr = PluginManager::new(dir.clone(), true);
    mgr.load_all();
    let list = mgr.plugins_command(&["list"]);
    assert!(list.contains("hello"), "list: {}", list);
    let data_folder = dir.join("plugins").join("hello");
    assert!(std::fs::read_to_string(
        data_folder.join("config.toml")).unwrap()
        .contains("greeting = \"salam\""));
    assert_eq!(std::fs::read_to_string(
        data_folder.join("data").join("motd.txt")).unwrap(),
        "welcome!\n");
    assert!(data_folder.join("velors.py").exists());
    assert!(mgr.has_listeners("player.chat", "before"));
    let msg = mgr.execute_plugin_command(
        "hello", "hello",
        json!({"id": 1, "name": "Steve", "op": false}),
        vec![]).unwrap();
    assert!(msg.contains("salam Steve"), "msg: {}", msg);
    let info = mgr.handle_host_call(
        "hello", "plugin.info", &json!({})).unwrap();
    assert_eq!(info["form"], "single-file");
    assert!(info["file"].as_str().unwrap().ends_with("hello.py"));
    let info_text = mgr.plugins_command(&["info", "hello"]);
    assert!(info_text.contains("single file"), "{}", info_text);
    assert!(info_text.contains("data folder:"), "{}", info_text);
    mgr.disable("hello").unwrap();
    mgr.enable("hello").unwrap();
    assert!(mgr.reload(Some("hello")).contains("reloaded"));
    mgr.disable("hello").unwrap();
    drop(mgr);

    // User edits + plugin update: edits survive, new default
    // keys merge in, backup kept, default file not overwritten.
    std::fs::write(data_folder.join("config.toml"),
        "greeting = \"edited\"\ncount = 9\n").unwrap();
    std::fs::write(data_folder.join("data").join("motd.txt"),
        "my motd\n").unwrap();
    write_single_python(&dir, "1.1.0",
        "greeting = \"salam\"\ncount = 3\nnew_key = \"fresh\"\n",
        "salam");
    let mut mgr = PluginManager::new(dir.clone(), true);
    mgr.load_all();
    let cfg = mgr.handle_host_call(
        "hello", "config.get", &json!({})).unwrap();
    assert_eq!(cfg["greeting"], "edited");
    assert_eq!(cfg["count"], 9);
    assert_eq!(cfg["new_key"], "fresh");
    assert!(std::fs::read_to_string(
        data_folder.join("config.toml.bak")).unwrap()
        .contains("edited"));
    assert_eq!(std::fs::read_to_string(
        data_folder.join("data").join("motd.txt")).unwrap(),
        "my motd\n");
    mgr.disable("hello").unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn archives_refused_folder_plugin_still_loads() {
    let dir = temp_dir("archives");
    for name in ["a.zip", "b.rsar", "c.jar", "d.phar",
                 "README.md", "permissions.json"] {
        std::fs::write(dir.join("plugins").join(name),
            b"not a plugin").unwrap();
    }
    // Legacy folder form, unchanged.
    let pdir = dir.join("plugins").join("legacy");
    std::fs::create_dir_all(&pdir).unwrap();
    std::fs::write(pdir.join("velors-plugin.toml"), r#"
id = "legacy"
name = "Legacy"
version = "1.0.0"
api = "0.1"
[runtime]
kind = "wasm"
entry = "main.wasm"
"#).unwrap();
    std::fs::write(pdir.join("config.default.toml"),
        "greeting = \"hi\"\n").unwrap();
    let mut mgr = PluginManager::new(dir.clone(), true);
    mgr.load_all();
    let list = mgr.plugins_command(&["list"]);
    assert!(list.contains("legacy"), "list: {}", list);
    assert!(!list.contains("a.zip"), "list: {}", list);
    assert!(std::fs::read_to_string(
        pdir.join("config.toml")).unwrap()
        .contains("greeting = \"hi\""));
    assert!(pdir.join("data").is_dir());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn single_file_wasm_descriptor_and_data_folder() {
    let dir = temp_dir("wasm");
    let descriptor = json!({
        "id": "webplug", "name": "Web Plug", "version": "1.2.0",
        "api": "0.1", "capabilities": ["config", "kv"],
        "default_config": "greeting = \"wasm\"\n",
        "default_files": {"data/motd.txt": "from wasm\n"},
    }).to_string();
    let mut module: Vec<u8> = b"\0asm\x01\0\0\0".to_vec();
    let name = b"velors.plugin";
    let mut section: Vec<u8> = vec![name.len() as u8];
    section.extend_from_slice(name);
    section.extend_from_slice(descriptor.as_bytes());
    module.push(0);
    let mut size = section.len();
    loop {
        let mut byte = (size & 0x7f) as u8;
        size >>= 7;
        if size > 0 {
            byte |= 0x80;
        }
        module.push(byte);
        if size == 0 {
            break;
        }
    }
    module.extend_from_slice(&section);
    std::fs::write(dir.join("plugins").join("webplug.wasm"),
        &module).unwrap();
    let mut mgr = PluginManager::new(dir.clone(), true);
    mgr.load_all();
    let data_folder = dir.join("plugins").join("webplug");
    assert!(std::fs::read_to_string(
        data_folder.join("config.toml")).unwrap()
        .contains("greeting = \"wasm\""));
    assert_eq!(std::fs::read_to_string(
        data_folder.join("data").join("motd.txt")).unwrap(),
        "from wasm\n");
    let info = mgr.plugins_command(&["info", "webplug"]);
    assert!(info.contains("webplug.wasm"), "{}", info);
    assert!(info.contains("single file"), "{}", info);
    let _ = std::fs::remove_dir_all(&dir);
}
