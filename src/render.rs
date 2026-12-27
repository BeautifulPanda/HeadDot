//! Рисует пресет в 32-битную картинку с прозрачностью (через встроенный в Windows GDI+).

use crate::media::{self, downscale, Source};
use crate::model::*;
use std::ptr::null_mut;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::Graphics::GdiPlus::*;

/// Картинка всегда квадратная, центр прицела в точке (side / 2, side / 2).
pub struct Bitmap {
    pub dc: HDC,
    pub side: i32,
    dib: HBITMAP,
    old: HGDIOBJ,
    
    pub bits: *mut u32,
}

impl Drop for Bitmap {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.dc, self.old);
            DeleteObject(self.dib);
            DeleteDC(self.dc);
        }
    }
}

/// Готовые кадры прицела (PARGB) и сколько показывать каждый, мс.
pub struct Art {
    pub side: i32,
    pub frames: Vec<(Vec<u32>, u32)>,
}

const PARGB32: i32 = 0x000E200B;
const ARGB32: i32 = 0x0026200A;
const MAX_FRAMES: usize = 600;

/// Делает прозрачным однотонный фон, связанный с краями картинки. Цвет фона берётся из углов,
/// `tolerance` от 1 до 100 задаёт допустимое отличие. Такой же цвет внутри фигуры остаётся.
pub fn remove_background(pixels: &mut [u32], w: usize, h: usize, tolerance: i32) {
    if tolerance <= 0 || w == 0 || h == 0 || pixels.len() < w * h {
        return;
    }
    let limit = tolerance.min(100) as u32 * 255 / 100;
    let close = |a: u32, b: u32| {
        [0, 8, 16].iter().all(|&s| (a >> s & 0xFF).abs_diff(b >> s & 0xFF) <= limit)
    };
    let corners = [pixels[0], pixels[w - 1], pixels[(h - 1) * w], pixels[h * w - 1]];
    let Some(back) = corners
        .iter()
        .filter(|&&c| c >> 24 != 0)
        .max_by_key(|&&c| corners.iter().filter(|&&d| d >> 24 != 0 && close(c, d)).count())
        .copied()
    else {
        return;
    };
    let mut seen = vec![false; w * h];
    let mut queue: Vec<usize> = (0..w)
        .flat_map(|x| [x, (h - 1) * w + x])
        .chain((0..h).flat_map(|y| [y * w, y * w + w - 1]))
        .collect();
    while let Some(i) = queue.pop() {
        if seen[i] {
            continue;
        }
        seen[i] = true;
        if pixels[i] >> 24 != 0 && !close(pixels[i], back) {
            continue;
        }
        pixels[i] = 0;
        let (x, y) = (i % w, i / w);
        if x > 0 {
            queue.push(i - 1);
        }
        if x + 1 < w {
            queue.push(i + 1);
        }
        if y > 0 {
            queue.push(i - w);
        }
        if y + 1 < h {
            queue.push(i + w);
        }
    }
}

pub unsafe fn startup() {
    let mut token = 0;
    let mut input: GdiplusStartupInput = std::mem::zeroed();
    input.GdiplusVersion = 1;
    GdiplusStartup(&mut token, &input, null_mut());
}

/// Прямоугольники креста: (x, y, ширина, высота). Плечи симметричны относительно центра.
pub fn cross_rects(c: i32, len: i32, thick: i32, gap: i32, with_top: bool) -> Vec<[i32; 4]> {
    let a = c - thick / 2;
    let b = a + thick;
    let mut r = vec![
        [a - gap - len, a, len, thick],
        [b + gap, a, len, thick],
        [a, b + gap, thick, len],
    ];
    if with_top {
        r.push([a, a - gap - len, thick, len]);
    }
    r
}

pub fn dot_rect(c: i32, size: i32) -> [i32; 4] {
    [c - size / 2, c - size / 2, size, size]
}

fn half_side(p: &Preset) -> i32 {
    let n = &p.nums;
    let reach = match p.shape {
        SHAPE_DOT => n[DOT],
        SHAPE_CIRCLE => n[SIZE] + n[THICK],
        SHAPE_IMAGE => n[SIZE] / 2 + 1,
        _ => (n[SIZE] + n[GAP] + n[THICK]).max(n[DOT]),
    };
    reach + n[OUTLINE] + 2
}

unsafe fn fill(g: *mut GpGraphics, rgb: u32, r: [i32; 4], grow: i32, round: bool) {
    let mut brush = null_mut();
    GdipCreateSolidFill(0xFF000000 | rgb, &mut brush);
    let (x, y) = (r[0] - grow, r[1] - grow);
    let (w, h) = (r[2] + grow * 2, r[3] + grow * 2);
    // Мелкую точку сглаживание превращает в мутное пятно, поэтому до 3 px она квадратная.
    if round && r[2] > 3 {
        GdipFillEllipseI(g, brush.cast(), x, y, w, h);
    } else {
        GdipFillRectangleI(g, brush.cast(), x, y, w, h);
    }
    GdipDeleteBrush(brush.cast());
}

unsafe fn ring(g: *mut GpGraphics, rgb: u32, c: i32, radius: i32, width: i32) {
    let mut pen = null_mut();
    GdipCreatePen1(0xFF000000 | rgb, width as f32, UnitPixel, &mut pen);
    GdipDrawEllipseI(g, pen, c - radius, c - radius, radius * 2, radius * 2);
    GdipDeletePen(pen);
}

/// Кадр картинки: вписывает в `size`, при необходимости убирая фон.
unsafe fn draw_image(
    g: *mut GpGraphics,
    source: &Source,
    pixels: &[u32],
    c: i32,
    size: i32,
    tolerance: i32,
) {
    let max = source.w.max(source.h);
    let dw = ((source.w as f32 / max as f32 * size as f32).round() as i32).max(1);
    let dh = ((source.h as f32 / max as f32 * size as f32).round() as i32).max(1);
    // Оставляем двойной запас по размеру для сглаживания.
    let k = (max / (size as usize * 2).max(96)).max(1);
    let (mut small, w, h) = downscale(pixels, source.w, source.h, k);
    remove_background(&mut small, w, h, tolerance);
    let mut bitmap = null_mut();
    let data = small.as_mut_ptr().cast();
    if GdipCreateBitmapFromScan0(w as i32, h as i32, w as i32 * 4, ARGB32, data, &mut bitmap) != Ok {
        return;
    }
    GdipSetInterpolationMode(g, InterpolationModeHighQualityBicubic);
    GdipDrawImageRectI(g, bitmap.cast(), c - dw / 2, c - dh / 2, dw, dh);
    GdipDisposeImage(bitmap.cast());
}

unsafe fn canvas(side: i32) -> Option<Bitmap> {
    let mut bi: BITMAPINFO = std::mem::zeroed();
    bi.bmiHeader.biSize = size_of::<BITMAPINFOHEADER>() as u32;
    bi.bmiHeader.biWidth = side;
    bi.bmiHeader.biHeight = -side;
    bi.bmiHeader.biPlanes = 1;
    bi.bmiHeader.biBitCount = 32;
    let mut bits = null_mut();
    let dib = CreateDIBSection(null_mut(), &bi, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
    if dib.is_null() {
        return None;
    }
    let dc = CreateCompatibleDC(null_mut());
    let old = SelectObject(dc, dib);
    Some(Bitmap { dc, side, dib, old, bits: bits.cast() })
}

/// Очищает картинку и рисует прямо в память DIB: формат PARGB нужен для UpdateLayeredWindow.
unsafe fn paint(out: &Bitmap, f: impl FnOnce(*mut GpGraphics)) -> bool {
    let side = out.side;
    std::ptr::write_bytes(out.bits, 0, (side * side) as usize);
    let mut surface = null_mut();
    if GdipCreateBitmapFromScan0(side, side, side * 4, PARGB32, out.bits.cast(), &mut surface) != Ok {
        return false;
    }
    let mut g = null_mut();
    GdipGetImageGraphicsContext(surface.cast(), &mut g);
    GdipSetPixelOffsetMode(g, PixelOffsetModeHalf);
    f(g);
    GdipDeleteGraphics(g);
    GdipDisposeImage(surface.cast());
    true
}

/// Пустая картинка под кадры прицела.
pub unsafe fn blank(side: i32) -> Option<Bitmap> {
    canvas(side)
}

impl Bitmap {
    pub unsafe fn pixels(&self) -> &[u32] {
        std::slice::from_raw_parts(self.bits, (self.side * self.side) as usize)
    }

    pub unsafe fn copy_from(&self, pixels: &[u32]) {
        let n = pixels.len().min((self.side * self.side) as usize);
        std::ptr::copy_nonoverlapping(pixels.as_ptr(), self.bits, n);
    }
}

/// Все кадры прицела, суммарно не больше `budget` байт (но хотя бы один).
/// `source` это уже прочитанная картинка для формы «Картинка».
pub unsafe fn art(p: &Preset, source: Option<&Source>, budget: usize) -> Art {
    let c = half_side(p);
    let side = c * 2;
    let mut frames = Vec::new();
    if let Some(canvas) = canvas(side) {
        match source.filter(|_| p.shape == SHAPE_IMAGE) {
            Some(source) => {
                let fit = (budget / (side * side * 4) as usize).clamp(1, MAX_FRAMES);
                // Если кадры не помещаются, берём каждый step-й и складываем задержки.
                let step = source.frames.len().div_ceil(fit).max(1);
                for group in source.frames.chunks(step) {
                    let pixels = &group[0].0;
                    let (size, tolerance) = (p.nums[SIZE], p.nums[BG]);
                    if paint(&canvas, |g| draw_image(g, source, pixels, c, size, tolerance)) {
                        let ms = group.iter().map(|f| f.1).sum();
                        frames.push((canvas.pixels().to_vec(), ms));
                    }
                }
            }
            None => {
                if paint(&canvas, |g| draw(g, p, c)) {
                    frames.push((canvas.pixels().to_vec(), 0));
                }
            }
        }
    }
    Art { side, frames }
}

/// То же, но с чтением файла картинки.
pub unsafe fn load_art(p: &Preset, budget: usize) -> Art {
    let source = (p.shape == SHAPE_IMAGE)
        .then(|| media::load(&p.image, media::side_cap(p.nums[SIZE])))
        .flatten();
    art(p, source.as_ref(), budget)
}

/// Один кадр фигуры без файла.
#[cfg(test)]
pub unsafe fn render(p: &Preset) -> Option<Bitmap> {
    let c = half_side(p);
    let out = canvas(c * 2)?;
    paint(&out, |g| draw(g, p, c)).then_some(out)
}

unsafe fn draw(g: *mut GpGraphics, p: &Preset, c: i32) {
    let n = &p.nums;
    let (color, edge, o) = (p.color, p.outline_color, n[OUTLINE]);
    match p.shape {
        // Сюда попадаем, только если файл не открылся: точка, чтобы прицел не пропал молча.
        SHAPE_IMAGE => fill(g, color, dot_rect(c, 4), 0, false),
        SHAPE_CIRCLE => {
            GdipSetSmoothingMode(g, SmoothingModeAntiAlias);
            if o > 0 {
                ring(g, edge, c, n[SIZE], n[THICK] + o * 2);
            }
            ring(g, color, c, n[SIZE], n[THICK]);
        }
        SHAPE_DOT => {
            GdipSetSmoothingMode(g, SmoothingModeAntiAlias);
            let r = dot_rect(c, n[DOT]);
            if o > 0 {
                fill(g, edge, r, o, true);
            }
            fill(g, color, r, 0, true);
        }
        shape => {
            let rects = cross_rects(c, n[SIZE], n[THICK], n[GAP], shape != SHAPE_T);
            // Сначала вся обводка, потом вся заливка, чтобы обводка не резала плечи.
            if o > 0 {
                for r in &rects {
                    fill(g, edge, *r, o, false);
                }
            }
            let dot = dot_rect(c, n[DOT]);
            if shape == SHAPE_CROSS_DOT && o > 0 {
                fill(g, edge, dot, o, false);
            }
            for r in &rects {
                fill(g, color, *r, 0, false);
            }
            if shape == SHAPE_CROSS_DOT {
                fill(g, color, dot, 0, false);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cross_is_symmetric() {
        for thick in 1..6 {
            let r = cross_rects(50, 10, thick, 3, true);
            let center2 = 2 * (50 - thick / 2) + thick;
            assert_eq!(r[0][0] + (r[1][0] + r[1][2]), center2);
            assert_eq!(r[3][1] + (r[2][1] + r[2][3]), center2);
        }
    }

    #[test]
    fn background_is_removed_only_from_outside() {
        const W: u32 = 0xFFFFFFFF;
        const R: u32 = 0xFFFF0000;
        // Красное кольцо на белом: снаружи белое уходит, внутри остаётся.
        #[rustfmt::skip]
        let mut px = [
            W, W, W, W, W,
            W, R, R, R, W,
            W, R, W, R, W,
            W, R, R, R, W,
            W, W, W, W, 0xFFF8F8F8,
        ];
        let before = px;
        remove_background(&mut px, 5, 5, 0);
        assert_eq!(px, before);
        remove_background(&mut px, 5, 5, 10);
        assert_eq!((px[0], px[24], px[6], px[12]), (0, 0, R, W));
    }

    #[test]
    fn gif_gives_frames_without_background() {
        unsafe {
            startup();
            let mut p = Preset {
                shape: SHAPE_IMAGE,
                image: concat!(env!("CARGO_MANIFEST_DIR"), r"\testdata\two.gif").into(),
                ..Preset::default()
            };
            p.nums[SIZE] = 32;
            p.nums[BG] = 20;
            let got = load_art(&p, 1 << 20);
            assert_eq!(got.frames.len(), 2);
            assert!(got.frames.iter().all(|f| f.1 == 200));
            let first = &got.frames[0].0;
            assert!(first.contains(&0xFFFF0000));
            assert!(!first.contains(&0xFFFFFFFF), "белый фон должен пропасть");
            assert_ne!(*first, got.frames[1].0);
            // Без запаса памяти остаётся один кадр на всю длительность.
            let one = load_art(&p, 0);
            assert_eq!((one.frames.len(), one.frames[0].1), (1, 400));
        }
    }

    #[test]
    fn renders_pixels_in_every_shape() {
        unsafe {
            startup();
            for shape in 0..SHAPES.len() as u32 {
                let p = Preset { shape, ..Preset::default() };
                let b = render(&p).unwrap();
                let px = std::slice::from_raw_parts(b.bits, (b.side * b.side) as usize);
                assert!(px.iter().any(|&v| v == 0xFF00FF40), "форма {shape}");
                assert_eq!(px[0], 0, "угол должен быть прозрачным");
            }
        }
    }
}

