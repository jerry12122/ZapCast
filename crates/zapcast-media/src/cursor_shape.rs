//! Portable cursor shape conversion and software compositing.
//! DXGI pointer bitmaps are converted here so the transforms can be unit-tested
//! on every OS.

use crate::VideoFrame;

/// DXGI monochrome pointer: AND mask stacked above XOR mask, 1 bit per pixel.
pub fn convert_monochrome(width: u32, height: u32, pitch: u32, data: &[u8]) -> Vec<u8> {
    let width = width as usize;
    let height = (height as usize) / 2;
    let pitch = pitch as usize;
    let mut pixels = vec![0u8; width * height * 4];
    if pitch == 0 || data.len() < pitch * height * 2 {
        return pixels;
    }
    for y in 0..height {
        for x in 0..width {
            let byte_idx = x / 8;
            let bit_idx = 7 - (x % 8);
            if byte_idx >= pitch {
                continue;
            }
            let and_bit = (data[y * pitch + byte_idx] >> bit_idx) & 1;
            let xor_bit = (data[(y + height) * pitch + byte_idx] >> bit_idx) & 1;
            let (b, g, r, a) = match (and_bit, xor_bit) {
                (0, 0) => (0, 0, 0, 255),
                (0, 1) => (255, 255, 255, 255),
                (1, 0) => (0, 0, 0, 0),
                (1, 1) => (255, 255, 255, 128),
                _ => unreachable!(),
            };
            let idx = (y * width + x) * 4;
            pixels[idx] = b;
            pixels[idx + 1] = g;
            pixels[idx + 2] = r;
            pixels[idx + 3] = a;
        }
    }
    pixels
}

/// DXGI masked-color pointer: alpha 0 keeps the color, otherwise the pixel is inverted.
pub fn convert_masked_color(width: u32, height: u32, pitch: u32, data: &[u8]) -> Vec<u8> {
    let width = width as usize;
    let height = height as usize;
    let pitch = pitch as usize;
    let mut pixels = vec![0u8; width * height * 4];
    for y in 0..height {
        for x in 0..width {
            let src_idx = y * pitch + x * 4;
            let dst_idx = (y * width + x) * 4;
            if src_idx + 3 >= data.len() {
                continue;
            }
            if data[src_idx + 3] != 0 {
                pixels[dst_idx] = !data[src_idx];
                pixels[dst_idx + 1] = !data[src_idx + 1];
                pixels[dst_idx + 2] = !data[src_idx + 2];
                pixels[dst_idx + 3] = 128;
            } else {
                pixels[dst_idx..dst_idx + 3].copy_from_slice(&data[src_idx..src_idx + 3]);
                pixels[dst_idx + 3] = 255;
            }
        }
    }
    pixels
}

/// Copy a DXGI color pointer, dropping any row padding.
pub fn copy_color(width: u32, height: u32, pitch: u32, data: &[u8]) -> Vec<u8> {
    let width = width as usize;
    let height = height as usize;
    let pitch = pitch as usize;
    let row = width * 4;
    let mut pixels = vec![0u8; row * height];
    for y in 0..height {
        let src = y * pitch;
        if src + row > data.len() {
            break;
        }
        pixels[y * row..(y + 1) * row].copy_from_slice(&data[src..src + row]);
    }
    pixels
}

/// Alpha-blend a BGRA cursor onto a BGRA frame. `(x, y)` is the hotspot position.
pub fn blend_cursor(frame: &mut VideoFrame, pixels: &[u8], shape_w: u32, shape_h: u32, hotspot_x: u32, hotspot_y: u32, x: i32, y: i32) {
    if shape_w == 0 || shape_h == 0 || pixels.len() < (shape_w * shape_h * 4) as usize {
        return;
    }
    let origin_x = x - hotspot_x as i32;
    let origin_y = y - hotspot_y as i32;
    for sy in 0..shape_h as i32 {
        let dy = origin_y + sy;
        if dy < 0 || dy >= frame.height as i32 {
            continue;
        }
        for sx in 0..shape_w as i32 {
            let dx = origin_x + sx;
            if dx < 0 || dx >= frame.width as i32 {
                continue;
            }
            let si = ((sy as u32 * shape_w + sx as u32) * 4) as usize;
            let di = dy as usize * frame.stride + dx as usize * 4;
            if di + 3 >= frame.data.len() {
                continue;
            }
            let a = pixels[si + 3] as u32;
            if a == 0 {
                continue;
            }
            if a == 255 {
                frame.data[di..di + 4].copy_from_slice(&pixels[si..si + 4]);
                frame.data[di + 3] = 255;
                continue;
            }
            for c in 0..3 {
                let src = pixels[si + c] as u32;
                let dst = frame.data[di + c] as u32;
                frame.data[di + c] = ((src * a + dst * (255 - a)) / 255) as u8;
            }
            frame.data[di + 3] = 255;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn monochrome_bits_become_bgra() {
        // 8x2 visible cursor. AND mask is stacked above XOR: both AND rows opaque,
        // first XOR row white, second XOR row black.
        let data = [0x00, 0x00, 0xFF, 0x00];
        let pixels = convert_monochrome(8, 4, 1, &data);
        assert_eq!(pixels.len(), 8 * 2 * 4);
        assert_eq!(&pixels[0..4], &[255, 255, 255, 255]);
        assert_eq!(&pixels[8 * 4..8 * 4 + 4], &[0, 0, 0, 255]);
    }

    #[test]
    fn masked_color_inverts_when_alpha_set() {
        let data = [10, 20, 30, 0, 1, 2, 3, 255];
        let pixels = convert_masked_color(2, 1, 8, &data);
        assert_eq!(&pixels[0..4], &[10, 20, 30, 255]);
        assert_eq!(&pixels[4..8], &[!1, !2, !3, 128]);
    }

    #[test]
    fn blend_places_hotspot_and_clips() {
        let mut frame = VideoFrame { width: 4, height: 4, stride: 16, data: vec![0; 64], pts_us: 0 };
        for px in frame.data.chunks_exact_mut(4) {
            px.copy_from_slice(&[10, 20, 30, 255]);
        }
        let cursor = [1, 2, 3, 255, 4, 5, 6, 255, 7, 8, 9, 255, 10, 11, 12, 255];
        blend_cursor(&mut frame, &cursor, 2, 2, 0, 0, 1, 1);
        let i = 1 * 16 + 1 * 4;
        assert_eq!(&frame.data[i..i + 4], &[1, 2, 3, 255]);
        blend_cursor(&mut frame, &cursor, 2, 2, 0, 0, -1, -1);
        assert_eq!(&frame.data[0..4], &[10, 11, 12, 255]);
    }
}
