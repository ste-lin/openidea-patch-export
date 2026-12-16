// PatchExport 导出对话框：和插件之间用 openidea.postMessage / onMessage 通信。
// 发给插件的是按行分隔的文本，第一行是操作；插件发来的是 JSON。
(function () {
  "use strict";
  const $ = (id) => document.getElementById(id);
  const send = (...lines) => openidea.postMessage(lines.join("\n"));

  let state = { files: [], checked: [], bases: [], structures: [] };
  let checked = [];
  let busy = false;

  function applyTheme(theme) {
    if (!theme || !theme.vars) return;
    for (const [k, v] of Object.entries(theme.vars)) document.documentElement.style.setProperty(k, v);
  }
  applyTheme(openidea.theme);

  function setBusy(on, text) {
    busy = on;
    document.body.classList.toggle("busy", on);
    $("export").disabled = on || !checked.some(Boolean);
    $("export").textContent = on ? "导出中…" : "导出…";
    if (text) $("status").textContent = text;
  }

  function showNote(text, isError) {
    const note = $("note");
    note.hidden = !text;
    note.textContent = text || "";
    note.classList.toggle("error", !!isError);
  }

  function renderStructures() {
    const sel = $("structure");
    sel.textContent = "";
    for (const s of state.structures) {
      const o = document.createElement("option");
      o.value = s.key;
      o.textContent = s.label;
      sel.appendChild(o);
    }
  }

  function renderList() {
    const list = $("list");
    const q = $("filter").value.trim().toLowerCase();
    list.textContent = "";
    state.files.forEach((f, i) => {
      if (q && !f.toLowerCase().includes(q)) return;
      const slash = f.lastIndexOf("/");
      const li = document.createElement("li");
      const label = document.createElement("label");
      const box = document.createElement("input");
      box.type = "checkbox";
      box.checked = !!checked[i];
      box.addEventListener("change", () => { checked[i] = box.checked; updateCounts(); });
      const name = document.createElement("span");
      name.className = "name";
      name.textContent = f.slice(slash + 1);
      const dir = document.createElement("span");
      dir.className = "dir";
      dir.textContent = slash > 0 ? f.slice(0, slash) : "";
      dir.title = f;
      label.append(box, name, dir);
      li.appendChild(label);
      list.appendChild(li);
    });
    if (!list.children.length) {
      const li = document.createElement("li");
      li.className = "empty";
      li.textContent = state.files.length ? "没有匹配筛选的文件" : "没有可导出的文件";
      list.appendChild(li);
    }
    updateCounts();
  }

  function updateCounts() {
    const n = state.files.length;
    const x = checked.filter(Boolean).length;
    $("count").textContent = n ? `已选 ${x} / ${n} 个文件` : "文件";
    $("all").checked = n > 0 && x === n;
    $("all").indeterminate = x > 0 && x < n;
    $("export").disabled = busy || x === 0;
    $("status").textContent = `已选 ${x} / ${n} 个文件`;
  }

  function render(s) {
    state = s;
    checked = (s.checked || s.files.map(() => true)).slice();

    const base = $("base");
    base.textContent = "";
    const hasBases = s.bases && s.bases.length > 0;
    base.hidden = !hasBases;
    $("source").textContent = hasBases ? "" : (s.source || "");
    if (hasBases) {
      if (!s.base) {
        const o = document.createElement("option");
        o.value = "";
        o.textContent = s.source || "按提交号";
        base.appendChild(o);
      }
      for (const b of s.bases) {
        const o = document.createElement("option");
        o.value = b.key;
        o.textContent = b.label;
        base.appendChild(o);
      }
      base.value = s.base || "";
    }

    $("hashes").value = s.hashes || "";
    showNote(s.note, false);

    renderStructures();
    if (s.settings) {
      $("source-code").checked = !!s.settings.source;
      $("structure").value = s.settings.structure;
    }
    renderList();
    setBusy(false);
  }

  // 插件打好的 zip：弹出「另存为」，保存后告诉插件路径
  async function save(msg) {
    const bin = atob(msg.data);
    const bytes = new Uint8Array(bin.length);
    for (let i = 0; i < bin.length; i++) bytes[i] = bin.charCodeAt(i);
    if (msg.warnings) showNote(msg.warnings, false);
    setBusy(true, `已打包 ${msg.count} 个文件，选择保存位置…`);
    let path = null;
    try {
      path = await openidea.saveFile({ name: msg.name, data: bytes });
    } catch (e) {
      setBusy(false);
      showNote("保存失败：" + (e && e.message ? e.message : e), true);
      updateCounts();
      return;
    }
    if (!path) {
      setBusy(false);
      updateCounts();
      $("status").textContent = "已取消保存，可以重新点「导出…」";
      return;
    }
    send("saved", path);
  }

  openidea.onMessage((text) => {
    let msg;
    try { msg = JSON.parse(text); } catch (_) { return; }
    switch (msg.op) {
      case "state": render(msg); break;
      case "save": save(msg); break;
      case "busy": setBusy(true, msg.text); break;
      case "idle": setBusy(false); updateCounts(); break;
      case "error": setBusy(false); showNote(msg.message, true); updateCounts(); break;
      case "done": openidea.dialog.close(); break;
    }
  });

  $("base").addEventListener("change", () => {
    if (!$("base").value) return;
    setBusy(true, "读取改动…");
    send("base", $("base").value);
  });
  const listHashes = () => {
    const v = $("hashes").value.trim();
    if (!v) return;
    setBusy(true, "读取这些提交的改动…");
    send("hashes", v);
  };
  $("list-hashes").addEventListener("click", listHashes);
  $("hashes").addEventListener("keydown", (e) => { if (e.key === "Enter") { e.preventDefault(); listHashes(); } });
  $("clipboard").addEventListener("click", () => { setBusy(true, "读取剪贴板…"); send("clipboard"); });
  $("filter").addEventListener("input", renderList);
  $("all").addEventListener("change", () => {
    const on = $("all").checked;
    const q = $("filter").value.trim().toLowerCase();
    state.files.forEach((f, i) => { if (!q || f.toLowerCase().includes(q)) checked[i] = on; });
    renderList();
  });
  $("cancel").addEventListener("click", () => openidea.dialog.close());
  $("export").addEventListener("click", () => {
    const picked = checked.map((c, i) => (c ? i : -1)).filter((i) => i >= 0);
    if (!picked.length || busy) return;
    showNote(state.note, false);
    setBusy(true, "收集 class 并打包…");
    send("export", $("structure").value, $("source-code").checked ? "yes" : "no", picked.join(","));
  });

  send("ready");
})();
