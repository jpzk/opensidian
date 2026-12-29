// SPDX-License-Identifier: GPL-3.0-or-later
//! Adds clickable link annotations to the PDF WebKitGTK prints.
//!
//! WebKitGTK writes no `/Annots`. `pdfexport` paints each link as a nearly
//! transparent box whose fill colour encodes its mark index (`rgb(1, g, b)` at
//! alpha 0.004). This module reads the PDF, finds those boxes on every page by
//! walking each page content stream (transforms, clips, fills) and writes an
//! incremental update that adds `/Annots` to the affected pages. The page
//! content stays exactly as WebKit wrote it. No external tool is used.

use crate::pdfexport::Mark;
use std::collections::HashMap;

type Rect = [f32; 4];

const MAX_OBJECT_BYTES: usize = 64 * 1024 * 1024;

#[derive(Debug, Clone)]
enum Val {
    Null,
    Bool(bool),
    Num(f64),
    Name(String),
    Str(Vec<u8>),
    Arr(Vec<Val>),
    Dict(Vec<(String, Val)>),
    Ref(u32, u16),
}

struct Cursor<'a> {
    b: &'a [u8],
    i: usize,
}

impl<'a> Cursor<'a> {
    fn new(b: &'a [u8], i: usize) -> Self {
        Cursor { b, i }
    }

    fn ws(&mut self) {
        while self.i < self.b.len() {
            match self.b[self.i] {
                b' ' | b'\n' | b'\r' | b'\t' | 0x0c | 0 => self.i += 1,
                b'%' => {
                    while self.i < self.b.len() && self.b[self.i] != b'\n' {
                        self.i += 1;
                    }
                }
                _ => break,
            }
        }
    }

    fn peek(&mut self) -> Option<u8> {
        self.ws();
        self.b.get(self.i).copied()
    }

    fn starts(&mut self, s: &[u8]) -> bool {
        self.i <= self.b.len() && self.b[self.i..].starts_with(s)
    }

    fn word(&mut self) -> Option<Vec<u8>> {
        self.ws();
        let a = self.i;
        while self.i < self.b.len() && !is_delim(self.b[self.i]) {
            self.i += 1;
        }
        (self.i > a).then(|| self.b[a..self.i].to_vec())
    }

    fn int(&mut self) -> Option<i64> {
        let w = self.word()?;
        std::str::from_utf8(&w).ok()?.parse::<i64>().ok()
    }

    fn value(&mut self) -> Result<Val, String> {
        self.ws();
        let Some(c) = self.b.get(self.i).copied() else {
            return Err("pdf: unexpected end".into());
        };
        match c {
            b'<' if self.b.get(self.i + 1) == Some(&b'<') => self.dict(),
            b'<' => {
                self.i += 1;
                let mut nibbles = Vec::new();
                while self.i < self.b.len() && self.b[self.i] != b'>' {
                    if let Some(n) = hexval(self.b[self.i]) {
                        nibbles.push(n);
                    }
                    self.i += 1;
                }
                if self.i < self.b.len() {
                    self.i += 1;
                }
                if nibbles.len() % 2 == 1 {
                    nibbles.push(0);
                }
                Ok(Val::Str(nibbles.chunks(2).map(|c| (c[0] << 4) | c[1]).collect()))
            }
            b'[' => {
                self.i += 1;
                let mut a = Vec::new();
                loop {
                    self.ws();
                    match self.b.get(self.i).copied() {
                        None => return Err("pdf: open array".into()),
                        Some(b']') => {
                            self.i += 1;
                            break;
                        }
                        _ => a.push(self.value()?),
                    }
                }
                Ok(Val::Arr(a))
            }
            b'/' => {
                self.i += 1;
                let w = self.word().unwrap_or_default();
                let name = String::from_utf8_lossy(&w).into_owned();
                Ok(Val::Name(name))
            }
            b'(' => {
                let mut out = Vec::new();
                let mut depth = 1usize;
                self.i += 1;
                while self.i < self.b.len() && depth > 0 {
                    let ch = self.b[self.i];
                    self.i += 1;
                    match ch {
                        b'\\' => {
                            if self.i < self.b.len() {
                                let n = self.b[self.i];
                                self.i += 1;
                                out.push(match n {
                                    b'n' => b'\n',
                                    b'r' => b'\r',
                                    b't' => b'\t',
                                    b'b' => 8,
                                    b'f' => 12,
                                    other => other,
                                });
                            }
                        }
                        b'(' => {
                            depth += 1;
                            out.push(ch);
                        }
                        b')' => {
                            depth -= 1;
                            if depth > 0 {
                                out.push(ch);
                            }
                        }
                        _ => out.push(ch),
                    }
                }
                Ok(Val::Str(out))
            }
            _ => {
                let save = self.i;
                let w = self.word().ok_or("pdf: missing token")?;
                match w.as_slice() {
                    b"true" => return Ok(Val::Bool(true)),
                    b"false" => return Ok(Val::Bool(false)),
                    b"null" => return Ok(Val::Null),
                    _ => {}
                }
                let s = std::str::from_utf8(&w).map_err(|_| "pdf: bad number".to_string())?;
                let Ok(n) = s.parse::<f64>() else {
                    self.i = save;
                    return Err(format!("pdf: unexpected token {s:?}"));
                };
                // Indirect reference: integer integer R
                if !s.contains('.') && !s.contains('e') && !s.contains('E') && n >= 0.0 {
                    let after_first = self.i;
                    if let Some(gen) = self.int() {
                        if gen >= 0 && gen <= 65535 {
                            self.ws();
                            if self.b.get(self.i) == Some(&b'R')
                                && self.b.get(self.i + 1).is_none_or(|&x| is_delim(x))
                            {
                                self.i += 1;
                                return Ok(Val::Ref(n as u32, gen as u16));
                            }
                        }
                    }
                    self.i = after_first;
                }
                Ok(Val::Num(n))
            }
        }
    }

    fn dict(&mut self) -> Result<Val, String> {
        self.i += 2;
        let mut d = Vec::new();
        loop {
            self.ws();
            match self.b.get(self.i).copied() {
                None => return Err("pdf: open dictionary".into()),
                Some(b'>') if self.b.get(self.i + 1) == Some(&b'>') => {
                    self.i += 2;
                    break;
                }
                _ => {}
            }
            if self.b.get(self.i) != Some(&b'/') {
                return Err("pdf: dictionary key is not a name".into());
            }
            self.i += 1;
            let key = String::from_utf8_lossy(&self.word().unwrap_or_default()).into_owned();
            let v = self.value()?;
            d.push((key, v));
        }
        Ok(Val::Dict(d))
    }
}

fn is_delim(c: u8) -> bool {
    matches!(c, b' ' | b'\n' | b'\r' | b'\t' | 0x0c | 0 | b'(' | b')' | b'<' | b'>' | b'[' | b']' | b'{' | b'}' | b'/' | b'%')
}

fn hexval(c: u8) -> Option<u8> {
    match c {
        b'0'..=b'9' => Some(c - b'0'),
        b'a'..=b'f' => Some(c - b'a' + 10),
        b'A'..=b'F' => Some(c - b'A' + 10),
        _ => None,
    }
}

fn dict_get<'a>(v: &'a Val, key: &str) -> Option<&'a Val> {
    match v {
        Val::Dict(d) => d.iter().find(|(k, _)| k == key).map(|(_, v)| v),
        _ => None,
    }
}

fn as_ref(v: &Val) -> Option<(u32, u16)> {
    match v {
        Val::Ref(n, g) => Some((*n, *g)),
        _ => None,
    }
}

fn as_num(v: &Val) -> Option<f64> {
    match v {
        Val::Num(n) => Some(*n),
        _ => None,
    }
}

fn as_name(v: &Val) -> Option<&str> {
    match v {
        Val::Name(n) => Some(n),
        _ => None,
    }
}

fn as_array(v: &Val) -> Option<&[Val]> {
    match v {
        Val::Arr(a) => Some(a),
        _ => None,
    }
}

struct Obj {
    val: Val,
    stream: Option<Vec<u8>>,
}

struct Doc<'a> {
    data: &'a [u8],
    offsets: HashMap<u32, usize>,
    trailer: Vec<(String, Val)>,
    xref_offset: usize,
    size: u32,
}

impl<'a> Doc<'a> {
    fn parse(data: &'a [u8]) -> Result<Self, String> {
        let sx = find_last(data, b"startxref").ok_or("pdf: no startxref")?;
        let mut c = Cursor::new(data, sx + b"startxref".len());
        let xref = c.int().ok_or("pdf: bad startxref")?;
        let xref = usize::try_from(xref).map_err(|_| "pdf: bad startxref")?;
        if xref >= data.len() {
            return Err("pdf: xref offset outside file".into());
        }
        let mut offsets = HashMap::new();
        let mut trailer: Vec<(String, Val)> = Vec::new();
        let mut cur = xref;
        let mut seen: Vec<usize> = Vec::new();
        loop {
            if seen.contains(&cur) || seen.len() > 64 || cur >= data.len() {
                return Err("pdf: xref loop".into());
            }
            seen.push(cur);
            let mut c = Cursor::new(data, cur);
            c.ws();
            if !c.starts(b"xref") {
                return Err("pdf: xref is not a classic table".into());
            }
            c.i += 4;
            loop {
                c.ws();
                if c.starts(b"trailer") {
                    c.i += 7;
                    break;
                }
                let start = c.int().ok_or("pdf: bad xref subsection")?;
                let count = c.int().ok_or("pdf: bad xref count")?;
                if start < 0 || count < 0 || count > 1_000_000 {
                    return Err("pdf: bad xref subsection".into());
                }
                for k in 0..count {
                    let off = c.int().ok_or("pdf: bad xref entry")?;
                    let _gen = c.int().ok_or("pdf: bad xref entry")?;
                    let w = c.word().ok_or("pdf: bad xref entry")?;
                    if w == b"n" && off >= 0 {
                        offsets.entry((start + k) as u32).or_insert(off as usize);
                    }
                }
            }
            let tr = match c.value()? {
                Val::Dict(d) => d,
                _ => return Err("pdf: trailer is not a dictionary".into()),
            };
            if trailer.is_empty() {
                trailer = tr.clone();
            }
            let prev = dict_get(&Val::Dict(tr), "Prev").and_then(as_num);
            match prev {
                Some(p) if p >= 0.0 => cur = p as usize,
                _ => break,
            }
        }
        let size = dict_get(&Val::Dict(trailer.clone()), "Size").and_then(as_num).unwrap_or(0.0) as u32;
        if size == 0 {
            return Err("pdf: trailer has no Size".into());
        }
        Ok(Doc { data, offsets, trailer, xref_offset: xref, size })
    }

    fn object(&self, num: u32) -> Result<Obj, String> {
        let off = *self.offsets.get(&num).ok_or_else(|| format!("pdf: object {num} not found"))?;
        if off >= self.data.len() {
            return Err(format!("pdf: object {num} offset outside file"));
        }
        let mut c = Cursor::new(self.data, off);
        let n = c.int().ok_or("pdf: bad object header")?;
        let _g = c.int().ok_or("pdf: bad object header")?;
        if n != num as i64 || c.word().as_deref() != Some(b"obj") {
            return Err(format!("pdf: object {num} has a bad header"));
        }
        let val = c.value()?;
        c.ws();
        let mut stream = None;
        if c.starts(b"stream") {
            c.i += 6;
            if c.b.get(c.i) == Some(&b'\r') {
                c.i += 1;
            }
            if c.b.get(c.i) == Some(&b'\n') {
                c.i += 1;
            }
            let start = c.i;
            let len = dict_get(&val, "Length").and_then(as_num).ok_or("pdf: stream without direct Length")?;
            if !len.is_finite() || len < 0.0 || len.fract() != 0.0 || len > MAX_OBJECT_BYTES as f64 {
                return Err("pdf: bad stream length".into());
            }
            let len = len as usize;
            if start.checked_add(len).is_none_or(|e| e > self.data.len()) {
                return Err("pdf: stream outside file".into());
            }
            stream = Some(self.data[start..start + len].to_vec());
        }
        Ok(Obj { val, stream })
    }

    fn dict_of(&self, v: &Val) -> Result<Val, String> {
        match as_ref(v) {
            Some((n, _)) => Ok(self.object(n)?.val),
            None => Ok(v.clone()),
        }
    }

    /// Page object numbers and dictionaries, in document order.
    fn pages(&self) -> Result<Vec<(u32, Val)>, String> {
        let tr = Val::Dict(self.trailer.clone());
        let root = as_ref(dict_get(&tr, "Root").ok_or("pdf: trailer has no Root")?).ok_or("pdf: bad Root")?;
        let cat = self.object(root.0)?.val;
        let pages_ref = as_ref(dict_get(&cat, "Pages").ok_or("pdf: catalog has no Pages")?).ok_or("pdf: bad Pages")?;
        let mut out = Vec::new();
        let mut seen = Vec::new();
        self.walk_pages(pages_ref.0, &mut out, &mut seen)?;
        Ok(out)
    }

    /// An attribute on the page or inherited from a parent page-tree node.
    fn inherited(&self, node: &Val, key: &str) -> Result<Option<Val>, String> {
        let mut cur = node.clone();
        for _ in 0..32 {
            if let Some(v) = dict_get(&cur, key) {
                return Ok(Some(v.clone()));
            }
            let Some((n, _)) = dict_get(&cur, "Parent").and_then(as_ref) else {
                return Ok(None);
            };
            cur = self.object(n)?.val;
        }
        Ok(None)
    }

    fn walk_pages(&self, num: u32, out: &mut Vec<(u32, Val)>, seen: &mut Vec<u32>) -> Result<(), String> {
        if seen.contains(&num) || seen.len() > 10_000 {
            return Err("pdf: page tree loops".into());
        }
        seen.push(num);
        let node = self.object(num)?.val;
        match dict_get(&node, "Kids") {
            Some(Val::Arr(kids)) => {
                for k in kids {
                    if let Some((child, _)) = as_ref(k) {
                        self.walk_pages(child, out, seen)?;
                    }
                }
            }
            _ => out.push((num, node)),
        }
        Ok(())
    }
}

fn find_last(h: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || h.len() < needle.len() {
        return None;
    }
    (0..=h.len() - needle.len()).rev().find(|&i| &h[i..i + needle.len()] == needle)
}

fn decode_stream(obj: &Obj) -> Result<Vec<u8>, String> {
    let raw = obj.stream.as_ref().ok_or("pdf: content is not a stream")?;
    let filters: Vec<&str> = match dict_get(&obj.val, "Filter") {
        None => Vec::new(),
        Some(Val::Name(n)) => vec![n.as_str()],
        Some(Val::Arr(a)) => a.iter().filter_map(as_name).collect(),
        _ => return Err("pdf: bad Filter".into()),
    };
    match filters.as_slice() {
        [] => Ok(raw.clone()),
        ["FlateDecode"] => {
            use std::io::Read;
            let mut out = Vec::new();
            let z = flate2::read::ZlibDecoder::new(&raw[..]);
            z.take(MAX_OBJECT_BYTES as u64 + 1).read_to_end(&mut out).map_err(|e| format!("pdf: inflate: {e}"))?;
            if out.len() > MAX_OBJECT_BYTES {
                return Err("pdf: content stream too large".into());
            }
            Ok(out)
        }
        other => Err(format!("pdf: unsupported filter {other:?}")),
    }
}

/// The mark index a fill colour stands for: red 1/255, green high byte,
/// blue low byte of the index.
fn mark_index([red, green, blue]: [f32; 3]) -> Option<usize> {
    let byte = |v: f32| (v * 255.0).round().clamp(0.0, 255.0) as usize;
    (byte(red) == 1).then(|| byte(green) * 256 + byte(blue))
}

fn multiply([a, b, c, d, e, f]: [f32; 6], m: [f32; 6]) -> [f32; 6] {
    [
        a * m[0] + b * m[2],
        a * m[1] + b * m[3],
        c * m[0] + d * m[2],
        c * m[1] + d * m[3],
        e * m[0] + f * m[2] + m[4],
        e * m[1] + f * m[3] + m[5],
    ]
}

fn on_page([a, b, c, d, e, f]: [f32; 6], [x0, y0, x1, y1]: Rect) -> Rect {
    let (ax, ay) = (a * x0 + c * y0 + e, b * x0 + d * y0 + f);
    let (bx, by) = (a * x1 + c * y1 + e, b * x1 + d * y1 + f);
    [ax.min(bx), ay.min(by), ax.max(bx), ay.max(by)]
}

fn overlap(a: Rect, b: Rect) -> Rect {
    [a[0].max(b[0]), a[1].max(b[1]), a[2].min(b[2]), a[3].min(b[3])]
}

const EMPTY_CLIP: Rect = [-1.0e9, -1.0e9, 1.0e9, 1.0e9];

/// Every filled rectangle drawn in a mark colour, as (mark index, rect) in
/// page coordinates. A box crossing a page break is drawn on both pages, each
/// clipped by its page; the clip keeps the visible part.
fn find_marks(content: &[u8]) -> Vec<(usize, Rect)> {
    let mut found = Vec::new();
    let mut matrix = [1.0f32, 0.0, 0.0, 1.0, 0.0, 0.0];
    let mut color = [0.0f32; 3];
    let mut clip = EMPTY_CLIP;
    let mut saved: Vec<([f32; 6], [f32; 3], Rect)> = Vec::new();
    let mut path: Option<Rect> = None;
    let mut nums: Vec<f32> = Vec::new();
    let mut i = 0usize;
    while i < content.len() {
        let c = content[i];
        match c {
            b' ' | b'\n' | b'\r' | b'\t' | 0x0c | 0 => {
                i += 1;
            }
            b'%' => {
                while i < content.len() && content[i] != b'\n' {
                    i += 1;
                }
            }
            b'(' => {
                let mut depth = 1usize;
                i += 1;
                while i < content.len() && depth > 0 {
                    match content[i] {
                        b'\\' => i += 2,
                        b'(' => {
                            depth += 1;
                            i += 1;
                        }
                        b')' => {
                            depth -= 1;
                            i += 1;
                        }
                        _ => i += 1,
                    }
                }
            }
            b'<' => {
                if content.get(i + 1) == Some(&b'<') {
                    i += 2;
                } else {
                    i += 1;
                    while i < content.len() && content[i] != b'>' {
                        i += 1;
                    }
                    i = (i + 1).min(content.len());
                }
            }
            b'>' => i += 1,
            b'[' | b']' | b'{' | b'}' => i += 1,
            b'/' => {
                i += 1;
                while i < content.len() && !is_delim(content[i]) {
                    i += 1;
                }
            }
            _ => {
                let a = i;
                while i < content.len() && !is_delim(content[i]) {
                    i += 1;
                }
                let tok = &content[a..i];
                if let Ok(s) = std::str::from_utf8(tok) {
                    if let Ok(n) = s.parse::<f32>() {
                        nums.push(n);
                        continue;
                    }
                }
                match tok {
                    b"q" => saved.push((matrix, color, clip)),
                    b"Q" => {
                        if let Some((m, c, cl)) = saved.pop() {
                            matrix = m;
                            color = c;
                            clip = cl;
                        }
                    }
                    b"cm" if nums.len() >= 6 => {
                        let a = nums.len();
                        let m = [nums[a - 6], nums[a - 5], nums[a - 4], nums[a - 3], nums[a - 2], nums[a - 1]];
                        matrix = multiply(m, matrix);
                    }
                    b"rg" if nums.len() >= 3 => {
                        let a = nums.len();
                        color = [nums[a - 3], nums[a - 2], nums[a - 1]];
                    }
                    b"g" if !nums.is_empty() => {
                        let v = nums[nums.len() - 1];
                        color = [v, v, v];
                    }
                    b"k" if nums.len() >= 4 => {
                        let a = nums.len();
                        let (cc, m, y, k) = (nums[a - 4], nums[a - 3], nums[a - 2], nums[a - 1]);
                        color = [(1.0 - cc) * (1.0 - k), (1.0 - m) * (1.0 - k), (1.0 - y) * (1.0 - k)];
                    }
                    b"re" if nums.len() >= 4 => {
                        let a = nums.len();
                        let (x, y, w, h) = (nums[a - 4], nums[a - 3], nums[a - 2], nums[a - 1]);
                        path = Some([x, y, x + w, y + h]);
                    }
                    b"W" | b"W*" => {
                        if let Some(r) = path {
                            clip = overlap(clip, on_page(matrix, r));
                        }
                    }
                    b"n" => path = None,
                    b"f" | b"F" | b"f*" => {
                        if let (Some(r), Some(idx)) = (path.take(), mark_index(color)) {
                            let shown = overlap(clip, on_page(matrix, r));
                            if shown[0] < shown[2] && shown[1] < shown[3] {
                                found.push((idx, shown));
                            }
                        }
                    }
                    _ => {}
                }
                nums.clear();
            }
        }
    }
    found
}


fn num_str(v: f64) -> String {
    if !v.is_finite() {
        return "0".into();
    }
    if v.fract() == 0.0 && v.abs() < 1.0e12 {
        format!("{}", v as i64)
    } else {
        let s = format!("{:.4}", v);
        s.trim_end_matches('0').trim_end_matches('.').to_string()
    }
}

fn serialize(v: &Val) -> String {
    match v {
        Val::Null => "null".into(),
        Val::Bool(b) => if *b { "true".into() } else { "false".into() },
        Val::Num(n) => num_str(*n),
        Val::Name(n) => format!("/{n}"),
        Val::Str(bytes) => {
            if bytes.iter().all(|b| (0x20..=0x7e).contains(b)) {
                let mut o = String::from("(");
                for &b in bytes {
                    if matches!(b, b'\\' | b'(' | b')') {
                        o.push('\\');
                    }
                    o.push(b as char);
                }
                o.push(')');
                o
            } else {
                let mut o = String::from("<FEFF");
                for u in String::from_utf8_lossy(bytes).encode_utf16() {
                    o.push_str(&format!("{u:04X}"));
                }
                o.push('>');
                o
            }
        }
        Val::Arr(a) => format!("[{}]", a.iter().map(serialize).collect::<Vec<_>>().join(" ")),
        Val::Dict(d) => format!(
            "<<{}>>",
            d.iter().map(|(k, v)| format!("/{k} {}", serialize(v))).collect::<Vec<_>>().join(" ")
        ),
        Val::Ref(n, g) => format!("{n} {g} R"),
    }
}

/// Build a PDF string literal for a URI (literal ASCII, else UTF-16BE hex).
fn uri_value(s: &str) -> Val {
    Val::Str(s.as_bytes().to_vec())
}

/// Add link annotations to `pdf`. Returns the updated bytes. A PDF without
/// marks is returned unchanged. On failure the caller may keep the unlinked
/// PDF: the links are an enhancement, never a reason to lose the export.
pub fn add(pdf: &[u8], marks: &[Mark]) -> Result<Vec<u8>, String> {
    if marks.is_empty() {
        return Ok(pdf.to_vec());
    }
    let doc = Doc::parse(pdf)?;
    let pages = doc.pages()?;
    let mut boxes: Vec<Vec<(u32, Rect)>> = vec![Vec::new(); marks.len()];
    for (pn, node) in &pages {
        let refs: Vec<u32> = match dict_get(node, "Contents") {
            Some(Val::Ref(n, _)) => vec![*n],
            Some(Val::Arr(a)) => a.iter().filter_map(|v| as_ref(v).map(|(n, _)| n)).collect(),
            _ => Vec::new(),
        };
        for n in refs {
            let obj = doc.object(n)?;
            let content = decode_stream(&obj)?;
            for (idx, rect) in find_marks(&content) {
                if let Some(list) = boxes.get_mut(idx) {
                    list.push((*pn, rect));
                }
            }
        }
    }
    let mut annots_by_page: Vec<(u32, Vec<Val>)> = Vec::new();
    for (i, mark) in marks.iter().enumerate() {
        let action: Option<(&str, Val)> = if let Some(uri) = &mark.uri {
            // F2, second layer: never write a URI action with a scheme outside
            // http/https/mailto, even if a mark carrying one gets here.
            if !crate::pdfexport::link_scheme_ok(uri) {
                continue;
            }
            let action = Val::Dict(vec![
                ("S".into(), Val::Name("URI".into())),
                ("Type".into(), Val::Name("Action".into())),
                ("URI".into(), uri_value(uri)),
            ]);
            Some(("A", action))
        } else if let Some(to) = mark.to {
            match boxes.get(to).and_then(|b| b.first()).copied() {
                Some((page, rect)) => {
                    let dest = Val::Arr(vec![
                        Val::Ref(page, 0),
                        Val::Name("XYZ".into()),
                        Val::Num(rect[0] as f64),
                        Val::Num(rect[3] as f64),
                        Val::Null,
                    ]);
                    Some(("Dest", dest))
                }
                None => continue,
            }
        } else {
            continue;
        };
        let Some((key, value)) = action else { continue };
        for (page, rect) in &boxes[i] {
            let mut d = vec![
                ("Type".into(), Val::Name("Annot".into())),
                ("Subtype".into(), Val::Name("Link".into())),
                (
                    "Rect".into(),
                    Val::Arr(rect.iter().map(|v| Val::Num(*v as f64)).collect()),
                ),
                ("Border".into(), Val::Arr(vec![Val::Num(0.0), Val::Num(0.0), Val::Num(0.0)])),
                ("F".into(), Val::Num(4.0)),
            ];
            d.push((key.into(), value.clone()));
            let annot = Val::Dict(d);
            match annots_by_page.iter_mut().find(|(p, _)| p == page) {
                Some((_, list)) => list.push(annot),
                None => annots_by_page.push((*page, vec![annot])),
            }
        }
    }
    if annots_by_page.is_empty() {
        return Ok(pdf.to_vec());
    }

    let mut out = pdf.to_vec();
    if !out.ends_with(b"\n") {
        out.push(b'\n');
    }
    let mut next = doc.size.max(doc.offsets.keys().copied().max().unwrap_or(0) + 1);
    let mut written: Vec<(u32, usize)> = Vec::new();
    for (page, annots) in &annots_by_page {
        let Some((_, page_val)) = pages.iter().find(|(n, _)| n == page) else { continue };
        let mut refs = Vec::new();
        for a in annots {
            let num = next;
            next += 1;
            let off = out.len();
            out.extend(format!("{num} 0 obj\n{}\nendobj\n", serialize(a)).bytes());
            written.push((num, off));
            // 0 = the same generation the trailer's /Size counts; the page objects are 0.
            refs.push(Val::Ref(num, 0));
        }
        let mut page_dict = match page_val {
            Val::Dict(d) => d.clone(),
            _ => continue,
        };
        page_dict.retain(|(k, _)| k != "Annots");
        page_dict.push(("Annots".into(), Val::Arr(refs)));
        let off = out.len();
        out.extend(format!("{page} 0 obj\n{}\nendobj\n", serialize(&Val::Dict(page_dict))).bytes());
        written.push((*page, off));
    }
    append_xref_and_trailer(&mut out, &doc, next, written);
    Ok(out)
}

fn append_xref_and_trailer(out: &mut Vec<u8>, doc: &Doc, next: u32, mut written: Vec<(u32, usize)>) {
    written.sort_by_key(|(n, _)| *n);
    let xref_at = out.len();
    out.extend(b"xref\n");
    let mut i = 0usize;
    while i < written.len() {
        let start = written[i].0;
        let mut j = i;
        while j < written.len() && written[j].0 == start + (j - i) as u32 {
            j += 1;
        }
        let count = j - i;
        out.extend(format!("{start} {count}\n").bytes());
        for (_, off) in &written[i..j] {
            out.extend(format!("{off:010} 00000 n \n").bytes());
        }
        i = j;
    }
    let tr = Val::Dict(doc.trailer.clone());
    let root = dict_get(&tr, "Root").cloned().unwrap_or(Val::Null);
    let info = dict_get(&tr, "Info").cloned();
    let mut new_trailer = format!("trailer\n<< /Size {next} /Root {} /Prev {}", serialize(&root), doc.xref_offset);
    if let Some(info) = info {
        new_trailer.push_str(&format!(" /Info {}", serialize(&info)));
    }
    new_trailer.push_str(&format!(" >>\nstartxref\n{xref_at}\n%%EOF\n"));
    out.extend(new_trailer.bytes());
}

/// Fill the page-label template: `{n}` is the current page, `{total}` the count.
/// F15c: Fluent wraps placeables in bidi isolation marks (U+2066..U+2069) for
/// right-to-left locales; in the PDF footer they would become invisible glyph
/// clusters and ToUnicode text, so they are stripped here.
pub fn page_label(template: &str, n: usize, total: usize) -> String {
    let clean: String = template.chars().filter(|c| !matches!(c, '\u{2066}'..='\u{2069}')).collect();
    clean
        .replace("{total}", &total.to_string())
        .replace("{n}", &n.to_string())
}

fn parse_media_box(v: &Val) -> Option<[f64; 4]> {
    let a = as_array(v)?;
    if a.len() < 4 {
        return None;
    }
    let (x0, y0, x1, y1) = (as_num(&a[0])?, as_num(&a[1])?, as_num(&a[2])?, as_num(&a[3])?);
    Some([x0.min(x1), y0.min(y1), x0.max(x1), y0.max(y1)])
}

/// One glyph of the page-number font: a shaped cluster of text drawn as a
/// Type 3 outline and mapped back to its characters by a ToUnicode CMap.
#[derive(Debug, Clone)]
struct FooterGlyph {
    width: f64,
    bbox: [f64; 4],
    proc: String,
    text: String,
}

struct ShapedFooter {
    codes: Vec<u8>,
    bbox: [f64; 4],
}

#[cfg(target_os = "linux")]
struct FooterShaper {
    glyphs: Vec<FooterGlyph>,
    seen: HashMap<String, usize>,
}

#[cfg(target_os = "linux")]
impl FooterShaper {
    fn new() -> Self {
        FooterShaper { glyphs: Vec::new(), seen: HashMap::new() }
    }

    /// Shape one footer label with Pango at 1000 units per em and split it into
    /// clusters. Each cluster becomes one Type 3 glyph and keeps its text for
    /// ToUnicode, so viewers can select and copy the footer as real text.
    fn shape(&mut self, text: &str) -> Result<ShapedFooter, String> {
        use gtk::cairo::{Content, Context, PathSegment, RecordingSurface};
        use gtk::glib::translate::{FromGlibPtrFull, ToGlibPtr};
        use gtk::pango;

        #[link(name = "pangocairo-1.0")]
        extern "C" {
            fn pango_cairo_create_layout(cr: *mut std::ffi::c_void) -> *mut pango::ffi::PangoLayout;
            fn pango_cairo_glyph_string_path(
                cr: *mut std::ffi::c_void,
                font: *mut std::ffi::c_void,
                glyphs: *mut std::ffi::c_void,
            );
        }

        let surface = RecordingSurface::create(Content::ColorAlpha, None)
            .map_err(|e| format!("page number surface: {e}"))?;
        let layout_ctx = Context::new(&surface).map_err(|e| format!("page number context: {e}"))?;
        layout_ctx.new_path();
        layout_ctx.move_to(0.0, 0.0);
        let raw = unsafe { pango_cairo_create_layout(layout_ctx.to_raw_none() as *mut std::ffi::c_void) };
        if raw.is_null() {
            return Err("page number: no pango layout".into());
        }
        let layout = unsafe { pango::Layout::from_glib_full(raw) };
        let mut desc = pango::FontDescription::from_string("Arial");
        desc.set_absolute_size(1000.0 * pango::SCALE as f64);
        layout.set_font_description(Some(&desc));
        layout.set_text(text);

        let bytes = text.as_bytes();
        let mut codes = Vec::new();
        let mut label_box: Option<[f64; 4]> = None;
        let mut pen_x = 0.0f64;
        for line in layout.lines_readonly() {
            for run in line.runs() {
                let item = run.item();
                let off = item.offset() as usize;
                let len = item.length() as usize;
                let item_end = off.saturating_add(len).min(bytes.len());
                let font = item.analysis().font();
                let font_ptr: *mut pango::ffi::PangoFont = font.to_glib_none().0;
                let gs = run.glyph_string();
                let infos = gs.glyph_info();
                let clusters = gs.log_clusters();
                if infos.is_empty() {
                    continue;
                }
                let mut ends: Vec<usize> = clusters
                    .iter()
                    .map(|c| off.saturating_add((*c).max(0) as usize))
                    .collect();
                ends.sort_unstable();
                ends.dedup();
                let mut k = 0usize;
                while k < infos.len() {
                    let rel = clusters[k].max(0) as usize;
                    let abs = off.saturating_add(rel).min(item_end);
                    let mut k2 = k + 1;
                    while k2 < infos.len() && clusters[k2] == clusters[k] {
                        k2 += 1;
                    }
                    let next_abs = ends
                        .iter()
                        .copied()
                        .find(|c| *c > abs)
                        .unwrap_or(item_end)
                        .min(item_end);
                    let cluster_text = if abs <= next_abs
                        && next_abs <= bytes.len()
                        && text.is_char_boundary(abs)
                        && text.is_char_boundary(next_abs)
                    {
                        &text[abs..next_abs]
                    } else {
                        ""
                    };
                    let n = k2 - k;
                    let mut sub = pango::GlyphString::new();
                    sub.set_size(n as i32);
                    for j in 0..n {
                        sub.glyph_info_mut()[j] = infos[k + j];
                    }
                    for j in 0..n {
                        sub.log_clusters_mut()[j] = 0;
                    }
                    let cluster_surface = RecordingSurface::create(Content::ColorAlpha, None)
                        .map_err(|e| format!("page number surface: {e}"))?;
                    let ctx = Context::new(&cluster_surface).map_err(|e| format!("page number context: {e}"))?;
                    ctx.new_path();
                    ctx.move_to(0.0, 0.0);
                    let glyphs_ptr: *mut pango::ffi::PangoGlyphString = sub.to_glib_none().0;
                    unsafe {
                        pango_cairo_glyph_string_path(
                            ctx.to_raw_none() as *mut std::ffi::c_void,
                            font_ptr as *mut std::ffi::c_void,
                            glyphs_ptr as *mut std::ffi::c_void,
                        );
                    }
                    let path = ctx.copy_path().map_err(|e| format!("page number path: {e}"))?;
                    let segs: Vec<PathSegment> = path.iter().collect();
                    let mut path_ops = String::new();
                    let (mut min_x, mut min_y, mut max_x, mut max_y) =
                        (f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY);
                    let mut bump = |x: f64, y: f64| {
                        min_x = min_x.min(x);
                        min_y = min_y.min(y);
                        max_x = max_x.max(x);
                        max_y = max_y.max(y);
                    };
                    for seg in &segs {
                        match *seg {
                            PathSegment::MoveTo((x, y)) => {
                                bump(x, y);
                                path_ops.push_str(&format!("{} {} m\n", num_str(x), num_str(-y)));
                            }
                            PathSegment::LineTo((x, y)) => {
                                bump(x, y);
                                path_ops.push_str(&format!("{} {} l\n", num_str(x), num_str(-y)));
                            }
                            PathSegment::CurveTo((cx1, cy1), (cx2, cy2), (cx3, cy3)) => {
                                bump(cx1, cy1);
                                bump(cx2, cy2);
                                bump(cx3, cy3);
                                path_ops.push_str(&format!(
                                    "{} {} {} {} {} {} c\n",
                                    num_str(cx1),
                                    num_str(-cy1),
                                    num_str(cx2),
                                    num_str(-cy2),
                                    num_str(cx3),
                                    num_str(-cy3)
                                ));
                            }
                            PathSegment::ClosePath => path_ops.push_str("h\n"),
                        }
                    }
                    let advance = (k..k2).map(|i| infos[i].geometry().width() as f64).sum::<f64>()
                        / pango::SCALE as f64;
                    // Glyph space is y-up; Pango's y grows down.
                    let (g_min_x, g_min_y, g_max_x, g_max_y) = if min_x.is_finite() {
                        (min_x, -max_y, max_x, -min_y)
                    } else {
                        (0.0, 0.0, 0.0, 0.0)
                    };
                    let mut shape_key = String::new();
                    for i in k..k2 {
                        let g = infos[i];
                        shape_key.push_str(&format!(
                            "{}:{}:{}:{};",
                            g.glyph(),
                            g.geometry().width(),
                            g.geometry().x_offset(),
                            g.geometry().y_offset()
                        ));
                    }
                    let key = format!("{}|{}|{}", font_ptr as usize, shape_key, cluster_text);
                    let glyph = match self.seen.get(&key) {
                        Some(i) => *i,
                        None => {
                            if self.glyphs.len() >= 254 {
                                return Err("page number: too many glyphs".into());
                            }
                            let proc = if path_ops.is_empty() {
                                format!("{} 0 d0\n", num_str(advance))
                            } else {
                                format!("{} 0 d0\n{}f\n", num_str(advance), path_ops)
                            };
                            let idx = self.glyphs.len();
                            self.glyphs.push(FooterGlyph {
                                width: advance,
                                bbox: [g_min_x, g_min_y, g_max_x, g_max_y],
                                proc,
                                text: cluster_text.to_string(),
                            });
                            self.seen.insert(key, idx);
                            idx
                        }
                    };
                    codes.push((glyph + 1) as u8);
                    if min_x.is_finite() {
                        let box_now = [g_min_x + pen_x, g_min_y, g_max_x + pen_x, g_max_y];
                        label_box = Some(match label_box {
                            Some(b) => [
                                b[0].min(box_now[0]),
                                b[1].min(box_now[1]),
                                b[2].max(box_now[2]),
                                b[3].max(box_now[3]),
                            ],
                            None => box_now,
                        });
                    }
                    pen_x += advance;
                    k = k2;
                }
            }
        }
        Ok(ShapedFooter { codes, bbox: label_box.unwrap_or([0.0, 0.0, 0.0, 0.0]) })
    }
}

#[cfg(target_os = "linux")]
fn shape_footers(labels: &[String]) -> Result<(Vec<FooterGlyph>, Vec<ShapedFooter>), String> {
    let mut shaper = FooterShaper::new();
    let mut shaped = Vec::with_capacity(labels.len());
    for label in labels {
        shaped.push(shaper.shape(label)?);
    }
    Ok((shaper.glyphs, shaped))
}

#[cfg(not(target_os = "linux"))]
fn shape_footers(_labels: &[String]) -> Result<(Vec<FooterGlyph>, Vec<ShapedFooter>), String> {
    Err("PDF page numbers are only available on Linux".into())
}

fn footer_text_ops(
    label: &ShapedFooter,
    font_pt: f64,
    media: [f64; 4],
    margin_mm: f64,
    font_res: &str,
) -> String {
    if label.codes.is_empty() {
        return String::new();
    }
    let [x0, y0, x1, _] = media;
    let scale = font_pt / 1000.0;
    let center_x = x0 + (x1 - x0) / 2.0;
    let margin_pt = margin_mm.max(0.0) * 72.0 / 25.4;
    // Chromium centers the footer line box, not the glyph ink: Arial ink
    // sits just below the middle of the bottom margin box.
    let center_y = y0 + (margin_pt * 0.5 - 1.5).max(9.0);
    let [bx0, by0, bx1, by1] = label.bbox;
    let tx = center_x - (bx0 + bx1) / 2.0 * scale;
    let ty = center_y - (by0 + by1) / 2.0 * scale;
    let mut hex = String::with_capacity(label.codes.len() * 2);
    for c in &label.codes {
        hex.push_str(&format!("{c:02X}"));
    }
    format!(
        "q 0.1725 0.1725 0.1725 rg\nBT /{font_res} {font_pt} Tf 1 0 0 1 {} {} Tm <{}> Tj ET\nQ\n",
        num_str(tx),
        num_str(ty),
        hex
    )
}

fn utf16_hex(text: &str) -> String {
    let mut out = String::new();
    for u in text.encode_utf16() {
        out.push_str(&format!("{u:04X}"));
    }
    out
}

fn to_unicode_cmap(glyphs: &[FooterGlyph]) -> String {
    let mut out = String::new();
    out.push_str("/CIDInit /ProcSet findresource begin\n12 dict begin\nbegincmap\n");
    out.push_str("/CIDSystemInfo << /Registry (Adobe) /Ordering (UCS) /Supplement 0 >> def\n");
    out.push_str("/CMapName /Adobe-Identity-UCS def\n/CMapType 2 def\n");
    out.push_str("1 begincodespacerange\n<00> <FF>\nendcodespacerange\n");
    for (ci, chunk) in glyphs.chunks(100).enumerate() {
        let base = ci * 100 + 1;
        out.push_str(&format!("{} beginbfchar\n", chunk.len()));
        for (j, g) in chunk.iter().enumerate() {
            let text = if g.text.is_empty() { "\u{FFFD}" } else { g.text.as_str() };
            out.push_str(&format!("<{:02X}> <{}>\n", base + j, utf16_hex(text)));
        }
        out.push_str("endbfchar\n");
    }
    out.push_str("endcmap\nCMapName currentdict /CMap defineresource pop\nend\nend\n");
    out
}

/// Add a centered page-number footer to every page as selectable text. The
/// footer is a Type 3 font whose glyphs are Pango outlines and whose ToUnicode
/// CMap restores the label characters, so readers can select and copy it.
/// `template` is the localized label (`{n}` current page, `{total}` page
/// count). Returns the updated PDF bytes. On failure the caller keeps the PDF
/// without numbers.
pub fn add_page_numbers(pdf: &[u8], template: &str, margin_mm: f64) -> Result<Vec<u8>, String> {
    const FOOTER_FONT_PT: f64 = 7.5;
    let doc = Doc::parse(pdf)?;
    let pages = doc.pages()?;
    let total = pages.len();
    if total == 0 {
        return Ok(pdf.to_vec());
    }
    let labels: Vec<String> = (0..total).map(|i| page_label(template, i + 1, total)).collect();
    let (glyphs, shaped) = shape_footers(&labels)?;
    if glyphs.is_empty() {
        return Ok(pdf.to_vec());
    }
    let mut next = doc.size.max(doc.offsets.keys().copied().max().unwrap_or(0) + 1);
    let mut streams: Vec<(u32, Vec<u8>)> = Vec::new();
    let mut dicts: Vec<(u32, Val)> = Vec::new();
    let mut page_updates: Vec<(u32, Val)> = Vec::new();

    let mut char_procs: Vec<(String, Val)> = Vec::new();
    for (i, g) in glyphs.iter().enumerate() {
        let num = next;
        next += 1;
        streams.push((num, g.proc.as_bytes().to_vec()));
        char_procs.push((format!("g{}", i + 1), Val::Ref(num, 0)));
    }
    let to_unicode_num = next;
    next += 1;
    streams.push((to_unicode_num, to_unicode_cmap(&glyphs).into_bytes()));
    let font_num = next;
    next += 1;
    let fb = glyphs.iter().fold([0.0f64, 0.0, 0.0, 0.0], |acc, g| {
        if acc == [0.0, 0.0, 0.0, 0.0] && acc[0] == 0.0 && acc[2] == 0.0 {
            g.bbox
        } else {
            [acc[0].min(g.bbox[0]), acc[1].min(g.bbox[1]), acc[2].max(g.bbox[2]), acc[3].max(g.bbox[3])]
        }
    });
    let widths: Vec<Val> = glyphs.iter().map(|g| Val::Num(g.width)).collect();
    let mut diffs = vec![Val::Num(1.0)];
    for i in 0..glyphs.len() {
        diffs.push(Val::Name(format!("g{}", i + 1)));
    }
    let font_dict = Val::Dict(vec![
        ("Type".into(), Val::Name("Font".into())),
        ("Subtype".into(), Val::Name("Type3".into())),
        ("Name".into(), Val::Name("OSPageNumber".into())),
        ("FontBBox".into(), Val::Arr(fb.iter().map(|v| Val::Num(*v)).collect())),
        (
            "FontMatrix".into(),
            Val::Arr(vec![
                Val::Num(0.001),
                Val::Num(0.0),
                Val::Num(0.0),
                Val::Num(0.001),
                Val::Num(0.0),
                Val::Num(0.0),
            ]),
        ),
        (
            "FontDescriptor".into(),
            Val::Dict(vec![
                ("Type".into(), Val::Name("FontDescriptor".into())),
                ("FontName".into(), Val::Name("OSPageNumber".into())),
                ("Flags".into(), Val::Num(32.0)),
                ("FontBBox".into(), Val::Arr(fb.iter().map(|v| Val::Num(*v)).collect())),
                ("ItalicAngle".into(), Val::Num(0.0)),
                ("Ascent".into(), Val::Num(905.0)),
                ("Descent".into(), Val::Num(-212.0)),
                ("CapHeight".into(), Val::Num(716.0)),
                ("StemV".into(), Val::Num(80.0)),
            ]),
        ),
        ("CharProcs".into(), Val::Dict(char_procs)),
        (
            "Encoding".into(),
            Val::Dict(vec![
                ("Type".into(), Val::Name("Encoding".into())),
                ("Differences".into(), Val::Arr(diffs)),
            ]),
        ),
        ("FirstChar".into(), Val::Num(1.0)),
        ("LastChar".into(), Val::Num(glyphs.len() as f64)),
        ("Widths".into(), Val::Arr(widths)),
        (
            "Resources".into(),
            Val::Dict(vec![("ProcSet".into(), Val::Arr(vec![Val::Name("PDF".into())]))]),
        ),
        ("ToUnicode".into(), Val::Ref(to_unicode_num, 0)),
    ]);
    dicts.push((font_num, font_dict));

    for (i, (pn, val)) in pages.iter().enumerate() {
        let media = doc
            .inherited(val, "MediaBox")?
            .as_ref()
            .and_then(parse_media_box)
            .unwrap_or([0.0, 0.0, 595.0, 842.0]);
        // Add our font to the page's font resources, keeping every existing
        // entry. If the page inherits Resources, copy the resolved dictionary
        // onto the page.
        let res_val = doc.inherited(val, "Resources")?.unwrap_or(Val::Dict(Vec::new()));
        let res_dict = doc.dict_of(&res_val)?;
        let mut res_entries = match res_dict {
            Val::Dict(d) => d,
            _ => Vec::new(),
        };
        let fonts_val = res_entries.iter().find(|(k, _)| k == "Font").map(|(_, v)| v.clone());
        let mut font_entries = match fonts_val {
            Some(v) => match doc.dict_of(&v)? {
                Val::Dict(d) => d,
                _ => Vec::new(),
            },
            None => Vec::new(),
        };
        let mut res_name = String::from("OSPagNum");
        let mut n = 1usize;
        while font_entries.iter().any(|(k, _)| *k == res_name) {
            res_name = format!("OSPagNum{n}");
            n += 1;
        }
        font_entries.push((res_name.clone(), Val::Ref(font_num, 0)));
        res_entries.retain(|(k, _)| k != "Font");
        res_entries.push(("Font".into(), Val::Dict(font_entries)));

        let ops = footer_text_ops(&shaped[i], FOOTER_FONT_PT, media, margin_mm, &res_name);
        if ops.is_empty() {
            continue;
        }
        let footer_num = next;
        next += 1;
        streams.push((footer_num, ops.into_bytes()));
        let Val::Dict(d) = val else { continue };
        let mut page_dict = d.clone();
        let orig = match dict_get(val, "Contents") {
            Some(Val::Ref(n, g)) => vec![Val::Ref(*n, *g)],
            Some(Val::Arr(a)) => a.clone(),
            _ => Vec::new(),
        };
        let mut refs = Vec::new();
        if !orig.is_empty() {
            // WebKit's page stream starts with a y-flip `cm` and relies on it
            // persisting; wrap the original streams in q/Q so the footer is
            // drawn in the default PDF user space, upright and at the bottom.
            let pre_num = next;
            next += 1;
            streams.push((pre_num, b"q\n".to_vec()));
            let post_num = next;
            next += 1;
            streams.push((post_num, b"Q\n".to_vec()));
            refs.push(Val::Ref(pre_num, 0));
            refs.extend(orig);
            refs.push(Val::Ref(post_num, 0));
        }
        refs.push(Val::Ref(footer_num, 0));
        page_dict.retain(|(k, _)| k != "Contents");
        page_dict.push(("Contents".into(), Val::Arr(refs)));
        page_dict.retain(|(k, _)| k != "Resources");
        page_dict.push(("Resources".into(), Val::Dict(res_entries)));
        page_updates.push((*pn, Val::Dict(page_dict)));
    }
    if page_updates.is_empty() {
        return Ok(pdf.to_vec());
    }
    let mut out = pdf.to_vec();
    if !out.ends_with(b"\n") {
        out.push(b'\n');
    }
    let mut written: Vec<(u32, usize)> = Vec::new();
    for (num, bytes) in &streams {
        let off = out.len();
        out.extend(format!("{num} 0 obj\n<< /Length {} >>\nstream\n", bytes.len()).bytes());
        out.extend(bytes);
        out.extend(b"\nendstream\nendobj\n");
        written.push((*num, off));
    }
    for (num, val) in &dicts {
        let off = out.len();
        out.extend(format!("{num} 0 obj\n{}\nendobj\n", serialize(val)).bytes());
        written.push((*num, off));
    }
    for (pn, val) in &page_updates {
        let off = out.len();
        out.extend(format!("{pn} 0 obj\n{}\nendobj\n", serialize(val)).bytes());
        written.push((*pn, off));
    }
    append_xref_and_trailer(&mut out, &doc, next, written);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn stream_obj(num: u32, _dict: &str, data: &[u8]) -> Vec<u8> {
        let mut z = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
        z.write_all(data).unwrap();
        let packed = z.finish().unwrap();
        let mut o = format!("{num} 0 obj\n<< /Filter /FlateDecode /Length {} >> stream\n", packed.len()).into_bytes();
        o.extend(packed);
        o.extend(b"\nendstream\nendobj\n");
        o
    }

    /// A one-page PDF shaped like WebKitGTK's output: a page object, an
    /// uncompressed page tree, and a Flate content stream.
    fn pdf_with(content: &str) -> Vec<u8> {
        let objs: Vec<(u32, Vec<u8>)> = vec![
            (1, b"1 0 obj\n<< /Type /Catalog /Pages 3 0 R >>\nendobj\n".to_vec()),
            (2, b"2 0 obj\n<< /Type /Page /Parent 3 0 R /MediaBox [0 0 600 800] /Contents 4 0 R >>\nendobj\n".to_vec()),
            (3, b"3 0 obj\n<< /Type /Pages /Kids [2 0 R] /Count 1 >>\nendobj\n".to_vec()),
            (4, stream_obj(4, "", content.as_bytes())),
            (5, b"5 0 obj\n<< /Producer (test) >>\nendobj\n".to_vec()),
        ];
        let mut out = b"%PDF-1.4\n".to_vec();
        let mut offs = Vec::new();
        for (_n, o) in &objs {
            offs.push(out.len());
            out.extend(o);
        }
        let xref = out.len();
        out.extend(format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).bytes());
        for off in &offs {
            out.extend(format!("{off:010} 00000 n \n").bytes());
        }
        out.extend(format!("trailer\n<< /Size {} /Root 1 0 R /Info 5 0 R >>\nstartxref\n{xref}\n%%EOF\n", objs.len() + 1).bytes());
        out
    }

    #[test]
    fn box_colour_index_roundtrips() {
        assert_eq!(mark_index([0.003921569, 0.0, 0.0]), Some(0));
        assert_eq!(mark_index([1.0 / 255.0, 2.0 / 255.0, 3.0 / 255.0]), Some(2 * 256 + 3));
        assert_eq!(mark_index([0.5, 0.0, 0.0]), None);
    }

    #[test]
    fn finds_marked_boxes_through_transforms_and_clips() {
        // y-flip like WebKit, the content clip, then a mark rect
        let content = b"1 0 0 -1 0 800 cm 0 0 600 700 re W* n q .5 0 0 .5 10 20 cm 1 1 1 rg 0 0 600 800 re f Q \
            q .003921569 0 0 rg 20 40 100 10 re f Q";
        let found = find_marks(content);
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0].0, 0);
        // cm: scale .5 then translate (10,20), then y-flip: y 40..50 -> 800-50..800-40 = 750..760, * .5 = 375..380 + 20
        let r = found[0].1;
        assert!((r[0] - 20.0).abs() < 0.01, "{r:?}");
        assert!((r[2] - 120.0).abs() < 0.01, "{r:?}");
        assert!((r[1] - 750.0).abs() < 0.01, "{r:?}");
        assert!((r[3] - 760.0).abs() < 0.01, "{r:?}");
    }

    fn annots(pdf: &[u8]) -> String {
        String::from_utf8_lossy(pdf).into_owned()
    }

    #[test]
    fn adds_uri_annotation_and_keeps_page_content() {
        let original = pdf_with("0.003921569 0 0 rg 50 100 100 20 re f");
        let marks = [Mark { uri: Some("https://example.com/a".into()), to: None }];
        let out = add(&original, &marks).unwrap();
        let s = annots(&out);
        assert!(out.starts_with(&original), "original bytes stay a prefix");
        assert!(s.contains("/Subtype /Link"), "{s}");
        assert!(s.contains("/A <</S /URI /Type /Action /URI (https://example.com/a)>>"), "{s}");
        assert!(s.contains("/Rect [50 100 150 120]"), "{s}");
        assert!(s.contains("/Annots ["), "{s}");
        assert!(s.contains("/Prev "), "incremental update keeps the previous xref");
        // the page object is redefined with Annots; the content stream is untouched
        assert!(s.contains("2 0 obj\n<</Type /Page /Parent 3 0 R /MediaBox [0 0 600 800] /Contents 4 0 R /Annots ["), "{s}");
        assert!(s.contains("<< /Size 7 /Root 1 0 R /Prev "), "{s}");
        // generated PDF still parses
        let doc = Doc::parse(&out).unwrap();
        assert_eq!(doc.pages().unwrap().len(), 1);
    }

    #[test]
    fn internal_link_jumps_to_the_target_page_and_place() {
        let original = pdf_with("0.003921569 0 0 rg 10 20 30 10 re f 0.003921569 0 0.003921569 rg 40 50 10 10 re f");
        let marks = [
            Mark { uri: None, to: Some(1) },
            Mark { uri: None, to: None },
        ];
        let out = add(&original, &marks).unwrap();
        let s = annots(&out);
        assert!(s.contains("/Dest [2 0 R /XYZ 40 60 null]"), "{s}");
        assert!(s.contains("/Rect [10 20 40 30]"), "{s}");
        assert!(!s.contains("/URI"), "{s}");
        let doc = Doc::parse(&out).unwrap();
        assert_eq!(doc.pages().unwrap().len(), 1);
    }

    #[test]
    fn non_web_uri_marks_get_no_uri_action() {
        let original = pdf_with("0.003921569 0 0 rg 50 100 100 20 re f");
        for bad in ["javascript:app.alert(1)", "file:///etc/passwd", "smb://attacker/share", "other.md"] {
            let marks = [Mark { uri: Some(bad.into()), to: None }];
            let out = add(&original, &marks).unwrap();
            assert_eq!(out, original, "{bad}: no annotation, no rewrite");
            assert!(!annots(&out).contains("/URI"), "{bad}");
        }
        let marks = [Mark { uri: Some("mailto:a@b.example".into()), to: None }];
        assert!(annots(&add(&original, &marks).unwrap()).contains("/URI (mailto:a@b.example)"));
    }

    #[test]
    fn marks_absent_or_unmatched_leave_the_pdf_unchanged() {
        let original = pdf_with("0 0 0 rg 0 0 10 10 re f");
        let marks = [Mark { uri: Some("https://x.example".into()), to: None }];
        assert_eq!(add(&original, &marks).unwrap(), original, "no box, no annotation, no rewrite");
        assert_eq!(add(&original, &[]).unwrap(), original);
    }

    #[test]
    fn page_label_fills_page_and_total() {
        assert_eq!(page_label("Pagina {n} di {total}", 2, 4), "Pagina 2 di 4");
        assert_eq!(page_label("{n}/{total}", 1, 1), "1/1");
    }

    #[cfg(target_os = "linux")] // PDF page numbers are Linux-only by design: shape_footers errs elsewhere
    #[test]
    fn page_numbers_append_selectable_footer_and_keep_content() {
        let original = pdf_with("0 0 0 rg 0 0 10 10 re f");
        let out = add_page_numbers(&original, "Page {n} of {total}", 10.0).unwrap();
        assert!(out.starts_with(&original), "original bytes stay a prefix");
        let s = annots(&out);
        assert!(s.contains("/Subtype /Type3"), "page numbers use a Type 3 font: {s}");
        assert!(s.contains("/ToUnicode"), "the font has a ToUnicode CMap: {s}");
        assert!(s.contains("/Subtype /Type3"), "{s}");
        assert!(s.contains("/OSPagNum"), "the page resources expose the font: {s}");
        assert!(s.contains("/Ascent 905") && s.contains("/Descent -212"), "font metrics match Arial: {s}");
        assert!(s.contains("/Prev "), "incremental update keeps the previous xref");
        let doc = Doc::parse(&out).unwrap();
        let pages = doc.pages().unwrap();
        assert_eq!(pages.len(), 1);
        let contents = dict_get(&pages[0].1, "Contents").unwrap();
        let refs = as_array(contents).unwrap();
        assert_eq!(refs.len(), 4, "q, original stream, Q, footer");
        let footer_num = as_ref(&refs[3]).unwrap().0;
        let footer = decode_stream(&doc.object(footer_num).unwrap()).unwrap();
        let footer = String::from_utf8_lossy(&footer);
        assert!(footer.contains("BT /OSPagNum 7.5 Tf") && footer.contains(" Tj ET"), "footer is real text: {footer}");
        assert!(footer.contains("0.1725 0.1725 0.1725 rg"), "footer colour matches the reference: {footer}");
        // ToUnicode maps used glyph codes back to the label text.
        let resources = doc.dict_of(dict_get(&pages[0].1, "Resources").unwrap()).unwrap();
        let fonts = doc.dict_of(dict_get(&resources, "Font").unwrap()).unwrap();
        let font_ref = dict_get(&fonts, "OSPagNum").unwrap();
        let font = doc.dict_of(font_ref).unwrap();
        let to_unicode = as_ref(dict_get(&font, "ToUnicode").unwrap()).unwrap().0;
        let cmap = String::from_utf8_lossy(&decode_stream(&doc.object(to_unicode).unwrap()).unwrap()).into_owned();
        assert!(cmap.contains("<0050>") && cmap.contains("<0061>") && cmap.contains("<0031>"), "characters map to Unicode: {cmap}");
        let hex_start = footer.find("<").unwrap() + 1;
        let hex_end = footer[hex_start..].find('>').unwrap() + hex_start;
        let codes = &footer[hex_start..hex_end];
        let mut rebuilt = String::new();
        for i in (0..codes.len()).step_by(2) {
            let code = &codes[i..i + 2];
            let tag = format!("<{code}> <");
            let pos = cmap.find(&tag).unwrap_or_else(|| panic!("code {code} not in cmap: {cmap}")) + tag.len();
            let end = cmap[pos..].find('>').unwrap() + pos;
            let hex = &cmap[pos..end];
            for j in (0..hex.len()).step_by(4) {
                rebuilt.push(char::from_u32(u32::from_str_radix(&hex[j..j + 4], 16).unwrap()).unwrap());
            }
        }
        assert_eq!(rebuilt, "Page 1 of 1", "codes map back to the label text");
        assert_eq!(add_page_numbers(&original, "Page {n} of {total}", 10.0).unwrap().len(), out.len(), "deterministic");
    }

    #[cfg(target_os = "linux")] // PDF page numbers are Linux-only by design: shape_footers errs elsewhere
    #[test]
    fn page_number_text_exists_for_other_scripts() {
        for label in ["Pagina 1 di 4", "Страница 1 из 4", "ページ 1 / 4", "الصفحة 1 من 4", "पृष्ठ 1 में से 4"] {
            let (glyphs, shaped) = shape_footers(&[label.to_string()]).unwrap();
            let ops = footer_text_ops(&shaped[0], 7.5, [0.0, 0.0, 595.0, 842.0], 10.0, "OSPagNum");
            assert!(!glyphs.is_empty(), "{label}: no glyphs");
            assert!(ops.contains("BT /OSPagNum 7.5 Tf") && ops.contains(" Tj ET\n"), "{label}: {ops}");
            let cmap = to_unicode_cmap(&glyphs);
            assert!(cmap.contains("beginbfchar"), "{label}: {cmap}");
        }
    }

    #[cfg(target_os = "linux")] // PDF page numbers are Linux-only by design: shape_footers errs elsewhere
    #[test]
    fn rtl_page_number_footer_has_no_isolation_marks() {
        let iso = |s: &str| s.chars().any(|c| matches!(c, '\u{2066}'..='\u{2069}'));
        assert_eq!(page_label("\u{2068}{n}\u{2069} / \u{2066}{total}\u{2069}\u{2067}", 2, 4), "2 / 4");
        for lang in ["ar", "fa", "he", "ur"] {
            // the template exactly as export_pdf_core builds it
            let template = crate::i18n::tr(lang, "pdf-export-page-number", &[("n", "{n}"), ("count", "{total}")]);
            assert!(template.contains("{n}") && template.contains("{total}"), "{lang}: {template:?}");
            assert!(iso(&template), "{lang}: Fluent isolates placeables in RTL locales, so the strip is exercised: {template:?}");
            let labels: Vec<String> = (1..=3).map(|n| page_label(&template, n, 3)).collect();
            for l in &labels {
                assert!(!iso(l), "{lang}: isolation mark in footer label {l:?}");
                assert!(l.contains('3'), "{lang}: {l:?}");
            }
            let (glyphs, _) = shape_footers(&labels).unwrap();
            let cmap = to_unicode_cmap(&glyphs);
            // every UTF-16 unit the CMap maps to, chunked on unit boundaries
            let units: Vec<&str> = cmap
                .lines()
                .filter_map(|l| l.strip_prefix('<').and_then(|r| r.split_once("> <")).map(|(_, h)| h.trim_end_matches('>')))
                .flat_map(|h| (0..h.len()).step_by(4).map(move |i| &h[i..(i + 4).min(h.len())]))
                .collect();
            assert!(!units.is_empty(), "{lang}: {cmap}");
            for mark in ["2066", "2067", "2068", "2069"] {
                assert!(!units.contains(&mark), "{lang}: U+{mark} in the ToUnicode CMap: {cmap}");
            }
            assert!(glyphs.iter().all(|g| !iso(&g.text)), "{lang}");
        }
    }
}
