# velors-plugin: {"id":"hello-single","name":"Hello (single file)","version":"1.0.0","api":"0.1","authors":["EXBY"],"description":"Example single-file Python plugin: drop this one file into plugins/","capabilities":["chat.send","config","kv","filesystem.data"],"commands":[{"name":"hello","description":"Say hello from the plugin","params":["message:message:optional"]}],"default_config":"greeting = \"salam\"\n","default_files":{"data/motd.txt":"welcome to hello-single!\n"}}
"""Hello plugin (Python, single file) — copy this ONE file into
plugins/ and restart (or /plugins reload). No folder, no
velors-plugin.toml: the manifest, default config and default
files are embedded in the header line above. On first load the
server creates plugins/hello-single/ with config.toml, data/
and the SDK copy (velors.py) this file imports.
See docs/PLUGINS.md "Plugin forms"."""
from velors import Plugin, on, command


class Hello(Plugin):
    def on_enable(self):
        greeting = self.config.get("greeting", "salam")
        self.logger.info(f"hello-single enabled ({greeting})")

    @on("player.chat")
    def chat(self, e):
        if e.message.strip().lower() == "ping":
            e.player.send_message("pong! (az hello-single)")

    @command("hello", description="Say hello from the plugin",
             params=["message:message:optional"])
    def hello(self, sender, args):
        count = self.kv_get("hellos", 0) + 1
        self.kv_set("hellos", count)
        greeting = self.config.get("greeting", "salam")
        return f"{greeting} {sender.name}! (hello #{count})"


if __name__ == "__main__":
    Hello().run()
