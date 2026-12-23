//! `relic-scan export --to s3://bucket/prefix`: copy the sealed months to an S3-compatible store (AWS S3, Garage, MinIO).
//!
//! What goes: every month whose seal is in meta/months.json (`YYYY-MM.parquet`), then `meta/months.json` (the seals
//! themselves), then `export-manifest.json` (what the store holds: key, size, sha256). Months go first, so the store never
//! holds a seal whose month is missing. The open month, the state and the logs are not sent: they change every run.
//! Both lists say what the store holds, not what is here: a month it keeps as it was (refused, or its file is gone here)
//! stays in them, with the size and hash HEAD gives and the store's own seal, if that is of a file of this size (#152).
//!
//! Safe to re-run: every object carries its sha256 in `x-amz-meta-sha256`. A HEAD says "same" and nothing is sent. A sealed
//! month that differs in the store (it was sealed again after a late row) is refused unless --overwrite is given, so a
//! sealed copy is never replaced by accident. A file that is not the one that was sealed (damaged, or changed by hand) is not
//! sent at all: the copy there may be the last good one. Nor is a month of which this index holds only some days (`run --day`).
//! `--dry-run` only reads; `--verify` compares the store with the files and its lists with what it holds. Requests: HEAD for
//! each object and for the months of three years that no list names, GET for the two lists, PUT for what is sent. Never a
//! listing, never a delete.
//!
//! The endpoint and keys come from the environment, never the command line or the output:
//!   RELIC_S3_ENDPOINT (or AWS_ENDPOINT_URL_S3, AWS_ENDPOINT_URL)   unset = AWS S3 (https, virtual-hosted)
//!   RELIC_S3_REGION   (or AWS_REGION, AWS_DEFAULT_REGION)           default us-east-1
//!   AWS_ACCESS_KEY_ID, AWS_SECRET_ACCESS_KEY, AWS_SESSION_TOKEN     the credentials
//! A custom endpoint is addressed path-style (bucket in the path), which Garage and MinIO need. Plain http is refused
//! unless the host is this machine or on the tailnet (*.ts.net, 100.64/10), or --insecure-http says so.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::Duration;

use hmac::{Hmac, Mac};
use sha2::{Digest, Sha256};

use list::{differ, is_seal, month_of, months_of, notes, object, seal_of, seals_of_store, stored_list, three_years};

type HmacSha256 = Hmac<Sha256>;

pub struct Opts {
    pub out: PathBuf,
    pub to: String,
    pub endpoint: Option<String>,
    pub region: Option<String>,
    pub dry_run: bool,
    pub overwrite: bool,
    pub verify: bool,
    pub insecure_http: bool,
}

#[derive(Debug, Default)]
pub struct Summary {
    pub uploaded: usize,
    pub same: usize,
    pub refused: usize,
    /// months and lists that the store does not have, and did not get now
    pub missing: usize,
    pub differs: usize,
    /// months whose file here is not the one that was sealed: not sent
    pub changed: usize,
    /// lists that differ: meta/months.json changes with every scan, so the copy in the store is older, not wrong
    pub outdated: usize,
    pub bytes: u64,
    /// the store did not give its lists to this key: the seal of a month that is gone here, or refused, can be lost there
    pub closed: bool,
    /// months that no list names, and that the store gave no answer about
    pub unasked: usize,
    /// what the counts do not say, a sentence each: the command, the page and the terminal view show them
    pub notes: Vec<String>,
}

fn hmac(key: &[u8], data: &[u8]) -> Vec<u8> {
    let mut m = HmacSha256::new_from_slice(key).expect("hmac takes any key length");
    m.update(data);
    m.finalize().into_bytes().to_vec()
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn sha256_hex(b: &[u8]) -> String {
    hex(&Sha256::digest(b))
}

fn sha256_file(p: &Path) -> std::io::Result<(String, u64)> {
    let mut f = fs::File::open(p)?;
    let (mut h, mut buf, mut n) = (Sha256::new(), vec![0u8; 1 << 20], 0u64);
    loop {
        let k = f.read(&mut buf)?;
        if k == 0 {
            break;
        }
        h.update(&buf[..k]);
        n += k as u64;
    }
    Ok((hex(&h.finalize()), n))
}

/// S3 path encoding: everything but unreserved characters and '/' becomes %XX.
fn uri_encode(s: &str) -> String {
    s.bytes().map(|b| match b {
        b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' | b'/' => (b as char).to_string(),
        _ => format!("%{b:02X}"),
    }).collect()
}

pub struct Creds {
    pub key: String,
    pub secret: String,
    pub token: Option<String>,
}

/// AWS Signature Version 4 for S3: the Authorization header value. `headers` are (lowercase name, value); the signed set is
/// all of them, so the caller passes exactly the headers it sends (host, x-amz-content-sha256, x-amz-date, ...).
pub fn sign(c: &Creds, region: &str, method: &str, uri: &str, headers: &[(String, String)], payload_hash: &str, amz_date: &str) -> String {
    let mut hs: Vec<(String, String)> = headers.iter().map(|(k, v)| (k.to_lowercase(), v.trim().to_string())).collect();
    hs.sort();
    let canon_headers: String = hs.iter().map(|(k, v)| format!("{k}:{v}\n")).collect();
    let signed = hs.iter().map(|(k, _)| k.as_str()).collect::<Vec<_>>().join(";");
    let canonical = format!("{method}\n{uri}\n\n{canon_headers}\n{signed}\n{payload_hash}");
    let day = &amz_date[..8];
    let scope = format!("{day}/{region}/s3/aws4_request");
    let to_sign = format!("AWS4-HMAC-SHA256\n{amz_date}\n{scope}\n{}", sha256_hex(canonical.as_bytes()));
    let k = hmac(format!("AWS4{}", c.secret).as_bytes(), day.as_bytes());
    let k = hmac(&k, region.as_bytes());
    let k = hmac(&k, b"s3");
    let k = hmac(&k, b"aws4_request");
    let sig = hex(&hmac(&k, to_sign.as_bytes()));
    format!("AWS4-HMAC-SHA256 Credential={}/{scope}, SignedHeaders={signed}, Signature={sig}", c.key)
}

/// Plain http is only for this machine and the tailnet.
pub fn private_host(host: &str) -> bool {
    let h = host.split(':').next().unwrap_or(host);
    if h == "localhost" || h.ends_with(".ts.net") || h.starts_with("127.") {
        return true;
    }
    let p: Vec<u32> = h.split('.').filter_map(|x| x.parse().ok()).collect();
    p.len() == 4 && p[0] == 100 && (64..=127).contains(&p[1])
}

struct Target {
    key: String,
    path: Option<PathBuf>,
    body: Option<Vec<u8>>,
    month: bool,
}

struct Client {
    agent: ureq::Agent,
    creds: Creds,
    region: String,
    base: String,   // scheme://authority, no trailing slash
    host: String,   // the Host header value
    bucket: String,
    virtual_host: bool,
}

impl Client {
    fn new(o: &Opts, bucket: &str) -> Result<Client, String> {
        let file = key_file()?;
        let env = |ks: &[&str]| ks.iter().find_map(|k| std::env::var(k).ok().filter(|v| !v.is_empty()).or_else(|| file.get(*k).cloned()));
        let endpoint = o.endpoint.clone().or_else(|| env(&["RELIC_S3_ENDPOINT", "AWS_ENDPOINT_URL_S3", "AWS_ENDPOINT_URL"]));
        let region = o.region.clone().or_else(|| env(&["RELIC_S3_REGION", "AWS_REGION", "AWS_DEFAULT_REGION"])).unwrap_or_else(|| "us-east-1".into());
        let key = env(&["AWS_ACCESS_KEY_ID", "RELIC_S3_KEY"]).ok_or("set AWS_ACCESS_KEY_ID and AWS_SECRET_ACCESS_KEY")?;
        let secret = env(&["AWS_SECRET_ACCESS_KEY", "RELIC_S3_SECRET"]).ok_or("set AWS_SECRET_ACCESS_KEY")?;
        let creds = Creds { key, secret, token: env(&["AWS_SESSION_TOKEN"]) };
        let (base, virtual_host) = match endpoint {
            Some(e) => (e.trim_end_matches('/').to_string(), false),
            None => (format!("https://{bucket}.s3.{region}.amazonaws.com"), true),
        };
        let (scheme, authority) = base.split_once("://").ok_or("the endpoint must start with http:// or https://")?;
        if scheme == "http" && !private_host(authority) && !o.insecure_http {
            return Err(format!("{authority} over plain http is not on this machine or the tailnet: use https, or pass --insecure-http"));
        }
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .http_status_as_error(false)
            .timeout_global(Some(Duration::from_secs(3600)))
            .build()
            .into();
        Ok(Client { agent, creds, region, host: authority.to_string(), base, bucket: bucket.to_string(), virtual_host })
    }

    fn uri(&self, key: &str) -> String {
        if self.virtual_host { format!("/{}", uri_encode(key)) } else { format!("/{}/{}", self.bucket, uri_encode(key)) }
    }

    fn headers(&self, method: &str, uri: &str, payload_hash: &str, meta: Option<&str>) -> Vec<(String, String)> {
        let date = chrono::Utc::now().format("%Y%m%dT%H%M%SZ").to_string();
        let mut hs = vec![("host".to_string(), self.host.clone()), ("x-amz-content-sha256".into(), payload_hash.into()), ("x-amz-date".into(), date.clone())];
        if let Some(m) = meta {
            hs.push(("x-amz-meta-sha256".into(), m.into()));
        }
        if let Some(t) = &self.creds.token {
            hs.push(("x-amz-security-token".into(), t.clone()));
        }
        let auth = sign(&self.creds, &self.region, method, uri, &hs, payload_hash, &date);
        hs.push(("authorization".into(), auth));
        hs
    }

    /// (status, the sha256 the object was stored with, its size)
    fn head(&self, key: &str) -> Result<(u16, Option<String>, Option<u64>), String> {
        let uri = self.uri(key);
        let hs = self.headers("HEAD", &uri, &sha256_hex(b""), None);
        let mut req = self.agent.head(format!("{}{}", self.base, uri));
        for (k, v) in hs.iter().filter(|(k, _)| k != "host") {
            req = req.header(k, v);
        }
        let resp = req.call().map_err(|e| format!("HEAD {key}: {e}"))?;
        let get = |n: &str| resp.headers().get(n).and_then(|v| v.to_str().ok()).map(str::to_string);
        Ok((resp.status().as_u16(), get("x-amz-meta-sha256"), get("content-length").and_then(|v| v.parse().ok())))
    }

    fn put(&self, key: &str, t: &Target, sha: &str, size: u64) -> Result<(), String> {
        let uri = self.uri(key);
        let hs = self.headers("PUT", &uri, sha, Some(sha));
        let mut req = self.agent.put(format!("{}{}", self.base, uri)).header("content-length", size.to_string());
        for (k, v) in hs.iter().filter(|(k, _)| k != "host") {
            req = req.header(k, v);
        }
        let resp = if let Some(b) = &t.body {
            req.send(&b[..])
        } else {
            let mut f = fs::File::open(t.path.as_ref().unwrap()).map_err(|e| format!("{key}: {e}"))?;
            req.send(ureq::SendBody::from_reader(&mut f))
        }
        .map_err(|e| format!("PUT {key}: {e}"))?;
        let status = resp.status().as_u16();
        if (200..300).contains(&status) {
            return Ok(());
        }
        let mut body = resp.into_body();
        let msg = body.read_to_string().unwrap_or_default();
        Err(format!("PUT {key}: HTTP {status} {}", msg.chars().take(200).collect::<String>()))
    }
}

/// What goes, and the months that do not because this index holds only some of their days.
fn plan(o: &Opts, prefix: &str) -> Result<(Vec<Target>, Vec<Item>), String> {
    let file = o.out.join("meta").join("months.json");
    let list = fs::read(&file).map_err(|e| format!("{}: {e} (run relic-scan run first)", file.display()))?;
    let months: serde_json::Value = serde_json::from_slice(&list).map_err(|e| format!("{}: {e}", file.display()))?;
    let range = crate::range::Range::read(&o.out);
    let (mut t, mut parts) = (vec![], vec![]);
    for m in months["months"].as_array().into_iter().flatten().filter(|m| is_seal(m)) {
        let name = m["month"].as_str().unwrap_or("");
        let (key, p) = (format!("{prefix}{name}.parquet"), o.out.join(format!("{name}.parquet")));
        if !p.is_file() {
            continue;
        }
        if range.as_ref().is_none_or(|r| r.holds_month(name)) {
            t.push(Target { key, path: Some(p), body: None, month: true });
        } else {
            parts.push(Item { key, size: m["bytes"].as_u64().unwrap_or(0), action: "part" });
        }
    }
    t.push(Target { key: format!("{prefix}meta/months.json"), path: None, body: Some(list), month: false });
    Ok((t, parts))
}

/// One object as the export handled it.
#[derive(Clone, Debug)]
pub struct Item {
    pub key: String,
    pub size: u64,
    /// same | upload | would send | refused | changed | differs | outdated | missing, and five that count as one or two of
    /// these: no hash and cut (refused or differs), no copy (changed and missing), gone (missing), part (none). `notes` says
    /// what each is
    pub action: &'static str,
}

/// KEY=VALUE lines of ~/.config/relic-scan/s3.env (RELIC_S3_ENV_FILE changes the path). The file must not be readable by
/// group or others: a key in a world-readable file is refused, not used.
fn key_file() -> Result<BTreeMap<String, String>, String> {
    use std::os::unix::fs::PermissionsExt;
    let p = std::env::var("RELIC_S3_ENV_FILE").map(PathBuf::from).unwrap_or_else(|_| {
        PathBuf::from(std::env::var("HOME").unwrap_or_default()).join(".config").join("relic-scan").join("s3.env")
    });
    let Ok(md) = fs::metadata(&p) else { return Ok(BTreeMap::new()) };
    if md.permissions().mode() & 0o077 != 0 {
        return Err(format!("{} is readable by others: chmod 600 it", p.display()));
    }
    let text = fs::read_to_string(&p).map_err(|e| format!("{}: {e}", p.display()))?;
    Ok(text.lines().filter_map(|l| {
        let l = l.trim().strip_prefix("export ").unwrap_or(l.trim());
        let (k, v) = l.split_once('=')?;
        (!k.starts_with('#')).then(|| (k.trim().to_string(), v.trim().trim_matches(['"', '\'']).to_string()))
    }).collect())
}

/// Where the keys come from, for the Export view: ("environment" | "file" | "missing", a sentence). Never the keys.
pub fn creds_status() -> (&'static str, String) {
    let have = |k: &str| std::env::var(k).is_ok_and(|v| !v.is_empty());
    if have("AWS_ACCESS_KEY_ID") && have("AWS_SECRET_ACCESS_KEY") {
        return ("environment", "keys found in the environment".into());
    }
    match key_file() {
        Ok(f) if f.contains_key("AWS_ACCESS_KEY_ID") && f.contains_key("AWS_SECRET_ACCESS_KEY") => ("file", "keys found in ~/.config/relic-scan/s3.env".into()),
        Err(e) => ("missing", e),
        _ => ("missing", "no keys: set AWS_ACCESS_KEY_ID and AWS_SECRET_ACCESS_KEY, or put them in ~/.config/relic-scan/s3.env (mode 600)".into()),
    }
}

fn bad_answer(method: &str, key: &str, status: u16) -> String {
    format!("{method} {key}: HTTP {status} ({})", match status {
        429 | 500.. => "the store is busy or has an error: try again",
        403 if method == "HEAD" => "wrong keys, bucket or endpoint? AWS also answers so for an object that is not there, to a key without s3:ListBucket",
        _ => "wrong keys, bucket or endpoint?",
    })
}

pub fn run(o: &Opts) -> Result<Summary, String> {
    run_with(o, &mut |i| println!("{:<9} {:>12}  {}", i.action, i.size, i.key))
}

pub fn run_with(o: &Opts, on: &mut dyn FnMut(&Item)) -> Result<Summary, String> {
    let rest = o.to.strip_prefix("s3://").ok_or("--to must look like s3://bucket/prefix")?;
    let (bucket, prefix) = rest.split_once('/').unwrap_or((rest, ""));
    if bucket.is_empty() {
        return Err("--to must name a bucket: s3://bucket/prefix".into());
    }
    let prefix = if prefix.is_empty() || prefix.ends_with('/') { prefix.to_string() } else { format!("{prefix}/") };
    let client = Client::new(o, bucket)?;
    let (mut targets, parts) = plan(o, &prefix)?;
    let (mut s, mut items) = (Summary::default(), vec![]);
    let mut tell = |i: Item| {
        on(&i);
        items.push(i);
    };
    parts.into_iter().for_each(&mut tell);
    let (seals, manifest) = (format!("{prefix}meta/months.json"), format!("{prefix}export-manifest.json"));
    // what the store says it holds
    let (old, theirs) = (stored_list(&client, &manifest)?, stored_list(&client, &seals)?);
    s.closed = old.is_none() || theirs.is_none();
    // read, and no list: damaged there
    let (bad_manifest, bad_seals) = (old.as_ref().is_some_and(|l| !l["objects"].is_object()), theirs.as_ref().is_some_and(|l| !l["months"].is_array()));
    let (old, theirs) = (old.unwrap_or_default(), theirs.unwrap_or_default());
    let named = months_of(&old);
    let before = |key: &str| month_of(key).and_then(|m| named.get(&m).copied()).unwrap_or(&old["objects"][key]);
    let mut holds: BTreeMap<String, serde_json::Value> = BTreeMap::new();
    // the months it holds, with the seal of each object
    let mut there: BTreeMap<String, Option<serde_json::Value>> = BTreeMap::new();
    // sent once, and not here any more: one of the lists names it, and the object says whether it is still there
    let sent: BTreeSet<String> = named.keys().cloned()
        .chain(theirs["months"].as_array().into_iter().flatten().filter(|m| is_seal(m)).filter_map(|m| m["month"].as_str().map(str::to_string))).collect();
    // and one that no list names can be there all the same: the export that sent it was cut off before the lists, another one
    // wrote them at the same time, or a version before #152 left it out
    let mut ask: BTreeSet<String> = three_years(&crate::manifest::bangkok_month()).into_iter().chain(sent.iter().cloned()).collect();
    targets.iter().filter_map(|t| month_of(&t.key)).for_each(|m| { ask.remove(&m); });
    let ask: Vec<String> = ask.into_iter().collect();
    let list = o.out.join("meta").join("months.json");
    let seals_here = || fs::read(&list).map_err(|e| format!("{}: {e}", list.display()));
    // The seal of an object that is not the file here: the store's own. Not when its manifest has another hash than HEAD, and the
    // size of the seal: a seal names its file only by the size, so it can be of the file before this one. Then the one `here`, if
    // the file it was made of is gone or damaged: nothing can compare that file with the object any more, but the size must fit.
    let seal_there = |here: Option<&serde_json::Value>, month: &str, sha: Option<&str>, size: Option<u64>| {
        let was = named.get(month).filter(|e| sha.is_some_and(|h| e["sha256"].as_str().is_some_and(|w| w != h)));
        let own = seal_of(&theirs, month, size).filter(|m| was.is_none_or(|e| e["size"].as_u64().is_some_and(|n| m["bytes"] != n)));
        own.or_else(|| seal_of(here?, month, Some(size?)))
    };
    // The size that an object had before it was cut in the store: HEAD gives the hash of the manifest and another size, and that
    // is not the one of its seal. The lists keep the size of the whole one, or no later export and no --verify would know.
    let whole = |month: &str, sha: Option<&str>, size: Option<u64>| {
        let was = named.get(month).filter(|e| sha.is_some() && e["sha256"].as_str() == sha)?["size"].as_u64();
        was.filter(|_| size.is_some() && size != was && seal_of(&theirs, month, size).is_none())
    };
    let here: serde_json::Value = serde_json::from_slice(&seals_here()?).unwrap_or_default();
    let key_of = |month: &str| format!("{prefix}{month}.parquet");
    // asked again when the connection drops: one of these many questions must not end the export
    let head = |key: &str| client.head(key).or_else(|_| client.head(key));
    let answers = crate::ledger::each_path(&ask, 8, |_, m| head(&key_of(m)));
    // why a month is not sent
    let mut why = BTreeMap::new();
    let mut unasked = vec![];
    for (month, answer) in ask.into_iter().zip(answers) {
        let key = key_of(&month);
        let no_answer = match answer {
            Ok((200, sha, size)) => {
                let cut = whole(&month, sha.as_deref(), size);
                there.insert(month.clone(), seal_there(Some(&here), &month, sha.as_deref(), cut.or(size)));
                holds.insert(key.clone(), object(sha, cut.or(size), before(&key)));
                if cut.is_some() {
                    *if o.verify { &mut s.differs } else { &mut s.refused } += 1;
                    why.insert(month, "there is no whole file here".to_string());
                    tell(Item { key, size: size.unwrap_or(0), action: "cut" });
                }
                continue;
            }
            Ok((404, ..)) if sent.contains(&month) => {
                s.missing += 1;
                tell(Item { size: before(&key)["size"].as_u64().unwrap_or(0), key, action: "gone" });
                continue;
            }
            Ok((404, ..)) => continue,
            Ok((status, ..)) => bad_answer("HEAD", &key, status),
            Err(e) => e,
        };
        if sent.contains(&month) {
            return Err(no_answer);
        }
        unasked.push(no_answer);
    }
    let mut i = 0;
    while i < targets.len() {
        if targets[i].key == seals {
            targets[i].body = Some(seals_of_store(&seals_here()?, &there));
        }
        let t = &targets[i];
        // read for each month, before its file: a run that ends while this export goes can seal a month again
        let ours: serde_json::Value = if t.month { serde_json::from_slice(&seals_here()?).unwrap_or_default() } else { Default::default() };
        let (sha, size) = match (&t.path, &t.body) {
            (Some(p), _) => sha256_file(p).map_err(|e| format!("{}: {e}", p.display()))?,
            (None, Some(b)) => (sha256_hex(b), b.len() as u64),
            _ => unreachable!(),
        };
        let (status, remote, held) = client.head(&t.key)?;
        // a list that is damaged there, or a manifest that says another thing of a month than its object: wrong, not only older
        let wrong = t.key == seals && bad_seals
            || t.key == manifest && (bad_manifest || named.iter().any(|(m, e)| holds.get(&key_of(m)).is_some_and(|h| differ(e, h))));
        let action = match (status, remote.as_deref()) {
            (200, Some(r)) if r == sha && held.is_none_or(|n| n == size) && !wrong => "same",
            (200, None) if t.month && (o.verify || !o.overwrite) => "no hash",
            (200, _) if t.month && !o.overwrite && !o.verify => "refused",
            (200, _) if o.verify => if t.month || wrong { "differs" } else { "outdated" },
            (404, _) if o.verify => "missing",
            (200, _) | (404, _) => "upload",
            (c, _) => return Err(bad_answer("HEAD", &t.key, c)),
        };
        let month = month_of(&t.key);
        // Only the file that was sealed goes: another one must not replace a good copy, nor pass for one. Nor does a month that
        // lacks rows here, unless the copy there is known to lack the same ones, or more of them: those of the same files that went
        // away. How many rows the two have says nothing: others can have come in since.
        let bad = month.as_ref().filter(|_| action != "same").and_then(|m| {
            let lacks = || {
                let lost = |s: serde_json::Value| serde_json::from_value::<crate::manifest::Lost>(s["lacks"].clone()).ok();
                let here = lost(seal_of(&ours, m, Some(size))?)?;
                let same = seal_there(None, m, remote.as_deref(), held).and_then(lost).is_some_and(|there| here.within(&there));
                (status == 200 && !same).then(|| format!("it lacks {} here that were lost", crate::manifest::rows(here.rows)))
            };
            crate::manifest::as_sealed(&o.out, m).err().or_else(lacks)
        });
        let cut = bad.as_ref().and_then(|_| whole(month.as_deref()?, remote.as_deref(), held));
        let action = match bad {
            Some(_) if status == 404 => "no copy",
            Some(_) if cut.is_some() => "cut",
            Some(_) => "changed",
            None => action,
        };
        why.extend(month.clone().zip(bad));
        match action {
            "same" => s.same += 1,
            "no hash" | "cut" if o.verify => s.differs += 1,
            "refused" | "no hash" | "cut" => s.refused += 1,
            "changed" => s.changed += 1,
            "no copy" => {
                s.changed += 1;
                s.missing += 1;
            }
            "differs" => s.differs += 1,
            "outdated" => s.outdated += 1,
            "missing" => s.missing += 1,
            _ if o.dry_run || o.verify => {}
            _ => {
                client.put(&t.key, t, &sha, size)?;
                s.uploaded += 1;
                s.bytes += size;
            }
        }
        tell(Item { key: t.key.clone(), size, action: if o.dry_run && action == "upload" { "would send" } else { action } });
        let as_here = matches!(action, "same" | "upload");
        if as_here || status == 200 {
            let (sha, size) = if as_here { (Some(sha), Some(size)) } else { (remote, cut.or(held)) };
            if let Some(month) = month {
                let mine = if as_here { seal_of(&ours, &month, size) } else { None };
                let seal = mine.or_else(|| seal_there(matches!(action, "changed" | "cut").then_some(&ours), &month, sha.as_deref(), size));
                there.insert(month, seal);
            }
            holds.insert(t.key.clone(), object(sha, size, before(&t.key)));
        }
        let last = t.key == seals;
        i += 1;
        // the manifest of what the store now holds goes last, built from the objects just handled
        if last {
            let body = serde_json::to_vec_pretty(&serde_json::json!({
                "version": 1, "objects": holds,
            })).unwrap();
            targets.push(Target { key: manifest.clone(), path: None, body: Some(body), month: false });
        }
    }
    s.unasked = unasked.len();
    s.notes = notes(&items, &why, s.closed, &unasked);
    Ok(s)
}

pub mod list;
#[cfg(test)]
mod check_tests;
#[cfg(test)]
mod tests;
