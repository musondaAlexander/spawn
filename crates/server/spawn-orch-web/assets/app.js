// Spawn dashboard. Everything works without this script except live updates
// and output shown inside the page. Output and names are only ever added as
// text, never as HTML.
"use strict";

const REFRESH_MS = 2500;
const BUSY_MS = 700; // while the assistant writes
const MAX_SHOWN = 2000000; // characters of output kept in the page

// A computer's code, or a server's number: digits only, in groups.
for (const field of document.querySelectorAll("[data-code], [data-number]")) {
  const [length, group] = "number" in field.dataset ? [20, 4] : [9, 3];
  const groups = new RegExp(`(\\d{${group}})(?=\\d)`, "g");
  field.addEventListener("input", () => {
    const digits = field.value.replace(/\D/g, "").slice(0, length);
    const atEnd = field.selectionStart === field.value.length;
    const grouped = digits.replace(groups, "$1 ");
    if (grouped !== field.value) {
      field.value = grouped;
      if (atEnd) field.setSelectionRange(grouped.length, grouped.length);
    }
  });
}

// Enter runs the command; Shift+Enter starts a new line.
for (const box of document.querySelectorAll("[data-enter-sends]")) {
  box.addEventListener("keydown", (event) => {
    if (event.key === "Enter" && !event.shiftKey && !event.isComposing) {
      event.preventDefault();
      box.form.requestSubmit();
    }
  });
}

// Questions to start with: they are put in the box, not sent.
for (const ideas of document.querySelectorAll("[data-ideas]")) {
  ideas.hidden = false;
  ideas.addEventListener("click", (event) => {
    const box = document.getElementById("text");
    if (event.target.localName !== "button" || !box) return;
    box.value = event.target.textContent;
    box.focus();
  });
}

// A second click must not send a form twice (downloads may be repeated).
for (const form of document.querySelectorAll("form")) {
  form.addEventListener("submit", (event) => {
    if (form.dataset.sent && Date.now() - Number(form.dataset.sent) < 3000) event.preventDefault();
    form.dataset.sent = String(Date.now());
  });
}

function localTimes(root) {
  for (const time of root.querySelectorAll("time[data-unix]")) {
    const date = new Date(Number(time.dataset.unix) * 1000);
    time.dateTime = date.toISOString();
    time.title = date.toLocaleString();
  }
}
localTimes(document);

// Finding a computer among the tiles.
const find = document.querySelector("[data-find]");
function sift() {
  const tiles = document.querySelectorAll("[data-tiles] .tile");
  if (!find || tiles.length === 0) return;
  const words = find.elements.find.value.toLowerCase().split(/\s+/).filter(Boolean);
  const show = find.elements.show.value;
  let shown = 0;
  for (const tile of tiles) {
    const text = tile.dataset.words.toLowerCase();
    // The code also without its spaces, as people type it.
    const hit = words.every((word) => text.includes(word) || text.replace(/\s/g, "").includes(word));
    const online = tile.classList.contains("live");
    const fits = hit && (show === "" || online === (show === "live"));
    tile.parentElement.hidden = !fits;
    if (fits) shown += 1;
  }
  document.querySelector("[data-none]").hidden = shown > 0;
}
if (find) {
  find.hidden = false;
  find.addEventListener("input", sift);
  find.addEventListener("submit", (event) => event.preventDefault());
  sift(); // a browser going back keeps what was typed
}

// Live regions: fetch this page again and replace the parts that changed.
const notice = document.getElementById("link-lost");
function say(text) {
  if (!notice) return;
  notice.textContent = text;
  notice.hidden = !text;
}

const seen = new Map();
for (const region of document.querySelectorAll("[data-live]")) seen.set(region.id, region.innerHTML);

// A conversation follows what is new at its end, unless someone reads above.
const chat = document.querySelector("[data-follow]");
// On a small screen the whole page scrolls, else only the conversation.
const pane = document.querySelector("[data-scroll]");
const scroller = () =>
  pane && getComputedStyle(pane).overflowY !== "visible" ? pane : document.documentElement;
const toEnd = () => { scroller().scrollTop = scroller().scrollHeight; };
if (chat) {
  history.scrollRestoration = "manual";
  toEnd();
}

async function refresh() {
  const box = scroller();
  const atEnd = chat && box.scrollHeight - box.scrollTop - box.clientHeight < 80;
  const going = await renew();
  if (atEnd) toEnd();
  return going;
}

const told = chat ? Array.from(chat.children, (item) => item.outerHTML) : [];
function grow(region, fresh) {
  const items = Array.from(fresh.children);
  items.forEach((item, at) => {
    if (told[at] === item.outerHTML) return;
    told[at] = item.outerHTML;
    const copy = item.cloneNode(true);
    if (region.children[at]) region.children[at].replaceWith(copy);
    else region.append(copy);
  });
  while (region.children.length > items.length) region.lastElementChild.remove();
  told.length = items.length;
}

async function renew() {
  let response;
  try {
    response = await fetch(location.href, { headers: { "X-Spawn-Refresh": "1" } });
  } catch {
    say("Spawn Control is not answering. Trying again…");
    return true;
  }
  if (response.status === 401) {
    say("You are signed out. Open Spawn Dashboard from the Start menu, or run spawn dashboard in a terminal.");
    return false;
  }
  // The page has moved on, e.g. a call was accepted: go along.
  if (response.redirected && new URL(response.url).origin === location.origin) {
    location.assign(response.url);
    return false;
  }
  // An error answer (or a page shown after a form) is left as it is.
  if (!response.ok) return true;
  say("");
  const page = new DOMParser().parseFromString(await response.text(), "text/html");
  localTimes(page);
  for (const [id, before] of seen) {
    const region = document.getElementById(id);
    const fresh = page.getElementById(id);
    if (!region || !fresh || fresh.innerHTML === before) continue;
    // A conversation only grows: what was opened or marked in it stays.
    if (region === chat) {
      grow(region, fresh);
      seen.set(id, fresh.innerHTML);
      continue;
    }
    // Do not pull a link or button from under someone's keyboard focus.
    if (region.contains(document.activeElement)) continue;
    // Nor close a form that someone has open.
    if (region.querySelector("details[open]")) continue;
    region.replaceChildren(...fresh.cloneNode(true).childNodes);
    seen.set(id, fresh.innerHTML);
  }
  sift();
  return true;
}

if (seen.size > 0) {
  const pause = () => (document.querySelector("[data-busy]") ? BUSY_MS : REFRESH_MS);
  const loop = async () => {
    if (document.hidden || (await refresh())) setTimeout(loop, pause());
  };
  setTimeout(loop, pause());
}

// Output: shown as it is printed, until the command ends.
async function show(section) {
  const pre = section.querySelector("pre");
  const copy = section.querySelector("[data-copy]");
  if (copy) {
    copy.hidden = false;
    copy.addEventListener("click", async () => {
      await navigator.clipboard.writeText(pre.textContent);
      copy.textContent = "Copied";
      setTimeout(() => { copy.textContent = "Copy"; }, 2000);
    });
  }
  let response;
  try {
    response = await fetch(section.dataset.output);
  } catch {
    pre.textContent = "The output could not be loaded. Reload the page to try again.";
    return;
  }
  if (!response.ok) {
    pre.textContent = response.status === 410
      ? "This output is no longer kept. Output is deleted after 30 days."
      : "The output could not be loaded. Reload the page to try again.";
    return;
  }
  // Until something is printed there is nothing to put a screen around.
  section.dataset.empty = "";
  pre.textContent = "Nothing yet.";
  const reader = response.body.pipeThrough(new TextDecoderStream()).getReader();
  let shown = 0;
  try {
    for (;;) {
      const { done, value } = await reader.read();
      if (done) break;
      if (shown === 0) {
        delete section.dataset.empty;
        pre.textContent = "";
      }
      const following = pre.scrollHeight - pre.scrollTop - pre.clientHeight < 40;
      pre.append(value);
      shown += value.length;
      while (shown > MAX_SHOWN && pre.childNodes.length > 1) {
        shown -= pre.firstChild.length;
        pre.firstChild.remove();
      }
      if (following) pre.scrollTop = pre.scrollHeight;
    }
  } catch {
    pre.append("\n[The connection to Spawn Control was lost. Reload the page to continue.]");
    return;
  }
  if (shown === 0) {
    pre.textContent = "Nothing was printed here.";
    section.querySelector(".tools")?.remove();
  }
}
for (const section of document.querySelectorAll("[data-output]:not([data-empty])")) show(section);
