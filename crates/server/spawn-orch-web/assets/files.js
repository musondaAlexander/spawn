// Sending files to a computer: dropped on the page, or chosen. Each file is
// one request with its bytes as the body, so nothing is held in memory.
// Names are only ever added as text.
"use strict";

(() => {
  const area = document.querySelector("[data-drop]");
  if (!area) return;
  const AT_ONCE = 3;
  const { drop: target, csrf } = area.dataset;
  // On the screen's page the list is elsewhere than where files are dropped.
  const part = (name) => document.querySelector(`[data-${name}]`);
  const moving = part("moving");
  const says = part("says");

  const waiting = [];
  let running = 0;
  let arrived = false;

  const count = (n, word) => `${n.toLocaleString()} ${word}${n === 1 ? "" : "s"}`;
  function size(bytes) {
    for (const [unit, scale] of [["GB", 2 ** 30], ["MB", 2 ** 20], ["KB", 2 ** 10]]) {
      if (bytes >= scale) return `${(Math.floor(bytes / scale * 10) / 10).toFixed(1)} ${unit}`;
    }
    return count(bytes, "byte");
  }

  // ---- one row for each thing that was dropped: a file, or a whole folder --

  function row(name) {
    const item = document.createElement("li");
    const title = document.createElement("strong");
    const state = document.createElement("span");
    const bar = document.createElement("progress");
    const stop = document.createElement("button");
    title.textContent = name;
    bar.max = 1;
    bar.value = 0;
    bar.setAttribute("aria-label", name);
    stop.type = "button";
    stop.className = "quiet";
    stop.textContent = "Stop";
    item.append(title, state, stop, bar);
    moving.append(item);
    moving.hidden = false;
    const batch = {
      name, item, state, bar, stop,
      files: 0, done: 0, total: 0, whole: 0, sent: new Map(), wrong: [], requests: new Set(),
      stopped: false, read: false, since: Date.now(), at: 0,
    };
    stop.addEventListener("click", () => {
      batch.stopped = true;
      for (const request of batch.requests) request.abort();
      show(batch, true);
    });
    return batch;
  }

  function show(batch, now) {
    if (!now && Date.now() - batch.at < 100) return;
    batch.at = Date.now();
    let sent = batch.whole;
    for (const bytes of batch.sent.values()) sent += bytes;
    batch.bar.value = batch.total ? sent / batch.total : 0;
    const over = batch.read && batch.requests.size === 0 && (batch.stopped || batch.done === batch.files);
    if (!over) {
      const seconds = (Date.now() - batch.since) / 1000;
      const pace = seconds > 1 ? `, ${size(Math.round(sent / seconds))} a second` : "";
      const which = batch.files > 1 ? `${batch.done} of ${count(batch.files, "file")}, ` : "";
      batch.state.textContent = `${which}${size(sent)} of ${size(batch.total)}${pace}`;
      return;
    }
    batch.stop.remove();
    batch.bar.remove();
    const good = batch.done - batch.wrong.length;
    batch.item.className = batch.wrong.length ? "bad" : "";
    if (batch.stopped) {
      batch.state.textContent = good ? `Stopped after ${count(good, "file")}` : "Stopped, nothing was saved";
    } else if (batch.files === 0) {
      batch.state.textContent = "Not sent: there are no files in it";
    } else if (batch.wrong.length === 0) {
      batch.state.textContent = batch.files > 1 ? `${count(good, "file")} sent, ${size(batch.total)}` : `Sent, ${size(batch.total)}`;
    } else {
      const [name, why] = batch.wrong[0];
      const which = batch.files > 1 ? `${count(batch.wrong.length, "file")} not sent, the first is ${name}. ` : "Not sent. ";
      batch.state.textContent = which + why;
    }
  }

  // ---- sending ------------------------------------------------------------

  function next() {
    while (running < AT_ONCE && waiting.length > 0) {
      const { batch, file, path } = waiting.shift();
      if (!batch.stopped) send(batch, file, path);
    }
    if (running > 0 || waiting.length > 0) return;
    if (arrived) refresh();
    arrived = false;
  }

  function send(batch, file, path) {
    const request = new XMLHttpRequest();
    const join = target.includes("?") ? "&" : "?";
    running += 1;
    batch.requests.add(request);
    const end = (why, saved) => {
      running -= 1;
      batch.requests.delete(request);
      batch.sent.delete(request);
      if (!batch.stopped || !why) {
        batch.done += 1;
        batch.whole += file.size;
        if (why) batch.wrong.push([path, why]);
      }
      if (saved) {
        arrived = true;
        if (batch.files === 1 && !batch.stopped) said(`Saved as ${saved}`);
      }
      show(batch, true);
      next();
    };
    request.upload.addEventListener("progress", (event) => {
      batch.sent.set(request, Math.min(event.loaded, file.size));
      show(batch);
    });
    request.addEventListener("load", () => {
      if (request.status === 200) {
        end("", JSON.parse(request.responseText).path);
      } else if (request.getResponseHeader("content-type")?.startsWith("text/plain")) {
        end(request.responseText);
      } else if (request.status === 401) {
        end("You are signed out. Open Spawn Dashboard again.");
      } else {
        end("This page is out of date. Reload it, then try again.");
      }
    });
    request.addEventListener("error", () => end("The connection was lost, or the file cannot be read. Try again."));
    request.addEventListener("abort", () => end("Stopped."));
    request.open("POST", `${target}${join}name=${encodeURIComponent(path)}`);
    request.setRequestHeader("X-Spawn-Csrf", csrf);
    // A Blob without a type: the server takes only bytes.
    request.send(file.slice(0, file.size, "application/octet-stream"));
  }

  function said(words) {
    says.textContent = words;
  }

  function add(batch, file, path) {
    batch.files += 1;
    batch.total += file.size;
    waiting.push({ batch, file, path });
    next();
  }

  // ---- what was dropped ----------------------------------------------------

  const fileOf = (entry) => new Promise((good, bad) => entry.file(good, bad));
  const someOf = (reader) => new Promise((good, bad) => reader.readEntries(good, bad));

  async function walk(batch, entry, path) {
    if (batch.stopped) return;
    if (entry.isFile) {
      add(batch, await fileOf(entry), path);
      return;
    }
    const reader = entry.createReader();
    // It gives a hundred or so at a time, and nothing at the end.
    for (;;) {
      const entries = await someOf(reader);
      if (entries.length === 0) return;
      for (const inner of entries) await walk(batch, inner, `${path}/${inner.name}`);
    }
  }

  async function take(entry) {
    const batch = row(entry.name);
    try {
      await walk(batch, entry, entry.name);
    } catch {
      batch.files += 1;
      batch.done += 1;
      batch.wrong.push([entry.name, "This browser could not read it."]);
    }
    batch.read = true;
    show(batch, true);
  }

  function takeFiles(files) {
    for (const file of files) {
      const batch = row(file.name);
      batch.read = true;
      add(batch, file, file.name);
    }
  }

  // ---- dragging -------------------------------------------------------------

  const hasFiles = (event) => event.dataTransfer?.types.includes("Files");
  // Beside the area, the browser would open the file and leave the page.
  for (const kind of ["dragover", "drop"]) {
    window.addEventListener(kind, (event) => {
      if (!hasFiles(event)) return;
      event.preventDefault();
      if (!area.contains(event.target)) event.dataTransfer.dropEffect = "none";
    });
  }
  let depth = 0;
  const aim = (change) => {
    depth = change === 0 ? 0 : Math.max(0, depth + change);
    area.classList.toggle("over", depth > 0);
  };
  area.addEventListener("dragenter", (event) => { if (hasFiles(event)) aim(1); });
  area.addEventListener("dragleave", (event) => { if (hasFiles(event)) aim(-1); });
  area.addEventListener("dragover", (event) => { if (hasFiles(event)) event.dataTransfer.dropEffect = "copy"; });
  area.addEventListener("drop", (event) => {
    aim(0);
    if (!hasFiles(event)) return;
    said("");
    // The entries are gone once this function has returned.
    const items = Array.from(event.dataTransfer.items, (item) => item.webkitGetAsEntry?.()).filter(Boolean);
    if (items.length > 0) items.forEach(take);
    else takeFiles(event.dataTransfer.files);
  });

  const choose = area.querySelector("[data-choose]");
  if (choose) {
    const input = choose.querySelector("input");
    choose.hidden = false;
    choose.querySelector("button").addEventListener("click", () => input.click());
    input.addEventListener("change", () => {
      said("");
      takeFiles(Array.from(input.files));
      input.value = "";
    });
  }

  window.addEventListener("beforeunload", (event) => {
    if (running > 0) event.preventDefault();
  });

  // ---- the list -------------------------------------------------------------

  async function refresh() {
    const list = document.getElementById("listing");
    if (!list) return;
    try {
      const response = await fetch(location.href, { headers: { "X-Spawn-Refresh": "1" } });
      if (!response.ok) return;
      const page = new DOMParser().parseFromString(await response.text(), "text/html");
      const fresh = page.getElementById("listing");
      if (fresh && !list.contains(document.activeElement)) list.replaceChildren(...fresh.childNodes);
    } catch {
      // The next visit shows them.
    }
  }

  // Chrome and Edge let a file be dragged from the list to the desktop.
  document.addEventListener("dragstart", (event) => {
    const link = event.target.closest?.("a[data-file]");
    if (!link) return;
    const name = link.dataset.file.replaceAll(":", "_");
    event.dataTransfer.setData("DownloadURL", `application/octet-stream:${name}:${link.href}`);
    event.dataTransfer.effectAllowed = "copy";
  });
})();
