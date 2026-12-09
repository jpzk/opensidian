// opensidian-icongen SRC OUTDIR: writes icon-192.png, icon-512.png and
// icon-maskable-512.png (artwork at 80% on an opaque background, so it stays
// inside the maskable safe zone) by area-averaging SRC in premultiplied alpha.
use std::fs::File;
use std::io::{BufReader, BufWriter};

const BG: [u8; 3] = [0x1c, 0x1c, 0x1c];

struct Img { w: usize, h: usize, px: Vec<[f32; 4]> } // premultiplied rgba 0..1

fn load(path: &str) -> Img {
    let mut d = png::Decoder::new(BufReader::new(File::open(path).expect("open src")));
    d.set_transformations(png::Transformations::normalize_to_color8());
    let mut r = d.read_info().expect("png header");
    let (ct, _) = r.output_color_type();
    let (w, h) = (r.info().width as usize, r.info().height as usize);
    let n = ct.samples();
    let mut buf = vec![0u8; w * h * n];
    r.next_frame(&mut buf).expect("png frame");
    let px = buf.chunks(n).map(|c| {
        let (rgb, a) = match n {
            1 => ([c[0]; 3], 255),
            2 => ([c[0]; 3], c[1]),
            3 => ([c[0], c[1], c[2]], 255),
            _ => ([c[0], c[1], c[2]], c[3]),
        };
        let a = a as f32 / 255.0;
        [rgb[0] as f32 / 255.0 * a, rgb[1] as f32 / 255.0 * a, rgb[2] as f32 / 255.0 * a, a]
    }).collect();
    Img { w, h, px }
}

// Area average: each destination pixel covers an exact rectangle of the source,
// partially covered source pixels count by their covered fraction.
fn resize(s: &Img, dw: usize, dh: usize) -> Img {
    let (sx, sy) = (s.w as f64 / dw as f64, s.h as f64 / dh as f64);
    let mut px = Vec::with_capacity(dw * dh);
    for y in 0..dh {
        let (y0, y1) = (y as f64 * sy, (y + 1) as f64 * sy);
        for x in 0..dw {
            let (x0, x1) = (x as f64 * sx, (x + 1) as f64 * sx);
            let mut acc = [0f64; 4];
            let mut wsum = 0f64;
            for j in y0.floor() as usize..(y1.ceil() as usize).min(s.h) {
                let wy = (y1.min(j as f64 + 1.0) - y0.max(j as f64)).max(0.0);
                for i in x0.floor() as usize..(x1.ceil() as usize).min(s.w) {
                    let wx = (x1.min(i as f64 + 1.0) - x0.max(i as f64)).max(0.0);
                    let wgt = wx * wy;
                    let p = s.px[j * s.w + i];
                    for k in 0..4 { acc[k] += p[k] as f64 * wgt; }
                    wsum += wgt;
                }
            }
            px.push([0, 1, 2, 3].map(|k| (acc[k] / wsum) as f32));
        }
    }
    Img { w: dw, h: dh, px }
}

fn save(img: &Img, path: &str, bg: Option<[u8; 3]>) {
    let mut out = Vec::with_capacity(img.w * img.h * 4);
    for p in &img.px {
        let a = p[3];
        let c = |k: usize| -> u8 {
            let v = match bg { Some(b) => p[k] + b[k] as f32 / 255.0 * (1.0 - a), None if a > 0.0 => p[k] / a, None => 0.0 };
            (v.clamp(0.0, 1.0) * 255.0).round() as u8
        };
        out.extend_from_slice(&[c(0), c(1), c(2), if bg.is_some() { 255 } else { (a.clamp(0.0, 1.0) * 255.0).round() as u8 }]);
    }
    let mut e = png::Encoder::new(BufWriter::new(File::create(path).expect("create out")), img.w as u32, img.h as u32);
    e.set_color(png::ColorType::Rgba);
    e.set_depth(png::BitDepth::Eight);
    e.write_header().expect("png header").write_image_data(&out).expect("png data");
}

fn main() {
    let a: Vec<String> = std::env::args().collect();
    assert!(a.len() == 3, "usage: opensidian-icongen SRC OUTDIR");
    let src = load(&a[1]);
    let o = &a[2];
    save(&resize(&src, 192, 192), &format!("{o}/icon-192.png"), None);
    save(&resize(&src, 512, 512), &format!("{o}/icon-512.png"), None);
    // maskable: artwork scaled to 410 px (80% of 512) centred on BG
    let inner = resize(&src, 410, 410);
    let off = (512 - 410) / 2;
    let mut m = Img { w: 512, h: 512, px: vec![[0.0; 4]; 512 * 512] };
    for y in 0..410 { for x in 0..410 { m.px[(y + off) * 512 + x + off] = inner.px[y * 410 + x]; } }
    save(&m, &format!("{o}/icon-maskable-512.png"), Some(BG));
    println!("wrote {o}/icon-192.png icon-512.png icon-maskable-512.png");
}
