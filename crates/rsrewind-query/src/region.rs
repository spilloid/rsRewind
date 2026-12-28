//! Pixel rectangles shared by image exports and stdio requests.

use crate::{QueryError, Result};
use rsrewind_core::BgraFrame;

/// A nonempty, top-left-origin rectangle in original image pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PixelRegion {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

impl PixelRegion {
    pub fn fits(self, width: u32, height: u32) -> bool {
        self.width > 0
            && self.height > 0
            && self
                .x
                .checked_add(self.width)
                .is_some_and(|right| right <= width)
            && self
                .y
                .checked_add(self.height)
                .is_some_and(|bottom| bottom <= height)
    }

    /// A packed RGBA buffer containing exactly the requested rectangle.
    pub fn rgba(self, frame: &BgraFrame) -> Result<Vec<u8>> {
        let error = || QueryError::Image("crop is outside the original image".into());
        if !self.fits(frame.width, frame.height) {
            return Err(error());
        }
        let stride = frame.stride as usize;
        let size = (self.width as usize)
            .checked_mul(self.height as usize)
            .and_then(|area| area.checked_mul(4))
            .ok_or_else(error)?;
        let x = (self.x as usize).checked_mul(4).ok_or_else(error)?;
        let end_x = x.checked_add(self.width as usize * 4).ok_or_else(error)?;
        if end_x > stride {
            return Err(error());
        }
        let mut pixels = Vec::with_capacity(size);
        for y in self.y..self.y + self.height {
            let offset = (y as usize).checked_mul(stride).ok_or_else(error)?;
            let start = offset.checked_add(x).ok_or_else(error)?;
            let end = offset.checked_add(end_x).ok_or_else(error)?;
            let row = frame.pixels.get(start..end).ok_or_else(error)?;
            for pixel in row.as_chunks::<4>().0 {
                pixels.extend_from_slice(&[pixel[2], pixel[1], pixel[0], pixel[3]]);
            }
        }
        Ok(pixels)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_crop_excludes_neighbors_and_padding() -> Result<()> {
        let frame = BgraFrame {
            width: 2,
            height: 2,
            stride: 12,
            pixels: (0..24).collect(),
        };
        let region = PixelRegion {
            x: 1,
            y: 0,
            width: 1,
            height: 2,
        };
        assert_eq!(region.rgba(&frame)?, [6, 5, 4, 7, 18, 17, 16, 19]);
        assert!(
            PixelRegion {
                x: u32::MAX,
                ..region
            }
            .rgba(&frame)
            .is_err()
        );
        assert!(PixelRegion { width: 0, ..region }.rgba(&frame).is_err());
        assert!(PixelRegion { y: 1, ..region }.rgba(&frame).is_err());
        Ok(())
    }
}
