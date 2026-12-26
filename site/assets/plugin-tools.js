/* velors Tools: make a single-file plugin.
   Script plugins (Python / PHP) are packaged into ONE ready file
   right here in the browser: manifest header + SDK + your code,
   saved as <id>.py or <id>.php. Drop it into plugins/, restart.
   Native plugins (Rust) cannot honestly be compiled in a browser,
   so this tool generates a ready project plus a one-click GitHub
   Actions workflow; the workflow compiles on GitHub and publishes
   the single .so / .dll / .wasm files as release downloads. No archive is
   produced or offered anywhere in this flow. */
(function () {
  'use strict';

  function esc(s) {
    return String(s).replace(/[&<>"]/g, function (c) {
      return { '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;' }[c];
    });
  }
  function save(name, text) {
    var a = document.createElement('a');
    a.href = URL.createObjectURL(new Blob([text], { type: 'text/plain' }));
    a.download = name;
    a.textContent = 'Download ' + name;
    a.className = 'btn store';
    a.style.margin = '6px 6px 0 0';
    return a;
  }
  function readFile(input) {
    var f = input && input.files && input.files[0];
    return f ? f.text() : Promise.resolve('');
  }
  function manifestToml(id, name, kind, entry, caps) {
    return 'id = "' + id + '"\nname = "' + name + '"\nversion = "1.0.0"\n' +
      'api = "0.1"\n\n[runtime]\nkind = "' + kind + '"\nentry = "' + entry + '"\n\n' +
      '[capabilities]\n' +
      caps.map(function (c) { return c.replace(/\./g, '_') + ' = true'; }).join('\n') + '\n';
  }
  /* Single-file manifest header: the loader reads the one-line
     `velors-plugin: {json}` comment at the top of the file, then
     creates plugins/<id>/ with config.toml and data/ on first load. */
  function header(lang, id, name, caps) {
    var d = { id: id, name: name, version: '1.0.0', api: '0.1',
      capabilities: caps, default_config: '' };
    var line = 'velors-plugin: ' + JSON.stringify(d);
    return lang === 'python' ? '# ' + line + '\n' : '// ' + line + '\n';
  }

  var TEMPLATES = {
    python: function (id, name, cls) {
      return 'from velors import Plugin, on, command\n\n' +
        'class ' + cls + '(Plugin):\n' +
        '    def on_enable(self):\n        self.log("enabled")\n\n' +
        '    @on("player.join")\n    def joined(self, e):\n' +
        '        e.player.send_message("Welcome!")\n\n' +
        '    @command("hello", description="Say hello")\n' +
        '    def hello(self, sender, args):\n        return "Hello, " + sender.name + "!"\n\n' +
        'if __name__ == "__main__":\n    ' + cls + '().run()\n';
    },
    php: function (id, name, cls) {
      return '<?php\ndeclare(strict_types=1);\nrequire __DIR__ . \'/Velors.php\';\n\n' +
        'use Velors\\{PluginBase, On, Command};\n\n' +
        'final class ' + cls + ' extends PluginBase {\n' +
        '    public function onEnable(): void { $this->log("enabled"); }\n\n' +
        '    #[On("player.join")]\n    public function joined($e): void {\n' +
        '        $e->player->sendMessage("Welcome!");\n    }\n}\n' +
        '(new ' + cls + '())->run();\n';
    },
    rust: function (id, name, cls) {
      return 'use velors_plugin_sdk::*;\n\n' +
        '#[derive(Default)]\nstruct ' + cls + ';\n\n' +
        'impl Plugin for ' + cls + ' {\n' +
        '    fn on_enable(&mut self, ctx: &mut Context) { ctx.log("enabled"); }\n}\n\n' +
        'export_plugin!(' + cls + ', descriptor = r#"{"id":"' + id + '","name":"' + name + '","version":"1.0.0","api":"0.1","capabilities":["chat.send"],"default_config":""}"#);\n';
    }
  };

  function packScript(lang, id, name, caps, code, sdk, toml) {
    var entry = id + (lang === 'python' ? '.py' : '.php');
    var manifest = toml.trim() ? toml :
      manifestToml(id, name, 'subprocess', entry, caps);
    var body = code;
    if (sdk.trim()) {
      if (lang === 'python') {
        body = body.replace(/^\s*(from\s+velors\s+import.*|import\s+velors.*)$/m, '');
        body = sdk.replace(/\s+$/, '') + '\n\n\n' + body.replace(/^\s+/, '');
      } else {
        body = body.replace(/require[^;]*Velors\.php[^;]*;/, '');
        var sdkBody = sdk.replace(/^\s*<\?php/, '').replace(/\?>\s*$/, '');
        body = body.replace(/^\s*<\?php/, '<?php\n' + sdkBody.replace(/^\s+/, ''));
      }
    }
    var out = lang === 'python'
      ? header(lang, id, name, caps) + '\n' + body
      : body.replace(/^\s*<\?php/, '<?php\n' + header(lang, id, name, caps));
    return { file: entry, text: out };
  }

  function nativeProject(id, name, caps, code, toml) {
    var lib = id.replace(/-/g, '_');
    var cargo = '[package]\nname = "' + id + '"\nversion = "1.0.0"\nedition = "2021"\n' +
      'description = "' + name + ' — velors plugin (native, single-file)"\n\n[workspace]\n\n' +
      '[lib]\nname = "' + lib + '"\ncrate-type = ["cdylib"]\n\n' +
      '[dependencies]\nvelors-plugin-sdk = { git = "https://github.com/velors-mc/VeloRS" }\n\n' +
      '[profile.release]\npanic = "unwind"\n';
    var workflow = 'name: Build single-file plugin\n' +
      'on:\n  workflow_dispatch:\n  push:\n    tags: ["plugin-v*"]\n' +
      'permissions:\n  contents: write\n' +
      'jobs:\n  build:\n    strategy:\n      matrix:\n        include:\n' +
      '          - os: ubuntu-latest\n            built: target/release/lib' + lib + '.so\n            file: ' + id + '.so\n            build: cargo build --release\n' +
      '          - os: windows-latest\n            built: target/release/' + lib + '.dll\n            file: ' + id + '.dll\n            build: cargo build --release\n' +
      '          - os: ubuntu-latest\n            built: target/wasm32-unknown-unknown/release/' + lib + '.wasm\n            file: ' + id + '.wasm\n            build: rustup target add wasm32-unknown-unknown && RUSTFLAGS=\'-C panic=abort\' cargo build --release --target wasm32-unknown-unknown\n' +
      '    runs-on: ${{ matrix.os }}\n    steps:\n' +
      '      - uses: actions/checkout@v4\n' +
      '      - uses: dtolnay/rust-toolchain@stable\n' +
      '      - run: ${{ matrix.build }}\n' +
      '      - name: Name the single plugin file\n        shell: bash\n' +
      '        run: cp "${{ matrix.built }}" "${{ matrix.file }}"\n' +
      '      - name: Publish the single file as a release download\n' +
      '        env:\n          GH_TOKEN: ${{ github.token }}\n        shell: bash\n' +
      '        run: |\n' +
      '          tag="plugin-v${{ github.run_number }}"\n' +
      '          gh release create "$tag" "${{ matrix.file }}" --title "' + name + ' single-file plugin" --notes "Download the one file for your OS, drop it into plugins/ and restart velors." || gh release upload "$tag" "${{ matrix.file }}" --clobber\n';
    return [
      { file: 'Cargo.toml', text: cargo },
      { file: 'lib.rs', text: code, note: 'put in src/lib.rs' },
      { file: 'velors-plugin.toml', text: toml.trim() ? toml :
          manifestToml(id, name, 'native', id + '.so', caps) },
      { file: 'build-plugin.yml', text: workflow, note: 'put in .github/workflows/' }
    ];
  }

  var form = document.getElementById('single-file-form');
  if (!form) return;
  form.addEventListener('submit', function (ev) {
    ev.preventDefault();
    var name = document.getElementById('sf-name').value.trim() || 'My Plugin';
    var id = document.getElementById('sf-id').value.trim().toLowerCase();
    var lang = document.getElementById('sf-lang').value;
    var caps = document.getElementById('sf-caps').value.split(',')
      .map(function (c) { return c.trim(); }).filter(Boolean);
    var pasted = document.getElementById('sf-code').value;
    var cls = name.replace(/[^A-Za-z0-9]/g, '') || 'MyPlugin';
    var out = document.getElementById('sf-out');
    Promise.all([
      readFile(document.getElementById('sf-src')),
      readFile(document.getElementById('sf-sdk')),
      readFile(document.getElementById('sf-manifest'))
    ]).then(function (parts) {
      var code = parts[0] || pasted || TEMPLATES[lang === 'wasm' ? 'rust' : lang](id, name, cls);
      if (lang === 'rust' || lang === 'wasm') {
        var files = nativeProject(id, name, caps, code, parts[2]);
        out.innerHTML = '<h3>Native plugin: compile on GitHub, get one file</h3>' +
          '<p>Rust cannot be compiled inside a browser, so no fake compile happens here. ' +
          'Download these project files, put them in a new GitHub repository ' +
          '(<code>lib.rs</code> goes in <code>src/</code>, <code>build-plugin.yml</code> in ' +
          '<code>.github/workflows/</code>), then open <strong>Actions → Build single-file ' +
          'plugin → Run workflow</strong>. It compiles on Linux and Windows and publishes ' +
          '<code>' + esc(id) + '.so</code>, <code>' + esc(id) + '.dll</code> and ' +
          '<code>' + esc(id) + '.wasm</code> as direct ' +
          'release downloads — one file each. Drop the file for your OS into ' +
          '<code>plugins/</code> and restart velors; its config/data folder is created ' +
          'automatically. The <code>.wasm</code> file is the portable one: same single ' +
          'file on every OS. Prefer local? <code>cargo build --release</code> for native, or ' +
          '<code>cargo build --release --target wasm32-unknown-unknown</code> for wasm, then copy ' +
          '<code>target/release/lib' + esc(id.replace(/-/g, '_')) + '.so</code> to ' +
          '<code>plugins/' + esc(id) + '.so</code>.</p>';
        files.forEach(function (f) { out.appendChild(save(f.file, f.text)); });
        return;
      }
      var packed = packScript(lang, id, name, caps, code, parts[1], parts[2]);
      out.innerHTML = '<h3>Your single-file plugin is ready</h3>' +
        '<p>Download <code>' + esc(packed.file) + '</code>, drop that one file into ' +
        '<code>plugins/</code> and restart velors. The plugin creates its own ' +
        '<code>plugins/' + esc(id) + '/</code> config/data folder on first load — ' +
        'nothing else to install.</p><pre>' + esc(packed.text.slice(0, 1200)) + '</pre>';
      out.appendChild(save(packed.file, packed.text));
    }).catch(function () {
      out.innerHTML = '<p><strong>Could not read one of the files — try again.</strong></p>';
    });
  });
})();
