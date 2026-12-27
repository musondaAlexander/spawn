// Totals come live from GitHub. The daily record (branch `stats`, written by
// .github/workflows/downloads.yml) says how they grew.
const RELEASES = "https://api.github.com/repos/musondaAlexander/spawn/releases?per_page=100";
const RECORD = "https://raw.githubusercontent.com/musondaAlexander/spawn/stats/downloads.csv";

const system = (name) => (/windows/i.test(name) ? "windows" : /linux/i.test(name) ? "linux" : null);
const EDITIONS = [["Client", /client/i], ["Controller", /control/i], ["Server", /server/i]];
const put = (id, text) => { document.getElementById(id).textContent = text; };
const number = (n) => n.toLocaleString("en");

function growth(csv, total, days) {
  const perDay = new Map();
  for (const line of csv.trim().split("\n").slice(1)) {
    const [day, , file, count] = line.split(",");
    if (system(file)) perDay.set(day, (perDay.get(day) ?? 0) + Number(count));
  }
  const since = new Date(Date.now() - days * 864e5).toISOString().slice(0, 10);
  const before = [...perDay.keys()].filter((day) => day <= since).sort().pop();
  return before ? `${number(Math.max(0, total - perDay.get(before)))}` : "Not enough days recorded yet";
}

async function show() {
  const answer = await fetch(RELEASES);
  if (!answer.ok) throw new Error(`GitHub answered ${answer.status}`);
  const releases = (await answer.json()).filter((release) => !release.draft);
  const rows = document.getElementById("versions");
  let total = 0;
  const editions = new Map(EDITIONS.map(([name]) => [name, 0]));
  for (const release of releases) {
    const counts = { windows: 0, linux: 0 };
    for (const asset of release.assets) {
      const kind = system(asset.name);
      if (!kind) continue;
      counts[kind] += asset.download_count;
      const edition = EDITIONS.find(([, file]) => file.test(asset.name));
      if (edition) editions.set(edition[0], editions.get(edition[0]) + asset.download_count);
    }
    total += counts.windows + counts.linux;
    const row = rows.insertRow();
    const name = document.createElement("th");
    name.scope = "row";
    name.textContent = release.tag_name;
    row.append(name);
    for (const n of [counts.windows, counts.linux, counts.windows + counts.linux]) {
      const cell = row.insertCell();
      cell.className = "num";
      cell.textContent = number(n);
    }
  }
  for (const [name, count] of editions) {
    const row = document.getElementById("editions").insertRow();
    const label = document.createElement("th");
    label.scope = "row";
    label.textContent = name;
    const cell = document.createElement("td");
    cell.className = "num";
    cell.textContent = number(count);
    row.append(label, cell);
  }
  put("total", number(total));
  put("state", releases.length ? "downloads of the setup files, all versions" : "No version has been released yet.");
  document.getElementById("detail").hidden = !releases.length;
  const record = await fetch(RECORD).then((r) => (r.ok ? r.text() : "")).catch(() => "");
  put("week", growth(record, total, 7));
  put("month", growth(record, total, 30));
}

show().catch((error) => put("state", `The numbers could not be loaded (${error.message}). Try again in a few minutes.`));
