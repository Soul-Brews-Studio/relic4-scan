//! Raw rows spilled to Arrow parts while the parse runs (one folder per month, one file per thread and spill).

use super::*;


pub(super) fn raw_schema() -> Arc<Schema> {
    let u = |n: &str| Field::new(n, DataType::Utf8, true);
    Arc::new(Schema::new(vec![
        u("s"), Field::new("h", DataType::Int64, false), Field::new("idx", DataType::Int64, false), u("engine"), u("role"),
        u("type"), u("sid"), u("ts"), u("ts_th"), u("text"), u("kind"), u("call_id"), u("name"), u("body"),
        Field::new("err", DataType::Boolean, true), u("red"), u("file"), Field::new("line", DataType::Int64, false),
        u("model"), u("msg_id"), Field::new("out_tokens", DataType::Int64, true),
        Field::new("in_tokens", DataType::Int64, true), Field::new("cache_read", DataType::Int64, true), Field::new("cache_write", DataType::Int64, true),
    ]))
}

pub(super) fn raw_batch(rows: &[Raw]) -> RecordBatch {
    let st = |f: &dyn Fn(&Raw) -> Option<&str>| -> ArrayRef { Arc::new(rows.iter().map(f).collect::<StringArray>()) };
    let cols: Vec<ArrayRef> = vec![
        st(&|r| Some(r.s)), Arc::new(rows.iter().map(|r| r.h).collect::<Int64Array>()),
        Arc::new(rows.iter().map(|r| r.idx).collect::<Int64Array>()), st(&|r| Some(r.engine)), st(&|r| r.role.as_deref()),
        st(&|r| r.typ.as_deref()), st(&|r| Some(r.sid.as_str())), st(&|r| Some(r.ts.as_str())), st(&|r| Some(r.ts_th.as_str())),
        st(&|r| r.text.as_deref()), st(&|r| r.kind), st(&|r| r.call_id.as_deref()), st(&|r| r.name.as_deref()),
        st(&|r| r.body.as_deref()), Arc::new(rows.iter().map(|r| r.err).collect::<BooleanArray>()), st(&|r| r.red.as_deref()),
        st(&|r| Some(&*r.file)), Arc::new(rows.iter().map(|r| r.line).collect::<Int64Array>()),
        st(&|r| r.model.as_deref()), st(&|r| r.msg_id.as_deref()), Arc::new(rows.iter().map(|r| r.out_tokens).collect::<Int64Array>()),
        Arc::new(rows.iter().map(|r| r.in_tokens).collect::<Int64Array>()), Arc::new(rows.iter().map(|r| r.cache_read).collect::<Int64Array>()),
        Arc::new(rows.iter().map(|r| r.cache_write).collect::<Int64Array>()),
    ];
    RecordBatch::try_new(raw_schema(), cols).expect("raw batch")
}

/// A thread writes a month's rows out when it holds this many of them, or when all it holds is this big; the file has them
/// in batches of at most BATCH_BYTES, so neither side holds them twice.
const SPILL_ROWS: usize = 20_000;
const SPILL_BYTES: usize = 32 << 20;
const BATCH_BYTES: usize = 1 << 20;

/// Bytes of all strings of a row.
fn size(r: &Raw) -> usize {
    let len = |o: &Option<String>| o.as_ref().map_or(0, |x| x.len());
    r.s.len() + r.engine.len() + len(&r.role) + len(&r.typ) + r.sid.len() + r.ts.len() + r.ts_th.len() + len(&r.text)
        + r.kind.map_or(0, |k| k.len()) + len(&r.call_id) + len(&r.name) + len(&r.body) + len(&r.red) + r.file.len()
        + len(&r.model) + len(&r.msg_id)
}

pub(super) struct Spiller {
    dir: PathBuf,
    tid: usize,
    n: usize,
    /// the rows held, by month, with their bytes
    buf: HashMap<String, (Vec<Raw>, usize)>,
    held: usize,
    pub(super) most: usize,
    /// what it wrote of each month: rows, and bytes of `text` and `body`
    pub(super) wrote: HashMap<String, (u64, u64)>,
}

impl Spiller {
    pub(super) fn new(dir: &Path, tid: usize) -> Self {
        Spiller { dir: dir.into(), tid, n: 0, buf: HashMap::new(), held: 0, most: SPILL_BYTES, wrote: HashMap::new() }
    }
    pub(super) fn push(&mut self, r: Raw) {
        let bytes = size(&r) + std::mem::size_of::<Raw>();
        let (rows, held) = match self.buf.get_mut(&r.month) {
            Some(m) => m,
            None => self.buf.entry(r.month.clone()).or_default(),
        };
        rows.push(r);
        *held += bytes;
        self.held += bytes;
        if rows.len() >= SPILL_ROWS {
            let month = rows[0].month.clone();
            self.spill(&month);
        } else if self.held >= self.most {
            let (month, _) = self.buf.iter().max_by_key(|m| m.1.1).unwrap();
            self.spill(&month.clone());
        }
    }
    /// Writes out the rows held of a month.
    fn spill(&mut self, month: &str) {
        let (rows, held) = self.buf.get_mut(month).map(std::mem::take).unwrap_or_default();
        self.held -= held;
        if !rows.is_empty() {
            self.write(month, &rows);
        }
    }
    fn write(&mut self, month: &str, rows: &[Raw]) {
        let d = self.dir.join(month);
        crate::make_dir(&self.dir, month).unwrap_or_else(|e| panic!("cannot make {}: {e}", d.display()));
        let p = d.join(format!("t{:02}-{:05}.arrow", self.tid, self.n));
        self.n += 1;
        let f = fs::File::create(&p).unwrap();
        let mut w = FileWriter::try_new(f, &raw_schema()).unwrap();
        for c in super::merge::byte_chunks(rows.len(), |i| size(&rows[i]), usize::MAX, BATCH_BYTES) {
            w.write(&raw_batch(&rows[c])).unwrap();
        }
        w.finish().unwrap();
        let wrote = self.wrote.entry(month.into()).or_default();
        let len = |o: &Option<String>| o.as_ref().map_or(0, |x| x.len() as u64);
        *wrote = (wrote.0 + rows.len() as u64, wrote.1 + rows.iter().map(|r| len(&r.text) + len(&r.body)).sum::<u64>());
    }
    pub(super) fn flush(&mut self) {
        let months: Vec<String> = self.buf.keys().cloned().collect();
        months.iter().for_each(|m| self.spill(m));
    }
}
