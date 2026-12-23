// ---------- the S3 copy on the Export view: compare the sealed months with an S3-compatible store, send what is missing ----------
// the page only talks to this server; the server makes the S3 requests, with keys it finds itself (environment or
// ~/.config/relic-scan/s3.env). Where the copy goes is set in Settings; no key is ever typed or shown here.
let s3Timer = 0;
const S3ACT = { same: ["identical in S3", "ok"], upload: ["sent", "ok"], "would send": ["not in S3 yet", "warn"], differs: ["differs from S3", "bad"],
  missing: ["not in S3", "warn"], outdated: ["older in S3: Send updates it", "warn"], refused: ["differs from S3: not replaced", "bad"],
  "no hash": ["its copy has no hash: not compared", "bad"], changed: ["not the file that was sealed: not sent", "bad"],
  "no copy": ["not in S3, and changed here: not sent", "bad"], gone: ["gone from S3, though its lists name it", "bad"],
  cut: ["damaged in S3, and no whole file here", "bad"],
  part: ["only a part of the month: not sent", "warn"] };
function s3Card() {
  return `<div class="card" id="s3card"><h3>S3 copy <span class="muted" style="font-weight:400;font-size:13px">the sealed months, compared with the store</span></h3>
    <div id="s3body"><div class="muted">${SERVED ? "loading…" : "Needs the server: open the page through relic-scan serve or the app."}</div></div></div>`;
}
const s3Name = k => k.split("/").slice(1).join("/") || k;
// what a finished job says: the counts, and the server's notes. It counts the items, each object once: `summary` counts a month
// that is changed here twice, for older pages, and an older server leaves some of its counts out
function s3Words(j) {
  const m = j.summary, items = j.items || [], n = (...acts) => items.filter(i => acts.includes(i.action)).length;
  if (j.error) return `<div class="note bad">${esc(j.error)}</div>`;
  if (!m) return j.running ? "" : `<div class="note">Check compares each sealed month with the store and sends nothing. Send uploads what is missing and never replaces a month that differs.</div>`;
  const months = items.filter(i => i.key.endsWith(".parquet")), whole = months.filter(i => i.action === "same").length;
  const bad = n("differs", "refused", "no hash", "changed", "cut"), gone = n("missing", "gone", "no copy"), same = n("same"), sent = n("upload");
  const said = [], kept = bad ? `; <b>${fmt(bad)} not replaced</b>` : "", differ = n("no hash") ? "differ or could not be compared" : "differ";
  if (j.job === "send") said.push(`Sent ${fmt(sent)} ${sent === 1 ? "file" : "files"} (${human(m.bytes || 0)}); ${fmt(same)} already there${kept}.`);
  else if (bad || gone) said.push(`${fmt(bad)} ${differ}, ${fmt(gone)} not in S3, ${fmt(same)} identical (${fmt(items.length)} files).`);
  else said.push(whole && (whole === 1 ? "The one sealed month is identical in S3." : `All ${fmt(whole)} sealed months are identical in S3.`), n("outdated") && "Its lists there are older than this index: Send updates them.");
  // the total counts the two lists and each sealed month, also one whose file is not here
  if (!months.length) said.push(j.total > 2 ? "The files of the sealed months are not here." : "No sealed month yet: a month is sealed when it is over.");
  said.push(...(m.notes || []).map(t => esc(t).replace(/`([^`]+)`/g, "<code>$1</code>")));
  return `<div class="note${j.job !== "send" && (bad || gone) ? " bad" : ""}">${said.filter(Boolean).join("<br>")}</div>`;
}
function s3Draw(j) {
  const ok = j.configured && j.creds.ok, off = !ok || j.running, items = j.items || [];
  const where = j.configured ? `<code>${esc(j.to)}</code> ${j.endpoint ? `on <code>${esc(j.endpoint)}</code>` : "on AWS S3"} · <a href="/settings">change</a>`
    : `not set up · <a href="/settings">choose where in Settings</a>`;
  const pct = j.total ? Math.min(100, Math.round(100 * (j.done || 0) / j.total)) : 0;
  $("s3body").innerHTML = `<dl class="s3dl"><dt>Destination</dt><dd>${where}</dd>
      <dt>Keys</dt><dd><span class="s3chip ${j.creds.ok ? "ok" : "warn"}">${j.creds.ok ? "found" : "missing"}</span> ${esc(j.creds.detail)}</dd></dl>
    <div class="actions" style="margin-top:var(--sp-3)"><button class="ghost" id="s3check" ${off ? "disabled" : ""}>Check against S3</button>
      <button class="ghost" id="s3send" ${off ? "disabled" : ""}>Send sealed months</button></div>
    ${j.running ? `<div class="s3bar" role="progressbar" aria-valuenow="${pct}" aria-valuemin="0" aria-valuemax="100"><i style="width:${pct}%"></i></div>
      <div class="note">${j.job === "check" ? "Checking" : "Sending"} · ${fmt(j.done || 0)} of ${fmt(j.total || 0)} files…</div>` : ""}
    ${s3Words(j)}
    ${items.length ? `<div class="s3tab">${items.map(i => { const [t, c] = S3ACT[i.action] || [i.action, "warn"];
      return `<div class="s3row"><code>${esc(s3Name(i.key))}</code><span class="z">${human(i.size)}</span><span class="s3chip ${c}">${esc(t)}</span></div>`; }).join("")}</div>` : ""}`;
  for (const [id, what] of [["s3check", "check"], ["s3send", "send"]]) {
    const b = $(id); if (b) b.onclick = async () => {
      b.disabled = true;
      const r = await relicPost("/api/s3/" + what);
      if (!r.ok) { $("s3body").insertAdjacentHTML("beforeend", `<div class="note bad">${esc((await r.json()).error)}</div>`); b.disabled = false; return; }
      s3Poll();
    };
  }
}
async function s3Poll() {
  clearTimeout(s3Timer);
  if (!$("s3body")) return;
  let j;
  try { j = await (await fetch("/api/s3")).json(); } catch { return; }
  s3Draw(j);
  if (j.running) s3Timer = setTimeout(s3Poll, 800);
}
function s3Load() { if (SERVED) s3Poll(); }
