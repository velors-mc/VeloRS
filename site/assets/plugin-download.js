/* velors Plugin Store: single-file plugin download.
   Every store plugin downloads as ONE ready-to-install file:
   a native library (multiworld.so on Linux, multiworld.dll on
   Windows), a portable wasm module (multiworld.wasm), or a single
   script file (scorehud.php, showcase.py).
   The visitor drops that one file into plugins/ and restarts.
   No archive is ever built in the browser and no archive is
   offered as a download or as an install method.
   A binary may be stored base64-encoded in the repository
   (libmultiworld.so.b64); it is decoded here and saved under its
   real single-file name (multiworld.so). */
(function () {
  'use strict';

  function save(blob, name) {
    var url = URL.createObjectURL(blob);
    var a = document.createElement('a');
    a.href = url;
    a.download = name;
    document.body.appendChild(a);
    a.click();
    a.remove();
    setTimeout(function () { URL.revokeObjectURL(url); }, 4000);
  }

  function decodeBase64(text) {
    var bin = atob(text.replace(/\s+/g, ''));
    var data = new Uint8Array(bin.length);
    for (var i = 0; i < bin.length; i++) data[i] = bin.charCodeAt(i);
    return new Blob([data], { type: 'application/octet-stream' });
  }

  /* Buttons rendered by the plugin-page generator:
     <button data-plugin-file='{"name":"multiworld.so",
       "url":"https://raw.githubusercontent.com/.../libmultiworld.so.b64",
       "encoding":"base64"}'>Download multiworld.so</button>
     encoding is "base64" for binaries stored encoded in the repo
     and omitted for plain single files (.py / .php / raw .so). */
  document.querySelectorAll('[data-plugin-file]').forEach(function (btn) {
    btn.addEventListener('click', function (ev) {
      ev.preventDefault();
      if (btn.disabled || btn.dataset.busy) return;
      var f;
      try { f = JSON.parse(btn.dataset.pluginFile); } catch (e) { return; }
      if (!f || !f.url || !f.name) return;
      var label = btn.innerHTML;
      btn.dataset.busy = '1';
      btn.textContent = 'Downloading ' + f.name + '…';
      fetch(f.url).then(function (r) {
        if (!r.ok) throw new Error(f.name + ' ' + r.status);
        return f.encoding === 'base64' ? r.text() : r.blob();
      }).then(function (body) {
        save(f.encoding === 'base64' ? decodeBase64(body) : body, f.name);
        btn.textContent = 'Downloaded ' + f.name + ' ✓';
      }).catch(function () {
        btn.textContent = 'Download failed — try again';
      }).then(function () {
        setTimeout(function () {
          btn.innerHTML = label;
          delete btn.dataset.busy;
        }, 3000);
      });
    });
  });
})();
