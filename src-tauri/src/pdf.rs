// SPDX-License-Identifier: GPL-3.0-or-later
/* pdfembed — PDF embeds (`![[f.pdf]]`), rasterised HERE, never in the webview.
   The design and its reasons are harness docs/recon-pdfembed/README.md
   ("security design"); this file is that section, executable:

   - Renderer: hayro =0.7.1 (Apache-2.0 OR MIT, pure Rust). It has no
     JavaScript engine, no form/XFA engine, no action dispatcher and no I/O
     of its own: it turns page content streams into pixels and nothing else,
     so /JavaScript, /OpenAction, /Launch and /URI in a hostile PDF are bytes
     it never acts on. The webview only ever sees a PNG.
   - Serving: the EXISTING `opensidian-img` scheme, `<path>.pdf?page=N&w=PX`
     -> image/png. No new scheme, no CSP change, no asset scope. Containment
     is main.rs `pdf_path_in` (the R29.5 rule). A `.pdf` without a valid
     query serves nothing — the raw PDF bytes never reach the webview, so
     WebKit's own PDF viewer can never be handed one.
   - Bounds: file <= MAX_PDF_BYTES; output width <= MAX_W and neither side
     > MAX_SIDE px; ONE worker thread renders, FIFO, so a hostile page costs
     one core, never the UI thread, and N embeds never cost N x memory;
     catch_unwind around every parse and render; bounded doc + png caches. */

use std::collections::VecDeque;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::{mpsc, Arc, OnceLock};

use hayro::hayro_interpret::InterpreterSettings;
use hayro::hayro_syntax::Pdf;
use hayro::vello_cpu::color::{palette, AlphaColor, Srgb};
use hayro::vello_cpu::Pixmap;
use hayro::{render, RenderCache, RenderSettings};

pub const PDF_EXT: &str = "pdf";
/// README: a bigger file is not read at all (placeholder instead)
pub const MAX_PDF_BYTES: u64 = 256 * 1024 * 1024;
/// requested width is clamped to this many px
pub const MAX_W: u32 = 2048;
/// ...and the page is scaled so neither side exceeds this (a page that
/// claims 10^6 pt must not buy a gigapixel pixmap)
pub const MAX_SIDE: f32 = 4096.0;
/// `pdf_info` lists at most this many page sizes (the UI says "first N shown")
pub const MAX_LISTED: usize = 2000;
/// a page number above this is not a request we parse
const MAX_PAGE_NO: usize = 1_000_000;
const DOC_CACHE: usize = 4;
const PNG_CACHE_BYTES: usize = 32 * 1024 * 1024;
/// jobs waiting for the worker, each holding one open file (#289 review): well under
/// the usual 1024 soft descriptor limit, far above what one view has on screen
pub const QUEUE_MAX: usize = 256;

/// what `pdf_info` answers: total page count + the first MAX_LISTED page
/// sizes in PDF points (w, h), as displayed (rotation applied).
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct Info {
    pub pages: usize,
    pub sizes: Vec<[f32; 2]>,
}

/// `?page=N&w=PX` -> (N, PX), strictly: both keys present, decimal, N >= 1,
/// PX >= 1 (clamped to MAX_W). Anything else -> None (404).
pub fn parse_query(q: Option<&str>) -> Option<(usize, u32)> {
    let (mut page, mut w) = (None, None);
    for kv in q?.split('&') {
        let (k, v) = kv.split_once('=')?;
        if v.is_empty() || v.len() > 7 || !v.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let n: usize = v.parse().ok()?;
        match k {
            "page" if page.is_none() => page = Some(n),
            "w" if w.is_none() => w = Some(n),
            _ => return None,
        }
    }
    let (page, w) = (page?, w?);
    if page == 0 || page > MAX_PAGE_NO || w == 0 {
        return None;
    }
    Some((page, (w as u64).min(MAX_W as u64) as u32))
}

/// read (capped, re-checked on the stream) and parse. None for oversize,
/// unreadable, unparseable — and for a parser panic. #250: `p`'s leaf is
/// opened through vaultfs (O_NOFOLLOW|O_NONBLOCK, regular file by fstat);
/// the app hands the worker an already-OPENED file instead (`load_file`).
pub fn load(p: &Path) -> Option<Pdf> {
    load_file(&open_leaf(p)?)
}

/// #250: the leaf of `p` opened by vaultfs relative to its directory (no
/// symlinked leaf, no FIFO/device, fstat-checked)
fn open_leaf(p: &Path) -> Option<File> {
    crate::vaultfs::Vault::open(p.parent()?).ok()?.open_read(Path::new(p.file_name()?)).ok()
}

/// #250: parse the PDF from an OPENED file (the inode main.rs checked),
/// capped on the fd: size by fstat first, and the read stops at cap+1
pub fn load_file(f: &File) -> Option<Pdf> {
    use std::io::{Read, Seek};
    if f.metadata().ok()?.len() > MAX_PDF_BYTES {
        return None;
    }
    let mut r = f;
    r.rewind().ok()?;
    let mut bytes = Vec::new();
    r.take(MAX_PDF_BYTES + 1).read_to_end(&mut bytes).ok()?;
    if bytes.len() as u64 > MAX_PDF_BYTES {
        return None;
    }
    catch_unwind(AssertUnwindSafe(|| Pdf::new(bytes).ok())).ok().flatten()
}

fn dims_ok(w: f32, h: f32) -> bool {
    w.is_finite() && h.is_finite() && w > 0.0 && h > 0.0
}

pub fn info(pdf: &Pdf) -> Info {
    let pages = pdf.pages();
    let sizes = pages
        .iter()
        .take(MAX_LISTED)
        .map(|pg| {
            let (w, h) = catch_unwind(AssertUnwindSafe(|| pg.render_dimensions())).unwrap_or((0.0, 0.0));
            if dims_ok(w, h) { [w, h] } else { [612.0, 792.0] }
        })
        .collect();
    Info { pages: pages.len(), sizes }
}

/// the scale for page (pw x ph) pt rendered `w` px wide, within the caps
pub fn scale_for(pw: f32, ph: f32, w: u32) -> Option<f32> {
    if !dims_ok(pw, ph) {
        return None;
    }
    let s = (w.min(MAX_W) as f32 / pw).min(MAX_SIDE / pw).min(MAX_SIDE / ph);
    (s.is_finite() && s > 0.0).then_some(s)
}

/// issue #44: the paper. hayro's RenderSettings::default() has bg_color TRANSPARENT,
/// so a page that does not paint its own background (nearly every real PDF: text on
/// an unpainted page) came out as glyphs on alpha 0 — dark text on the dark theme.
/// A PDF page is white paper unless its content paints otherwise (as pdf.js/Poppler).
pub const PAPER: AlphaColor<Srgb> = palette::css::WHITE;

/// page N (1-based) rendered `w` px wide (capped) on opaque PAPER, or None. Never panics.
pub fn page_pixmap(pdf: &Pdf, page: usize, w: u32) -> Option<Pixmap> {
    let pg = pdf.pages().get(page.checked_sub(1)?)?;
    catch_unwind(AssertUnwindSafe(|| {
        let (pw, ph) = pg.render_dimensions();
        let s = scale_for(pw, ph, w)?;
        let cache = RenderCache::new();
        let rs = RenderSettings { x_scale: s, y_scale: s, bg_color: PAPER, ..Default::default() };
        Some(render(pg, &cache, &InterpreterSettings::default(), &rs))
    }))
    .ok()
    .flatten()
}

/// page N (1-based) as PNG `w` px wide (capped), or None. Never panics.
pub fn page_png(pdf: &Pdf, page: usize, w: u32) -> Option<Vec<u8>> {
    let px = page_pixmap(pdf, page, w)?;
    catch_unwind(AssertUnwindSafe(|| px.into_png().ok())).ok().flatten()
}

/* ---- the ONE render worker -------------------------------------------- */

pub type Reply<T> = Box<dyn FnOnce(Option<T>) + Send>;

/// #250: a job carries the OPENED file, never a path: the worker reads the
/// inode main.rs checked, however long the job waited in the queue
enum Job {
    Info(File, Reply<Info>),
    Render(File, usize, u32, Reply<Arc<Vec<u8>>>),
}

/// a cache key that goes stale when the file changes on disk: the opened
/// inode (dev, ino) and its mtime + size, all by fstat on the fd
/// (Windows: volume serial + file index, last-write FILETIME, size, from the handle)
type Key = (u64, u64, i64, i64, u64);

#[cfg(unix)]
fn key_of(f: &File) -> Option<Key> {
    use std::os::unix::fs::MetadataExt;
    let m = f.metadata().ok()?;
    Some((m.dev(), m.ino(), m.mtime(), m.mtime_nsec(), m.len()))
}

#[cfg(windows)]
fn key_of(f: &File) -> Option<Key> {
    use std::os::windows::fs::MetadataExt;
    let m = f.metadata().ok()?;
    let (vol, idx) = crate::vaultfs::file_id(f).ok()?;
    Some((vol as u64, idx, m.last_write_time() as i64, 0, m.len()))
}

#[derive(Default)]
struct Worker {
    docs: VecDeque<(Key, Option<Pdf>)>,           // MRU first; None = known-bad
    pngs: VecDeque<((Key, usize, u32), Arc<Vec<u8>>)>,
    png_bytes: usize,
}

impl Worker {
    fn doc(&mut self, k: &Key, f: &File) -> Option<&Pdf> {
        if let Some(i) = self.docs.iter().position(|(dk, _)| dk == k) {
            let e = self.docs.remove(i).expect("index in range");
            self.docs.push_front(e);
        } else {
            let d = load_file(f);
            self.docs.push_front((*k, d));
            self.docs.truncate(DOC_CACHE);
        }
        self.docs.front().and_then(|(_, d)| d.as_ref())
    }

    fn render(&mut self, f: &File, page: usize, w: u32) -> Option<Arc<Vec<u8>>> {
        let k = key_of(f)?;
        let pk = (k, page, w);
        if let Some((_, b)) = self.pngs.iter().find(|(x, _)| *x == pk) {
            return Some(b.clone());
        }
        let png = Arc::new(page_png(self.doc(&k, f)?, page, w)?);
        if png.len() <= PNG_CACHE_BYTES {
            self.png_bytes += png.len();
            self.pngs.push_front((pk, png.clone()));
            while self.png_bytes > PNG_CACHE_BYTES {
                let Some((_, old)) = self.pngs.pop_back() else { break };
                self.png_bytes -= old.len();
            }
        }
        Some(png)
    }

    fn run(mut self, rx: mpsc::Receiver<Job>) {
        for job in rx {
            match job {
                Job::Info(f, reply) => {
                    let r = key_of(&f).and_then(|k| self.doc(&k, &f).map(info));
                    reply(r)
                }
                Job::Render(f, page, w, reply) => {
                    let r = self.render(&f, page, w);
                    reply(r)
                }
            }
        }
    }
}

type Tx = mpsc::SyncSender<Job>;

/// the worker queue: bounded at QUEUE_MAX (see enqueue_on)
fn new_queue() -> (Tx, mpsc::Receiver<Job>) {
    mpsc::sync_channel(QUEUE_MAX)
}

fn worker() -> Option<&'static Tx> {
    static TX: OnceLock<Option<Tx>> = OnceLock::new();
    TX.get_or_init(|| {
        // #289 review: bounded. Every queued job holds an OPEN file (#250), so an
        // unbounded queue let a burst of requests hold one descriptor each until
        // the process ran out of them; past QUEUE_MAX a request is answered None
        let (tx, rx) = new_queue();
        std::thread::Builder::new()
            .name("pdf-render".into())
            .spawn(move || Worker::default().run(rx))
            .ok()
            .map(|_| tx)
    })
    .as_ref()
}

/// answer a job that will not run (queue full, no worker): its file is closed here
fn refuse(j: Job) {
    match j {
        Job::Info(_, r) => r(None),
        Job::Render(_, _, _, r) => r(None),
    }
}

fn enqueue(j: Job) {
    enqueue_on(worker(), j)
}

fn enqueue_on(tx: Option<&Tx>, j: Job) {
    let Some(tx) = tx else { return refuse(j) };
    match tx.try_send(j) {
        Ok(()) => {}
        Err(mpsc::TrySendError::Full(j)) => {
            eprintln!("[pdf] render queue full ({QUEUE_MAX} waiting): request answered empty");
            refuse(j)
        }
        Err(mpsc::TrySendError::Disconnected(j)) => refuse(j),
    }
}

/// queue an info request for a file main.rs already OPENED (`pdf_open_in`)
pub fn queue_info_file(f: File, reply: Reply<Info>) {
    enqueue(Job::Info(f, reply))
}

/// queue a page render for a file main.rs already OPENED (`pdf_open_in`)
pub fn queue_render_file(f: File, page: usize, w: u32, reply: Reply<Arc<Vec<u8>>>) {
    enqueue(Job::Render(f, page, w, reply))
}

/// path form (tests, tools): the leaf is opened NOW by vaultfs, then queued
#[allow(dead_code)]
pub fn queue_info(p: PathBuf, reply: Reply<Info>) {
    match open_leaf(&p) {
        Some(f) => queue_info_file(f, reply),
        None => reply(None),
    }
}

/// path form (tests, tools): the leaf is opened NOW by vaultfs, then queued
#[allow(dead_code)]
pub fn queue_render(p: PathBuf, page: usize, w: u32, reply: Reply<Arc<Vec<u8>>>) {
    match open_leaf(&p) {
        Some(f) => queue_render_file(f, page, w, reply),
        None => reply(None),
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;

    /// a REAL, minimal, n-page PDF with an exact xref (no fallback parsing),
    /// page i is 612x792 with a filled rect whose gray level encodes i — so a
    /// test can tell page 2 from page 1 by a pixel, like the smoke palette.
    pub fn mini_pdf(n: usize) -> Vec<u8> {
        let mut objs: Vec<String> = Vec::new();
        let kids: Vec<String> = (0..n).map(|i| format!("{} 0 R", 3 + 2 * i)).collect();
        objs.push("<< /Type /Catalog /Pages 2 0 R >>".into());
        objs.push(format!("<< /Type /Pages /Kids [{}] /Count {n} >>", kids.join(" ")));
        for i in 0..n {
            let g = (i + 1) as f32 / (n + 1) as f32;
            let content = format!("{g} g 0 0 612 792 re f");
            objs.push(format!(
                "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents {} 0 R >>",
                4 + 2 * i
            ));
            objs.push(format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len()));
        }
        let mut out = b"%PDF-1.4\n".to_vec();
        let mut offs = Vec::new();
        for (i, o) in objs.iter().enumerate() {
            offs.push(out.len());
            out.extend(format!("{} 0 obj\n{o}\nendobj\n", i + 1).bytes());
        }
        let xref = out.len();
        out.extend(format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).bytes());
        for o in offs {
            out.extend(format!("{o:010} 00000 n \n").bytes());
        }
        out.extend(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", objs.len() + 1).bytes());
        out
    }

    fn tmp(name: &str, bytes: &[u8]) -> PathBuf {
        let p = std::env::temp_dir().join(format!("opensidian-pdf-{}-{name}", std::process::id()));
        std::fs::write(&p, bytes).unwrap();
        p
    }

    #[test]
    fn pdf_query_is_strict() {
        assert_eq!(parse_query(Some("page=3&w=700")), Some((3, 700)));
        assert_eq!(parse_query(Some("w=700&page=1")), Some((1, 700)));
        assert_eq!(parse_query(Some("page=1&w=999999")), Some((1, MAX_W)));
        for q in ["", "page=1", "w=700", "page=0&w=700", "page=1&w=0", "page=-1&w=7",
                  "page=1&w=7&x=1", "page=1&page=2&w=7", "page=1e3&w=7", "page=&w=7",
                  "page=1&w=7&", "page=99999999&w=7", "page=%31&w=7"] {
            assert_eq!(parse_query(Some(q)), None, "{q:?}");
        }
        assert_eq!(parse_query(None), None);
    }

    #[test]
    fn pdf_scale_caps_both_sides() {
        assert_eq!(scale_for(612.0, 792.0, 612), Some(1.0));
        let s = scale_for(612.0, 792.0, 100_000).unwrap();
        assert!((612.0 * s).round() <= MAX_W as f32);
        // a page claiming 10^6 pt tall must not buy a gigapixel pixmap
        let s = scale_for(100.0, 1_000_000.0, 2048).unwrap();
        assert!(100.0 * s <= MAX_SIDE && 1_000_000.0 * s <= MAX_SIDE + 0.5);
        for (w, h) in [(0.0, 792.0), (612.0, -1.0), (f32::NAN, 1.0), (f32::INFINITY, 1.0)] {
            assert_eq!(scale_for(w, h, 700), None);
        }
    }

    #[test]
    fn pdf_info_and_pages_render_the_requested_page() {
        let p = tmp("three.pdf", &mini_pdf(3));
        let d = load(&p).expect("mini pdf parses");
        let i = info(&d);
        assert_eq!(i.pages, 3);
        assert_eq!(i.sizes, vec![[612.0, 792.0]; 3]);
        let png = page_png(&d, 2, 306).expect("page 2 renders");
        assert_eq!(&png[1..4], b"PNG");
        // IHDR width/height: 306 x 396 (half scale)
        let wh = |b: &[u8], o: usize| u32::from_be_bytes(b[o..o + 4].try_into().unwrap());
        assert_eq!((wh(&png, 16), wh(&png, 20)), (306, 396));
        // pages differ (each page has its own gray) and page 4 does not exist
        assert_ne!(page_png(&d, 1, 50), page_png(&d, 3, 50));
        assert_eq!(page_png(&d, 4, 50), None);
        assert_eq!(page_png(&d, 0, 50), None);
        let _ = std::fs::remove_file(&p);
    }

    /// a one-page 200x100 PDF whose content does NOT paint the page background:
    /// a std-14 Helvetica line + a small black box — what real documents look like
    /// (mini_pdf's full-page fill is what hid #44 from every earlier test).
    fn unpainted_page_pdf() -> Vec<u8> {
        let content = "BT /F1 18 Tf 20 60 Td (PAPER 44) Tj ET 0 g 150 20 20 20 re f";
        let objs = [
            "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 100] /Contents 4 0 R \
             /Resources << /Font << /F1 5 0 R >> >> >>".to_string(),
            format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len()),
            "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_string(),
        ];
        let mut out = b"%PDF-1.4\n".to_vec();
        let mut offs = Vec::new();
        for (i, o) in objs.iter().enumerate() {
            offs.push(out.len());
            out.extend(format!("{} 0 obj\n{o}\nendobj\n", i + 1).bytes());
        }
        let xref = out.len();
        out.extend(format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).bytes());
        for o in offs {
            out.extend(format!("{o:010} 00000 n \n").bytes());
        }
        out.extend(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", objs.len() + 1).bytes());
        out
    }

    #[test]
    fn pdf_unpainted_page_renders_on_opaque_white_paper() {
        // issue #44: hayro's default background is TRANSPARENT; on the dark theme a
        // text-only page was dark glyphs on alpha 0 — the user saw "no PDF".
        let p = tmp("unpainted.pdf", &unpainted_page_pdf());
        let d = load(&p).expect("unpainted pdf parses");
        let px = page_pixmap(&d, 1, 200).expect("page 1 renders");
        assert_eq!((px.width(), px.height()), (200, 100));
        // the corners hold no content: they must be the paper, fully opaque white
        for (x, y) in [(0, 0), (199, 0), (0, 99), (199, 99), (100, 5)] {
            let c = px.sample(x, y);
            assert_eq!((c.r, c.g, c.b, c.a), (255, 255, 255, 255), "paper at ({x},{y})");
        }
        // EVERY pixel is opaque: nothing of the page lets the dark theme through
        assert!(px.data().iter().all(|c| c.a == 255), "a page pixel is not opaque");
        // and the content is still there: the box (y flipped: 150..170 x, 80..60 px y)
        let b = px.sample(160, 70);
        assert_eq!((b.r, b.g, b.b, b.a), (0, 0, 0, 255), "black box");
        // the text line drew dark ink in its band (x 20..130, y ~22..40 px)
        let ink = (22..42u16).flat_map(|y| (20..130u16).map(move |x| (x, y)))
            .filter(|&(x, y)| px.sample(x, y).r < 128).count();
        assert!(ink > 50, "the text drew {ink} dark pixels");
        // the PNG the webview gets carries the same paper (RGBA, not transparent)
        let png = page_png(&d, 1, 200).expect("png");
        assert_eq!(&png[1..4], b"PNG");
        let _ = std::fs::remove_file(&p);
    }

    /// the shape of the harness's huge.pdf (scripts/fixtures/gen-pdf.sh): n pages, each a
    /// full-page colour fill + the page number in 240 pt std-14 Helvetica + a 40 pt
    /// "page i of n" line — the text makes every render load and draw the Type1 font
    pub fn huge_like_pdf(n: usize) -> Vec<u8> {
        let pal = ["0.86 0.20 0.18", "0.18 0.45 0.86", "0.15 0.62 0.30", "0.95 0.70 0.10", "0.55 0.25 0.75"];
        let mut objs: Vec<String> = Vec::new();
        let kids: Vec<String> = (0..n).map(|i| format!("{} 0 R", 4 + 2 * i)).collect();
        objs.push("<< /Type /Catalog /Pages 2 0 R >>".into());
        objs.push(format!("<< /Type /Pages /Kids [{}] /Count {n} >>", kids.join(" ")));
        objs.push("<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".into());
        for i in 1..=n {
            let c = format!(
                "{} rg\n0 0 612 792 re\nf\nBT\n/F1 240 Tf\n1 1 1 rg\n210 360 Td\n({i}) Tj\nET\nBT\n/F1 40 Tf\n1 1 1 rg\n40 60 Td\n(page {i} of {n}) Tj\nET\n",
                pal[(i - 1) % pal.len()]
            );
            objs.push(format!(
                "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 3 0 R >> >> /Contents {} 0 R >>",
                3 + 2 * i
            ));
            objs.push(format!("<< /Length {} >>\nstream\n{c}\nendstream", c.len()));
        }
        let mut out = b"%PDF-1.7\n".to_vec();
        let mut offs = Vec::new();
        for (i, o) in objs.iter().enumerate() {
            offs.push(out.len());
            out.extend(format!("{} 0 obj\n{o}\nendobj\n", i + 1).bytes());
        }
        let xref = out.len();
        out.extend(format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).bytes());
        for o in offs {
            out.extend(format!("{o:010} 00000 n \n").bytes());
        }
        out.extend(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", objs.len() + 1).bytes());
        out
    }

    /// pdfsec A, the Rust half: what the app does between "the embed asked" and "page 1's
    /// PNG is ready" for a 500-page PDF — the worker's load + parse, `pdf_info` (500 page
    /// sizes) and page 1 rendered at a pane's width and PNG-encoded — in the build profile
    /// the gate runs (a plain `cargo test` = [profile.dev] + its package overrides, see
    /// Cargo.toml "pdfsec"). Best of 3, so one scheduler hiccup is not a red; the budget is
    /// a third of the gate's 3 s, which also pays for the switcher, IPC and WebKit's decode.
    #[test]
    fn pdf_first_page_of_a_500_page_pdf_is_fast() {
        const BUDGET_MS: u128 = 1000;
        let p = tmp("huge500.pdf", &huge_like_pdf(500));
        let f = File::open(&p).unwrap();
        let mut best = u128::MAX;
        let mut runs = Vec::new();
        for _ in 0..3 {
            let t0 = std::time::Instant::now();
            let d = load_file(&f).expect("huge-like pdf parses");
            let i = info(&d);
            assert_eq!(i.pages, 500);
            assert_eq!(i.sizes.len(), 500);
            let png = page_png(&d, 1, 768).expect("page 1 renders");
            let ms = t0.elapsed().as_millis();
            assert_eq!(&png[1..4], b"PNG");
            let wh = |b: &[u8], o: usize| u32::from_be_bytes(b[o..o + 4].try_into().unwrap());
            // 612x792 pt at 768/612: f32 rounding may floor a side by one px
            let (w, h) = (wh(&png, 16), wh(&png, 20));
            assert!((767..=768).contains(&w) && (992..=994).contains(&h), "page 1 is {w}x{h}, want ~768x993");
            runs.push(ms);
            best = best.min(ms);
        }
        eprintln!("[pdfsec] load+info+page1(768px) png: runs {runs:?} ms, best {best} ms (budget {BUDGET_MS})");
        assert!(best <= BUDGET_MS, "500-page pdf: load + info + page 1 took {best} ms (> {BUDGET_MS}); runs {runs:?}");
        let _ = std::fs::remove_file(&p);
    }

    #[test]
    fn pdf_broken_and_oversize_load_nothing_and_never_panic() {
        let p = tmp("broken.pdf", b"%PDF-1.4\n1 0 obj << /Type /Catalog");
        assert!(load(&p).is_none());
        std::fs::write(&p, b"").unwrap();
        assert!(load(&p).is_none());
        let f = std::fs::OpenOptions::new().write(true).open(&p).unwrap();
        f.set_len(MAX_PDF_BYTES + 1).unwrap();
        assert!(load(&p).is_none(), "over the cap is never parsed");
        let _ = std::fs::remove_file(&p);
    }

    #[test]
    fn pdf_worker_serves_fifo_and_caches() {
        let p = tmp("worker.pdf", &mini_pdf(2));
        let (tx, rx) = mpsc::channel();
        let t2 = tx.clone();
        queue_info(p.clone(), Box::new(move |r| tx.send(format!("{:?}", r.map(|i| i.pages))).unwrap()));
        queue_render(p.clone(), 2, 100, Box::new(move |r| t2.send(format!("{}", r.map(|b| b.len() > 8).unwrap_or(false))).unwrap()));
        assert_eq!(rx.recv().unwrap(), "Some(2)");
        assert_eq!(rx.recv().unwrap(), "true");
        let (tx, rx) = mpsc::channel();
        queue_render(p.clone(), 9, 100, Box::new(move |r| tx.send(r.is_none()).unwrap()));
        assert!(rx.recv().unwrap(), "a page that does not exist renders nothing");
        let _ = std::fs::remove_file(&p);
    }

    /// #289 review (CodeAnt): every queued job holds an open file. With the worker busy
    /// (nothing taken off this queue), requests past QUEUE_MAX are answered None AT ONCE
    /// and their file is closed; they do not pile up one descriptor each without bound.
    #[test]
    fn a_full_queue_answers_at_once_instead_of_holding_descriptors() {
        let p = tmp("queue.pdf", &mini_pdf(1));
        let (tx, rx) = new_queue();
        let answered = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        for _ in 0..QUEUE_MAX + 3 {
            let a = answered.clone();
            enqueue_on(Some(&tx), Job::Info(File::open(&p).unwrap(), Box::new(move |r| {
                assert!(r.is_none());
                a.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            })));
        }
        assert_eq!(answered.load(std::sync::atomic::Ordering::SeqCst), 3, "past QUEUE_MAX each request is answered at once");
        assert_eq!(rx.try_iter().count(), QUEUE_MAX, "exactly QUEUE_MAX jobs (open files) wait");
        // no worker at all: answered at once too
        let a = answered.clone();
        enqueue_on(None, Job::Info(File::open(&p).unwrap(), Box::new(move |_| {
            a.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        })));
        assert_eq!(answered.load(std::sync::atomic::Ordering::SeqCst), 4);
        let _ = std::fs::remove_file(&p);
    }
}
