//! The two small files the export writes (`meta/months.json` for the seals, `export-manifest.json` for sizes and hashes), and
//! `relic-scan export --list`: what the store holds, one line per month. No bucket listing: it reads the two with GET, so a key
//! that may only read and write objects is enough.

use super::*;

/// One month as the store knows it.
#[derive(Debug, PartialEq)]
pub struct Row {
    pub month: String,
    /// None: the store holds the month and has no seal of it
    pub rows: Option<u64>,
    pub first_ts: String,
    pub max_ts: String,
    pub sealed_at: String,
    pub resealed: u64,
    /// size and sha256 of the object in the store; None when this month was never sent (open, or sealed after the export)
    pub stored: Option<(u64, String)>,
}

impl Client {
    /// (status, body) of GET key.
    pub(super) fn get(&self, key: &str) -> Result<(u16, Vec<u8>), String> {
        let uri = self.uri(key);
        let hs = self.headers("GET", &uri, &sha256_hex(b""), None);
        let mut req = self.agent.get(format!("{}{}", self.base, uri));
        for (k, v) in hs.iter().filter(|(k, _)| k != "host") {
            req = req.header(k, v);
        }
        let resp = req.call().map_err(|e| format!("GET {key}: {e}"))?;
        let status = resp.status().as_u16();
        let body = resp.into_body().read_to_vec().map_err(|e| format!("GET {key}: {e}"))?;
        Ok((status, body))
    }
}

/// One of the two lists, as the store has it. Null when it is not there or is no JSON; None when the store does not give it
/// to this key: a key may be allowed to send files and ask for them, and not to read them.
pub(super) fn stored_list(client: &Client, key: &str) -> Result<Option<serde_json::Value>, String> {
    match client.get(key)? {
        (200, b) => Ok(Some(serde_json::from_slice(&b).unwrap_or_default())),
        (404, _) => Ok(Some(serde_json::Value::Null)),
        (401 | 403, _) => Ok(None),
        (c, _) => Err(bad_answer("GET", key, c)),
    }
}

/// The month of an object, by its file name: a copy that was moved has a manifest with the prefix it had before.
pub(super) fn month_of(key: &str) -> Option<String> {
    key.rsplit('/').next()?.strip_suffix(".parquet").map(str::to_string)
}

/// The last three years up to `now` ("YYYY-MM"), month by month.
pub(super) fn three_years(now: &str) -> Vec<String> {
    let n = now.split_once('-').and_then(|(y, m)| Some(y.parse::<u32>().ok()? * 12 + m.parse::<u32>().ok()? - 1)).unwrap_or(0);
    (n.saturating_sub(35)..=n).map(|n| format!("{:04}-{:02}", n / 12, n % 12 + 1)).collect()
}

/// The months a manifest names, with its entries.
pub(super) fn months_of(manifest: &serde_json::Value) -> BTreeMap<String, &serde_json::Value> {
    manifest["objects"].as_object().into_iter().flatten().filter_map(|(k, v)| Some((month_of(k)?, v))).collect()
}

/// An object as its HEAD describes it. What HEAD does not say (a bucket copied without its metadata has no hashes) comes from
/// the last manifest, if that is about the same object.
pub(super) fn object(sha: Option<String>, size: Option<u64>, old: &serde_json::Value) -> serde_json::Value {
    let same = sha.as_deref().is_none_or(|h| old["sha256"].as_str() == Some(h)) && size.is_none_or(|n| old["size"].as_u64() == Some(n));
    let or_old = |v: serde_json::Value, k: &str| if v.is_null() && same { old[k].clone() } else { v };
    serde_json::json!({"size": or_old(size.into(), "size"), "sha256": or_old(sha.into(), "sha256")})
}

/// Are these entries of two files? What one of them does not say is no difference.
pub(super) fn differ(a: &serde_json::Value, b: &serde_json::Value) -> bool {
    ["size", "sha256"].iter().any(|k| !a[k].is_null() && !b[k].is_null() && a[k] != b[k])
}

/// The seals for the store: the list from here, but of each month that the store holds (`there`) the seal of its object, if one is
/// known. A sealed month that it does not hold is not in it, nor what the months lack here, which the seal of each object says of it,
/// nor what a carry has brought here.
pub(super) fn seals_of_store(here: &[u8], there: &BTreeMap<String, Option<serde_json::Value>>) -> Vec<u8> {
    let Ok(mut all) = serde_json::from_slice::<serde_json::Value>(here) else { return here.to_vec() };
    let of_here = all.as_object_mut().map_or(vec![], |l| ["lost", "carried"].iter().filter_map(|k| l.remove(*k)).collect());
    let Some(months) = all["months"].as_array_mut() else { return here.to_vec() };
    let open = months.iter().filter(|m| !is_seal(m) && !there.contains_key(m["month"].as_str().unwrap_or("")));
    let mut v: Vec<serde_json::Value> = open.chain(there.values().flatten()).cloned().collect();
    v.sort_by(|a, b| a["month"].as_str().cmp(&b["month"].as_str()));
    if v == *months && of_here.iter().all(|l| *l == serde_json::json!({})) {
        return here.to_vec();
    }
    *months = v;
    serde_json::to_vec_pretty(&all).unwrap()
}

/// The month's seal in a list of seals, if it is of a file of this size: a seal is of the file whose size it names. One of the
/// two may not say.
pub(super) fn seal_of(list: &serde_json::Value, month: &str, size: Option<u64>) -> Option<serde_json::Value> {
    let m = list["months"].as_array().into_iter().flatten().find(|m| m["month"] == *month && is_seal(m))?;
    (size.is_none() || m["bytes"].as_u64().is_none_or(|b| Some(b) == size)).then(|| m.clone())
}

/// An entry of months.json with a seal; that of an open month has none.
pub(super) fn is_seal(m: &serde_json::Value) -> bool {
    m["sealed_at"].as_str().is_some_and(|t| !t.is_empty())
}

/// How many rows an entry of months.json is of.
fn rows_sealed(m: &serde_json::Value) -> Option<u64> {
    m["sealed_rows"].as_u64().filter(|&n| n > 0).or(m["rows"].as_u64())
}

/// The months in the store, and which of its two lists is missing or damaged: the other one says enough to go on.
pub fn list(o: &Opts) -> Result<(Vec<Row>, Option<String>), String> {
    let rest = o.to.strip_prefix("s3://").ok_or("--to must look like s3://bucket/prefix")?;
    let (bucket, prefix) = rest.split_once('/').unwrap_or((rest, ""));
    if bucket.is_empty() {
        return Err("--to must name a bucket: s3://bucket/prefix".into());
    }
    let prefix = if prefix.is_empty() || prefix.ends_with('/') { prefix.to_string() } else { format!("{prefix}/") };
    let client = Client::new(o, bucket)?;
    // the list, or what is wrong with it: `field` holds its months
    let fetch = |key: String, field: &str| -> Result<Result<serde_json::Value, String>, String> {
        match client.get(&key)? {
            (200, b) => Ok(match serde_json::from_slice::<serde_json::Value>(&b) {
                Ok(v) if v[field].is_array() || v[field].is_object() => Ok(v),
                Ok(_) => Err(format!("{key} is not such a list")),
                Err(e) => Err(format!("{key}: {e}")),
            }),
            (404, _) => Ok(Err(format!("{key} is not in the store"))),
            (c, _) => Err(bad_answer("GET", &key, c)),
        }
    };
    let (months, manifest) = (fetch(format!("{prefix}meta/months.json"), "months")?, fetch(format!("{prefix}export-manifest.json"), "objects")?);
    let missing = match (&months, &manifest) {
        (Err(a), Err(b)) => return Err(format!("{a}, {b}: nothing was exported to s3://{bucket}/{prefix} yet, or it is damaged there")),
        (Err(e), _) | (_, Err(e)) => Some(format!("{e}: this is what the other list says. The next export writes both")),
        _ => None,
    };
    Ok((rows(&months.unwrap_or_default(), &manifest.unwrap_or_default()), missing))
}

/// The seals joined with the manifest. Months that are open or have no rows are left out unless they were sent. A month the
/// store holds without a seal is listed too. Without a manifest (null) the seals say which months are there, and their size.
pub fn rows(months: &serde_json::Value, manifest: &serde_json::Value) -> Vec<Row> {
    let s = |v: &serde_json::Value, k: &str| v[k].as_str().unwrap_or("").to_string();
    let named = months_of(manifest);
    let object = |o: &serde_json::Value| o["size"].as_u64().map(|n| (n, s(o, "sha256")));
    let mut all: Vec<Row> = months["months"].as_array().into_iter().flatten().filter_map(|m| {
        let month = s(m, "month");
        let by_seal = manifest.is_null() && is_seal(m);
        let stored = if by_seal { m["bytes"].as_u64().map(|n| (n, String::new())) } else { named.get(&month).and_then(|o| object(o)) };
        (stored.is_some() || !s(m, "sealed_at").is_empty()).then(|| Row {
            rows: rows_sealed(m).or(Some(0)),
            first_ts: s(m, "first_ts"), max_ts: s(m, "max_ts"), sealed_at: s(m, "sealed_at"), resealed: m["resealed"].as_u64().unwrap_or(0), month, stored,
        })
    }).collect();
    for (month, o) in named {
        if all.iter().all(|r| r.month != month) {
            all.push(Row { month, rows: None, first_ts: String::new(), max_ts: String::new(), sealed_at: String::new(), resealed: 0, stored: object(o) });
        }
    }
    all.sort_by(|a, b| a.month.cmp(&b.month));
    all
}

/// What the counts of an export do not say: why months were not sent (`why`, for those that are not as they were sealed), which
/// list is wrong, and what the store did not tell.
pub(super) fn notes(items: &[Item], why: &BTreeMap<String, String>, closed: bool, unasked: &[String]) -> Vec<String> {
    let mut said: Vec<(String, Vec<String>)> = vec![];
    for (action, month) in items.iter().filter_map(|i| Some((i.action, month_of(&i.key)?))) {
        let why = why.get(&month).map_or("it is not as it was sealed", String::as_str);
        let what = match action {
            "part" => "only some of the days are in this index: not sent".into(),
            "refused" => "not the same in the store, and not replaced: written again here since, or damaged there. `relic-scan export --overwrite` replaces it".into(),
            "no hash" => "the copy in the store has no hash: not compared. `relic-scan export --overwrite` sends the month again".into(),
            "changed" => format!("{why}: not sent, and what the store has stays"),
            "no copy" => format!("not in the store, and {why}: not sent"),
            "cut" => format!("damaged in the store (its size is not that of the file that was sent), and {why}. Put the whole file back, there or here"),
            "gone" => "the lists in the store name it, but the store no longer has it, and there is no whole file here to send".into(),
            _ => continue,
        };
        match said.iter_mut().find(|s| s.0 == what) {
            Some(s) => s.1.push(month),
            None => said.push((what, vec![month])),
        }
    }
    let mut out: Vec<String> = said.into_iter().map(|(what, months)| {
        let more = if months.len() > 3 { format!(" and {} more", months.len() - 3) } else { String::new() };
        format!("{}{more}: {what}", months[..months.len().min(3)].join(", "))
    }).collect();
    for i in items.iter().filter(|i| i.action == "differs" && month_of(&i.key).is_none()) {
        out.push(format!("{}: damaged in the store, or it does not fit the months there. The next export writes it again", i.key));
    }
    if closed {
        out.push("the store does not let this key read its lists (GET is refused): \
                  the seal of a month whose file is gone here, or was refused, can be lost there".into());
    }
    if let Some(why) = unasked.first() {
        out.push(format!("{} of the months that no list in the store names could not be asked for: if one is there, the lists do not say so. {why}", unasked.len()));
    }
    out
}

/// The table `export --list` prints.
pub fn table(rows: &[Row]) -> Vec<String> {
    let day = |t: &str| t.get(..10).unwrap_or("—").to_string();
    let short = |h: &str| h.get(..8).unwrap_or("—").to_string();
    let mut out = vec![format!("{:<9} {:>11}  {:<23} {:>10}  {:<8} {}", "month", "rows", "first → last (UTC)", "size", "sha256", "sealed")];
    for r in rows {
        let (size, sha) = r.stored.as_ref().map_or(("not sent".to_string(), "—".to_string()), |(n, h)| (format!("{:.1} MB", *n as f64 / 1e6), short(h)));
        let sealed = if r.rows.is_none() { "the store has no seal of it".to_string() } else if r.sealed_at.is_empty() { "open".to_string() } else { format!("{}{}", day(&r.sealed_at), if r.resealed > 0 { format!(" (sealed again {}×)", r.resealed) } else { String::new() }) };
        out.push(format!("{:<9} {:>11}  {:<23} {:>10}  {:<8} {}", r.month, r.rows.map_or("—".to_string(), |n| n.to_string()), format!("{} → {}", day(&r.first_ts), day(&r.max_ts)), size, sha, sealed));
    }
    let (n, bytes) = rows.iter().filter_map(|r| r.stored.as_ref()).fold((0, 0u64), |(n, b), (s, _)| (n + 1, b + s));
    out.push(format!("{n} months in the store · {:.1} MB · {} rows", bytes as f64 / 1e6, rows.iter().filter(|r| r.stored.is_some()).filter_map(|r| r.rows).sum::<u64>()));
    out
}
