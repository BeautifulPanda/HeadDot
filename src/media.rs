//! Чтение картинки прицела: кадры GIF своим декодером (GDI+ делает это в разы медленнее),
//! остальные форматы средствами Windows. Всё сразу уменьшается до нужного размера.

use std::io::BufReader;
use std::ptr::null_mut;
use windows_sys::Win32::Graphics::GdiPlus::*;

/// Больше этого на разобранные кадры не тратим: дальше они прореживаются.
const MAX_BYTES: usize = 96 << 20;
/// Крупнее этого по стороне картинки не открываем.
const MAX_SIDE: usize = 4096;
const ARGB32: i32 = 0x0026200A;

/// Кадры в формате ARGB без предумножения и их длительность в миллисекундах.
pub struct Source {
    pub w: usize,
    pub h: usize,
    pub frames: Vec<(Vec<u32>, u32)>,
}

/// До какой стороны уменьшать исходник для прицела размером `size`. Ступенями,
/// чтобы движение ползунка не заставляло читать файл заново.
pub fn side_cap(size: i32) -> usize {
    match size {
        ..=100 => 220,
        101..=200 => 440,
        _ => 640,
    }
}

/// Складывает кадры, прореживая их, если не помещаются в память.
struct Collector {
    frames: Vec<(Vec<u32>, u32)>,
    step: usize,
    seen: usize,
    limit: usize,
}

impl Collector {
    fn new(limit: usize) -> Self {
        Collector { frames: Vec::new(), step: 1, seen: 0, limit }
    }

    /// `pixels` вызывается только для кадров, которые остаются.
    fn push(&mut self, ms: u32, pixels: impl FnOnce() -> Vec<u32>) {
        match self.frames.last_mut() {
            Some(last) if self.seen % self.step != 0 => last.1 += ms,
            _ => self.frames.push((pixels(), ms)),
        }
        self.seen += 1;
        let bytes = self.frames.first().map_or(0, |f| f.0.len() * 4) * self.frames.len();
        if bytes > self.limit && self.frames.len() > 1 {
            let mut thinned: Vec<(Vec<u32>, u32)> = Vec::with_capacity(self.frames.len() / 2 + 1);
            for (i, frame) in self.frames.drain(..).enumerate() {
                match thinned.last_mut() {
                    Some(last) if i % 2 == 1 => last.1 += frame.1,
                    _ => thinned.push(frame),
                }
            }
            self.frames = thinned;
            self.step *= 2;
        }
    }
}

/// Уменьшает в `k` раз усреднением. Прозрачные пиксели цвет не подмешивают.
pub fn downscale(src: &[u32], w: usize, h: usize, k: usize) -> (Vec<u32>, usize, usize) {
    let (dw, dh) = ((w / k).max(1), (h / k).max(1));
    let mut out = Vec::with_capacity(dw * dh);
    for y in 0..dh {
        for x in 0..dw {
            let (mut a, mut r, mut g, mut b, mut n) = (0u32, 0u32, 0u32, 0u32, 0u32);
            for row in y * k..(y * k + k).min(h) {
                for &v in &src[row * w + x * k..row * w + (x * k + k).min(w)] {
                    let va = v >> 24;
                    a += va;
                    r += (v >> 16 & 0xFF) * va;
                    g += (v >> 8 & 0xFF) * va;
                    b += (v & 0xFF) * va;
                    n += 1;
                }
            }
            out.push(if a == 0 {
                0
            } else {
                (a / n) << 24 | (r / a) << 16 | (g / a) << 8 | b / a
            });
        }
    }
    (out, dw, dh)
}

pub unsafe fn load(path: &str, cap: usize) -> Option<Source> {
    let mut magic = [0u8; 4];
    std::io::Read::read_exact(&mut std::fs::File::open(path).ok()?, &mut magic).ok()?;
    if &magic == b"GIF8" {
        load_gif(path, cap)
    } else {
        load_still(path, cap)
    }
}

fn load_gif(path: &str, cap: usize) -> Option<Source> {
    let mut options = gif::DecodeOptions::new();
    options.set_color_output(gif::ColorOutput::RGBA);
    let mut decoder = options.read_info(BufReader::new(std::fs::File::open(path).ok()?)).ok()?;
    let (w, h) = (decoder.width() as usize, decoder.height() as usize);
    if w == 0 || h == 0 || w > MAX_SIDE || h > MAX_SIDE {
        return None;
    }
    let k = w.max(h).div_ceil(cap).max(1);
    let mut canvas = vec![0u32; w * h];
    let mut out = Collector::new(MAX_BYTES);
    // Оборванный файл показываем до того места, где он читается.
    while let std::result::Result::Ok(Some(frame)) = decoder.read_next_frame() {
        let (left, top) = (frame.left as usize, frame.top as usize);
        let (fw, fh) = (frame.width as usize, frame.height as usize);
        let width = fw.min(w.saturating_sub(left));
        let height = fh.min(h.saturating_sub(top));
        let previous = (frame.dispose == gif::DisposalMethod::Previous).then(|| canvas.clone());
        for y in 0..height {
            let src = &frame.buffer[y * fw * 4..(y * fw + width) * 4];
            let dst = &mut canvas[(top + y) * w + left..(top + y) * w + left + width];
            for (d, p) in dst.iter_mut().zip(src.chunks_exact(4)) {
                if p[3] != 0 {
                    *d = u32::from_be_bytes([p[3], p[0], p[1], p[2]]);
                }
            }
        }
        // Как в браузерах: слишком маленькая задержка означает 100 мс.
        let ms = if frame.delay < 2 { 100 } else { (frame.delay as u32 * 10).min(10_000) };
        out.push(ms, || downscale(&canvas, w, h, k).0);
        match frame.dispose {
            gif::DisposalMethod::Background => {
                for y in 0..height {
                    let start = (top + y) * w + left;
                    canvas[start..start + width].fill(0);
                }
            }
            gif::DisposalMethod::Previous => canvas = previous.unwrap_or_default(),
            _ => {}
        }
    }
    (!out.frames.is_empty()).then(|| Source {
        w: (w / k).max(1),
        h: (h / k).max(1),
        frames: out.frames,
    })
}

unsafe fn load_still(path: &str, cap: usize) -> Option<Source> {
    let wide: Vec<u16> = path.encode_utf16().chain([0]).collect();
    let mut img = null_mut();
    if GdipLoadImageFromFile(wide.as_ptr(), &mut img) != Ok {
        return None;
    }
    let (mut w, mut h) = (0u32, 0u32);
    GdipGetImageWidth(img, &mut w);
    GdipGetImageHeight(img, &mut h);
    let (w, h) = (w as usize, h as usize);
    let mut source = None;
    if w > 0 && h > 0 && w <= MAX_SIDE && h <= MAX_SIDE {
        let rect = Rect { X: 0, Y: 0, Width: w as i32, Height: h as i32 };
        let mut data: BitmapData = std::mem::zeroed();
        if GdipBitmapLockBits(img.cast(), &rect, ImageLockModeRead as u32, ARGB32, &mut data) == Ok {
            let mut pixels = Vec::with_capacity(w * h);
            for y in 0..h as isize {
                let row = data.Scan0.cast::<u8>().offset(y * data.Stride as isize).cast::<u32>();
                pixels.extend_from_slice(std::slice::from_raw_parts(row, w));
            }
            GdipBitmapUnlockBits(img.cast(), &mut data);
            let (small, sw, sh) = downscale(&pixels, w, h, w.max(h).div_ceil(cap).max(1));
            source = Some(Source { w: sw, h: sh, frames: vec![(small, 0)] });
        }
    }
    GdipDisposeImage(img);
    source
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn downscale_averages_and_ignores_transparent() {
        let src = [0xFFFF0000, 0x00FFFFFF, 0xFF0000FF, 0xFF0000FF];
        assert_eq!(downscale(&src, 2, 2, 2), (vec![0xBF5500AA], 1, 1));
        assert_eq!(downscale(&src, 2, 2, 1).0, vec![0xFFFF0000, 0, 0xFF0000FF, 0xFF0000FF]);
    }

    #[test]
    fn thinning_keeps_total_duration() {
        let mut c = Collector::new(4 * 4);
        for i in 0..20 {
            c.push(10, || vec![i]);
        }
        assert!(c.frames.len() <= 4);
        assert_eq!(c.frames.iter().map(|f| f.1).sum::<u32>(), 200);
        assert_eq!(c.frames[0].0, vec![0]);
    }

    #[test]
    fn reads_gif_frames() {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), r"\testdata\two.gif");
        let s = unsafe { load(path, 640) }.unwrap();
        assert_eq!((s.w, s.h, s.frames.len()), (32, 32, 2));
        assert!(s.frames.iter().all(|f| f.1 == 200));
        assert_eq!((s.frames[0].0[0], s.frames[0].0[16 * 32 + 8]), (0xFFFFFFFF, 0xFFFF0000));
        assert_ne!(s.frames[0].0, s.frames[1].0);
    }
}
