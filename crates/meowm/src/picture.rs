//! Pictures drawn into memory at a monitor's scale (the OSD, labels, the
//! frozen screen, close-animation snapshots) and shown at a logical size.

use smithay::{
    backend::{
        allocator::Fourcc,
        renderer::{
            ImportMem,
            element::{
                Kind,
                memory::{MemoryRenderBuffer, MemoryRenderBufferRenderElement},
            },
        },
    },
    utils::{Logical, Physical, Point, Rectangle, Size, Transform},
};

/// A buffer of physical pixels and its size.
pub struct Picture {
    buffer: MemoryRenderBuffer,
    px: Size<i32, Physical>,
}

impl Picture {
    pub fn new(pixels: &[u8], format: Fourcc, px: impl Into<Size<i32, Physical>>) -> Self {
        let px = px.into();
        Self {
            buffer: MemoryRenderBuffer::from_slice(
                pixels,
                format,
                (px.w, px.h),
                1,
                Transform::Normal,
                None,
            ),
            px,
        }
    }

    /// The whole picture, stretched over `size`.
    ///
    /// The source rectangle must be given: without it Smithay takes `size`
    /// (logical) as the part of the buffer (pixels) to show, which on a
    /// scaled monitor is only its top-left corner, blown up.
    pub fn element<R>(
        &self,
        renderer: &mut R,
        location: Point<f64, Physical>,
        alpha: Option<f32>,
        size: Size<i32, Logical>,
        kind: Kind,
    ) -> Result<MemoryRenderBufferRenderElement<R>, R::Error>
    where
        R: ImportMem,
        R::TextureId: Send + Clone + 'static,
    {
        MemoryRenderBufferRenderElement::from_buffer(
            renderer,
            location,
            &self.buffer,
            alpha,
            Some(whole(self.px)),
            Some(size),
            kind,
        )
    }
}

/// All of a `px`-sized buffer made at scale 1, as a source rectangle.
pub fn whole(px: Size<i32, Physical>) -> Rectangle<f64, Logical> {
    Rectangle::from_size((f64::from(px.w), f64::from(px.h)).into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_source_is_the_whole_buffer() {
        // A 1920×1200 panel at 1.25 is 1536×960 logical; the source must
        // still be every pixel.
        let r = whole((1920, 1200).into());
        assert_eq!(r.size, (1920.0, 1200.0).into());
        assert_eq!(r.loc, (0.0, 0.0).into());
    }
}
