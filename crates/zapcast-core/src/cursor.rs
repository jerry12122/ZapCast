//! Cursor overlay channel (§12.3): position, visibility and shape travel beside
//! the video stream so the Viewer can composite the pointer locally.

use crate::layout::Rect;

/// Cursor shape with a content hash so unchanged shapes are not resent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CursorShape {
    /// FNV-1a of width, height, hotspot and pixels.
    pub shape_id: u64,
    pub width: u32,
    pub height: u32,
    pub hotspot_x: u32,
    pub hotspot_y: u32,
    /// BGRA pixels, row-major, `width * height * 4` bytes.
    /// Empty when this is a reference to a shape the peer already has.
    pub pixels: Vec<u8>,
}

/// Position and visibility in the captured source's pixel coordinates.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CursorPosition {
    pub x: i32,
    pub y: i32,
    pub visible: bool,
}

/// One cursor update on the overlay channel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CursorUpdate {
    pub pts_us: u64,
    pub position: CursorPosition,
    /// Present when the shape changed, or on the first packet of a session.
    pub shape: Option<CursorShape>,
}

impl CursorShape {
    pub fn compute_id(width: u32, height: u32, hotspot_x: u32, hotspot_y: u32, pixels: &[u8]) -> u64 {
        const FNV_OFFSET: u64 = 0xcbf29ce484222325;
        const FNV_PRIME: u64 = 0x100000001b3;
        let mut hash = FNV_OFFSET;
        for bytes in [width.to_le_bytes(), height.to_le_bytes(), hotspot_x.to_le_bytes(), hotspot_y.to_le_bytes()] {
            for b in bytes {
                hash ^= b as u64;
                hash = hash.wrapping_mul(FNV_PRIME);
            }
        }
        for &b in pixels {
            hash ^= b as u64;
            hash = hash.wrapping_mul(FNV_PRIME);
        }
        hash
    }

    pub fn new(width: u32, height: u32, hotspot_x: u32, hotspot_y: u32, pixels: Vec<u8>) -> Self {
        let shape_id = Self::compute_id(width, height, hotspot_x, hotspot_y, &pixels);
        Self { shape_id, width, height, hotspot_x, hotspot_y, pixels }
    }

    pub fn reference(shape_id: u64, width: u32, height: u32, hotspot_x: u32, hotspot_y: u32) -> Self {
        Self { shape_id, width, height, hotspot_x, hotspot_y, pixels: Vec::new() }
    }

    pub fn is_reference(&self) -> bool {
        self.pixels.is_empty() && self.width > 0 && self.height > 0
    }
}

impl CursorUpdate {
    /// Binary wire format:
    /// `u64 pts | i32 x | i32 y | u8 visible | u8 has_shape |`
    /// optional `u64 id | u32 w | u32 h | u32 hx | u32 hy | u32 pixels_len | pixels`.
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(32);
        out.extend_from_slice(&self.pts_us.to_le_bytes());
        out.extend_from_slice(&self.position.x.to_le_bytes());
        out.extend_from_slice(&self.position.y.to_le_bytes());
        out.push(self.position.visible as u8);
        if let Some(s) = &self.shape {
            out.push(1);
            out.extend_from_slice(&s.shape_id.to_le_bytes());
            out.extend_from_slice(&s.width.to_le_bytes());
            out.extend_from_slice(&s.height.to_le_bytes());
            out.extend_from_slice(&s.hotspot_x.to_le_bytes());
            out.extend_from_slice(&s.hotspot_y.to_le_bytes());
            out.extend_from_slice(&(s.pixels.len() as u32).to_le_bytes());
            out.extend_from_slice(&s.pixels);
        } else {
            out.push(0);
        }
        out
    }

    pub fn from_bytes(data: &[u8]) -> Option<Self> {
        if data.len() < 18 {
            return None;
        }
        let pts_us = u64::from_le_bytes(data[0..8].try_into().ok()?);
        let x = i32::from_le_bytes(data[8..12].try_into().ok()?);
        let y = i32::from_le_bytes(data[12..16].try_into().ok()?);
        let visible = data[16] != 0;
        let has_shape = data[17] != 0;
        let shape = if has_shape {
            if data.len() < 46 {
                return None;
            }
            let shape_id = u64::from_le_bytes(data[18..26].try_into().ok()?);
            let width = u32::from_le_bytes(data[26..30].try_into().ok()?);
            let height = u32::from_le_bytes(data[30..34].try_into().ok()?);
            let hotspot_x = u32::from_le_bytes(data[34..38].try_into().ok()?);
            let hotspot_y = u32::from_le_bytes(data[38..42].try_into().ok()?);
            let pixels_len = u32::from_le_bytes(data[42..46].try_into().ok()?) as usize;
            if data.len() < 46 + pixels_len {
                return None;
            }
            Some(CursorShape { shape_id, width, height, hotspot_x, hotspot_y, pixels: data[46..46 + pixels_len].to_vec() })
        } else {
            None
        };
        Some(CursorUpdate { pts_us, position: CursorPosition { x, y, visible }, shape })
    }
}

/// Map a source-pixel point through the letterbox rectangle used to draw the video.
pub fn map_cursor_to_display(src_x: i32, src_y: i32, src_width: u32, src_height: u32, display: &Rect) -> (f32, f32) {
    if src_width == 0 || src_height == 0 {
        return (display.x, display.y);
    }
    let scale_x = display.w / src_width as f32;
    let scale_y = display.h / src_height as f32;
    (display.x + src_x as f32 * scale_x, display.y + src_y as f32 * scale_y)
}

/// Destination rectangle for the cursor bitmap after letterboxing.
pub fn cursor_overlay_rect(
    cursor_x: i32,
    cursor_y: i32,
    hotspot_x: u32,
    hotspot_y: u32,
    shape_w: u32,
    shape_h: u32,
    src_width: u32,
    src_height: u32,
    display: &Rect,
) -> Rect {
    let (x, y) = map_cursor_to_display(cursor_x - hotspot_x as i32, cursor_y - hotspot_y as i32, src_width, src_height, display);
    let scale_x = if src_width == 0 { 1.0 } else { display.w / src_width as f32 };
    let scale_y = if src_height == 0 { 1.0 } else { display.h / src_height as f32 };
    Rect { x, y, w: shape_w as f32 * scale_x, h: shape_h as f32 * scale_y }
}

/// Convert BGRA cursor pixels to RGBA for egui.
pub fn bgra_to_rgba(pixels: &[u8]) -> Vec<u8> {
    let mut out = pixels.to_vec();
    for px in out.chunks_exact_mut(4) {
        px.swap(0, 2);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cursor_update_roundtrip() {
        let shape = CursorShape::new(32, 32, 0, 0, vec![0xAB; 32 * 32 * 4]);
        let update = CursorUpdate {
            pts_us: 123456789,
            position: CursorPosition { x: 100, y: 200, visible: true },
            shape: Some(shape.clone()),
        };
        let parsed = CursorUpdate::from_bytes(&update.to_bytes()).expect("parse");
        assert_eq!(parsed.pts_us, update.pts_us);
        assert_eq!(parsed.position, update.position);
        assert_eq!(parsed.shape.as_ref().unwrap().shape_id, shape.shape_id);
        assert_eq!(parsed.shape.as_ref().unwrap().pixels, shape.pixels);
    }

    #[test]
    fn cursor_update_no_shape_and_truncated() {
        let update = CursorUpdate {
            pts_us: 1000,
            position: CursorPosition { x: -10, y: 50, visible: false },
            shape: None,
        };
        let bytes = update.to_bytes();
        assert_eq!(bytes.len(), 18);
        let parsed = CursorUpdate::from_bytes(&bytes).expect("parse");
        assert_eq!(parsed.position.x, -10);
        assert!(!parsed.position.visible);
        assert!(parsed.shape.is_none());
        assert!(CursorUpdate::from_bytes(&bytes[..10]).is_none());
    }

    #[test]
    fn shape_id_hash_and_reference() {
        let id1 = CursorShape::compute_id(32, 32, 0, 0, &[1, 2, 3]);
        let id2 = CursorShape::compute_id(32, 32, 0, 0, &[1, 2, 3]);
        let id3 = CursorShape::compute_id(32, 32, 1, 0, &[1, 2, 3]);
        assert_eq!(id1, id2);
        assert_ne!(id1, id3);
        let shape = CursorShape::new(32, 32, 5, 5, vec![0; 32 * 32 * 4]);
        let reference = CursorShape::reference(shape.shape_id, 32, 32, 5, 5);
        assert!(!shape.is_reference());
        assert!(reference.is_reference());
        let parsed = CursorUpdate::from_bytes(
            &CursorUpdate {
                pts_us: 1,
                position: CursorPosition { x: 0, y: 0, visible: true },
                shape: Some(reference.clone()),
            }
            .to_bytes(),
        )
        .unwrap();
        assert!(parsed.shape.unwrap().is_reference());
    }

    #[test]
    fn map_cursor_coordinates_through_letterbox() {
        let display = crate::layout::Rect { x: 100.0, y: 50.0, w: 960.0, h: 540.0 };
        let (dx, dy) = map_cursor_to_display(1920, 1080, 1920, 1080, &display);
        assert!((dx - 1060.0).abs() < 0.01);
        assert!((dy - 590.0).abs() < 0.01);
        let (dx, dy) = map_cursor_to_display(0, 0, 1920, 1080, &display);
        assert!((dx - 100.0).abs() < 0.01);
        assert!((dy - 50.0).abs() < 0.01);
        let r = cursor_overlay_rect(100, 80, 2, 4, 32, 32, 1920, 1080, &display);
        assert!((r.x - (100.0 + (98.0 * 0.5))).abs() < 0.01);
        assert!((r.w - 16.0).abs() < 0.01);
    }
}
