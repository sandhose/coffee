//! Heap-backed framebuffers with `embedded-graphics` integration.
//!
//! # Coordinate systems
//!
//! The panel is natively **portrait**: 280 pixels wide (X, source direction)
//! by 480 tall (Y, gate direction). Every buffer here stores pixels in that
//! native layout, row-major, with X packed into bytes MSB-first.
//!
//! Drawing goes through a [`Rotation`], so you can address the panel in
//! landscape by using [`Rotation::Rotate90`], which gives a 480x280 drawing
//! surface. The rotation only affects future draws; it does not re-shuffle
//! bytes already in the buffer.
//!
//! # Allocation
//!
//! The full-screen buffers are 16.8 KiB and 32.8 KiB. Constructing them on the
//! stack would blow a typical embedded stack, so every frame type owns a boxed
//! buffer that is allocated and filled *on the heap* — `BwFrame::new()` never
//! materialises the buffer in a stack frame. Do **not** wrap these in another
//! `Box`; they are already indirect and cheap to move.

use alloc::boxed::Box;
use alloc::vec;

use embedded_graphics::pixelcolor::{BinaryColor, Gray2};
use embedded_graphics::prelude::*;

use crate::{BW_BUFFER_LEN, BW_LINE_BYTES, GRAY4_BUFFER_LEN, GRAY4_LINE_BYTES, HEIGHT, WIDTH};

/// Drawing rotation, in 90 degree increments clockwise.
///
/// [`Rotation::Rotate90`] turns the native 280x480 portrait panel into a
/// 480x280 landscape drawing surface, which is how this project uses it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum Rotation {
    /// No rotation: the drawing surface is the native 280x480 portrait panel.
    #[default]
    Rotate0,
    /// 90 degrees clockwise: a 480x280 landscape surface.
    Rotate90,
    /// 180 degrees: a 280x480 portrait surface, upside down.
    Rotate180,
    /// 270 degrees clockwise: a 480x280 landscape surface, upside down.
    Rotate270,
}

impl Rotation {
    /// The size of the drawing surface for a native buffer of `native_w` x
    /// `native_h` pixels.
    #[must_use]
    const fn surface(self, native_w: u32, native_h: u32) -> Size {
        match self {
            Self::Rotate0 | Self::Rotate180 => Size::new(native_w, native_h),
            Self::Rotate90 | Self::Rotate270 => Size::new(native_h, native_w),
        }
    }

    /// Map a logical drawing coordinate to a native buffer coordinate.
    ///
    /// Returns `None` when the point falls outside the buffer.
    #[must_use]
    const fn map(self, native_w: i32, native_h: i32, p: Point) -> Option<(usize, usize)> {
        let (x, y) = match self {
            Self::Rotate0 => (p.x, p.y),
            Self::Rotate90 => (native_w - 1 - p.y, p.x),
            Self::Rotate180 => (native_w - 1 - p.x, native_h - 1 - p.y),
            Self::Rotate270 => (p.y, native_h - 1 - p.x),
        };

        if x < 0 || x >= native_w || y < 0 || y >= native_h {
            None
        } else {
            #[allow(clippy::cast_sign_loss, reason = "bounds-checked non-negative above")]
            Some((x as usize, y as usize))
        }
    }
}

/// Allocate a `[u8; N]` directly on the heap, pre-filled with `fill`.
///
/// Goes through `Vec` so the array never exists in a stack frame — the whole
/// point for the 33 KiB grayscale buffer.
fn boxed_array<const N: usize>(fill: u8) -> Box<[u8; N]> {
    let slice: Box<[u8]> = vec![fill; N].into_boxed_slice();
    // `vec!` allocated exactly `N` bytes, so the conversion is a pointer cast.
    match slice.try_into() {
        Ok(array) => array,
        Err(_) => unreachable!(),
    }
}

/// Set or clear one bit in a 1bpp row-major buffer.
#[inline]
fn set_bit(buf: &mut [u8], line_bytes: usize, x: usize, y: usize, set: bool) {
    let index = y * line_bytes + x / 8;
    let mask = 0x80_u8 >> (x % 8);
    if set {
        buf[index] |= mask;
    } else {
        buf[index] &= !mask;
    }
}

/// The 1bpp RAM byte value that renders as white.
const BW_WHITE_BYTE: u8 = 0xFF;

// ---------------------------------------------------------------------------
// Full-screen black & white frame
// ---------------------------------------------------------------------------

/// A full-screen 1bpp black & white framebuffer (16 800 bytes).
///
/// # Colour mapping
///
/// In panel RAM a **set bit is white** and a **cleared bit is black**. In
/// `embedded-graphics` terms:
///
/// - [`BinaryColor::On`] means *black ink* (bit cleared)
/// - [`BinaryColor::Off`] means *white paper* (bit set)
///
/// This matches the usual "On draws something you can see" intuition and is
/// what [`MonoTextStyle`](embedded_graphics::mono_font::MonoTextStyle) with
/// `BinaryColor::On` will produce.
pub struct BwFrame {
    buf: Box<[u8; BW_BUFFER_LEN]>,
    rotation: Rotation,
}

impl BwFrame {
    /// Allocate a white frame with no rotation.
    #[must_use]
    pub fn new() -> Self {
        Self::with_rotation(Rotation::Rotate0)
    }

    /// Allocate a white frame with the given drawing rotation.
    #[must_use]
    pub fn with_rotation(rotation: Rotation) -> Self {
        Self {
            buf: boxed_array(BW_WHITE_BYTE),
            rotation,
        }
    }

    /// The native-layout bytes, ready for
    /// [`Epd3in7::display_bw`](crate::Epd3in7::display_bw).
    #[must_use]
    pub fn buffer(&self) -> &[u8] {
        &*self.buf
    }

    /// The current drawing rotation.
    #[must_use]
    pub const fn rotation(&self) -> Rotation {
        self.rotation
    }

    /// Change the drawing rotation. Existing content is left as-is.
    pub const fn set_rotation(&mut self, rotation: Rotation) {
        self.rotation = rotation;
    }

    /// Fill the whole buffer with one colour (a `memset`).
    pub fn fill(&mut self, color: BinaryColor) {
        let byte = match color {
            BinaryColor::On => 0x00,
            BinaryColor::Off => BW_WHITE_BYTE,
        };
        self.buf.fill(byte);
    }

    /// Fill the whole buffer with white.
    ///
    /// Note this shadows [`DrawTarget::clear`]; call `DrawTarget::clear(&mut
    /// frame, color)` or [`fill`](Self::fill) if you want a specific colour.
    pub fn clear(&mut self) {
        self.fill(BinaryColor::Off);
    }
}

impl Default for BwFrame {
    fn default() -> Self {
        Self::new()
    }
}

impl OriginDimensions for BwFrame {
    fn size(&self) -> Size {
        self.rotation.surface(u32::from(WIDTH), u32::from(HEIGHT))
    }
}

impl DrawTarget for BwFrame {
    type Color = BinaryColor;
    type Error = core::convert::Infallible;

    fn draw_iter<I>(&mut self, pixels: I) -> Result<(), Self::Error>
    where
        I: IntoIterator<Item = Pixel<Self::Color>>,
    {
        for Pixel(point, color) in pixels {
            if let Some((x, y)) = self
                .rotation
                .map(i32::from(WIDTH), i32::from(HEIGHT), point)
            {
                set_bit(&mut *self.buf, BW_LINE_BYTES, x, y, color.is_off());
            }
        }
        Ok(())
    }

    fn clear(&mut self, color: Self::Color) -> Result<(), Self::Error> {
        self.fill(color);
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// Full-screen 4-level grayscale frame
// ---------------------------------------------------------------------------

/// A full-screen 2bpp 4-level grayscale framebuffer (33 600 bytes).
///
/// Pixels are packed four per byte, MSB-first, with luma values:
///
/// | luma | appearance |
/// |------|------------|
/// | 3    | white      |
/// | 2    | light gray |
/// | 1    | dark gray  |
/// | 0    | black      |
///
/// which is exactly [`Gray2`]'s `luma()`, so `Gray2::WHITE` is white and
/// `Gray2::BLACK` is black.
pub struct Gray4Frame {
    buf: Box<[u8; GRAY4_BUFFER_LEN]>,
    rotation: Rotation,
}

impl Gray4Frame {
    /// Allocate a white frame with no rotation.
    #[must_use]
    pub fn new() -> Self {
        Self::with_rotation(Rotation::Rotate0)
    }

    /// Allocate a white frame with the given drawing rotation.
    #[must_use]
    pub fn with_rotation(rotation: Rotation) -> Self {
        Self {
            buf: boxed_array(0xFF),
            rotation,
        }
    }

    /// The native-layout bytes, ready for
    /// [`Epd3in7::display_gray4`](crate::Epd3in7::display_gray4).
    #[must_use]
    pub fn buffer(&self) -> &[u8] {
        &*self.buf
    }

    /// The current drawing rotation.
    #[must_use]
    pub const fn rotation(&self) -> Rotation {
        self.rotation
    }

    /// Change the drawing rotation. Existing content is left as-is.
    pub const fn set_rotation(&mut self, rotation: Rotation) {
        self.rotation = rotation;
    }

    /// Fill the whole buffer with one grey level (a `memset`).
    pub fn fill(&mut self, color: Gray2) {
        // Replicate the 2-bit luma across all four pixels of a byte.
        self.buf.fill((color.luma() & 0b11) * 0x55);
    }

    /// Fill the whole buffer with white.
    ///
    /// Note this shadows [`DrawTarget::clear`]; call `DrawTarget::clear(&mut
    /// frame, color)` or [`fill`](Self::fill) if you want a specific colour.
    pub fn clear(&mut self) {
        self.fill(Gray2::WHITE);
    }
}

impl Default for Gray4Frame {
    fn default() -> Self {
        Self::new()
    }
}

impl OriginDimensions for Gray4Frame {
    fn size(&self) -> Size {
        self.rotation.surface(u32::from(WIDTH), u32::from(HEIGHT))
    }
}

impl DrawTarget for Gray4Frame {
    type Color = Gray2;
    type Error = core::convert::Infallible;

    fn draw_iter<I>(&mut self, pixels: I) -> Result<(), Self::Error>
    where
        I: IntoIterator<Item = Pixel<Self::Color>>,
    {
        for Pixel(point, color) in pixels {
            let Some((x, y)) = self
                .rotation
                .map(i32::from(WIDTH), i32::from(HEIGHT), point)
            else {
                continue;
            };

            let index = y * GRAY4_LINE_BYTES + x / 4;
            let shift = (3 - (x % 4)) * 2;
            let luma = (color.luma() & 0b11) << shift;
            self.buf[index] = (self.buf[index] & !(0b11 << shift)) | luma;
        }
        Ok(())
    }

    fn clear(&mut self, color: Self::Color) -> Result<(), Self::Error> {
        self.fill(color);
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// Partial-update window
// ---------------------------------------------------------------------------

/// Why a partial window could not be created.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum WindowError {
    /// The window has zero width or height.
    Empty,
    /// The native X origin or native width is not a multiple of 8.
    ///
    /// RAM X addressing on the SSD1677 is byte-granular, so partial windows
    /// must start and end on a byte boundary in the *native* X direction.
    Misaligned,
    /// The window does not fit inside the 280x480 native panel.
    OutOfBounds,
}

/// A small window-local 1bpp buffer for partial refreshes.
///
/// Same colour mapping as [`BwFrame`]: [`BinaryColor::On`] is black ink.
///
/// The window is stored in **native portrait** coordinates, because that is
/// what the controller wants, but you can construct it from landscape
/// coordinates with [`PartialFrame::new_landscape`] and then draw into it in
/// landscape too.
pub struct PartialFrame {
    buf: Box<[u8]>,
    x: u16,
    y: u16,
    w: u16,
    h: u16,
    rotation: Rotation,
}

impl PartialFrame {
    /// Create a window from **native portrait** coordinates.
    ///
    /// `x` and `w` must be multiples of 8, and the window must fit inside
    /// 280x480. The drawing rotation starts at [`Rotation::Rotate0`].
    pub fn new_native(x: u16, y: u16, w: u16, h: u16) -> Result<Self, WindowError> {
        if w == 0 || h == 0 {
            return Err(WindowError::Empty);
        }
        if !x.is_multiple_of(8) || !w.is_multiple_of(8) {
            return Err(WindowError::Misaligned);
        }
        if x + w > WIDTH || y + h > HEIGHT {
            return Err(WindowError::OutOfBounds);
        }

        let len = usize::from(w / 8) * usize::from(h);
        Ok(Self {
            buf: vec![BW_WHITE_BYTE; len].into_boxed_slice(),
            x,
            y,
            w,
            h,
            rotation: Rotation::Rotate0,
        })
    }

    /// Create a window from **landscape** coordinates, i.e. the coordinate
    /// space you get with [`Rotation::Rotate90`] (480 wide by 280 tall).
    ///
    /// The returned frame draws in landscape: it is `w` x `h` pixels with its
    /// origin at the top-left of the box, and its native window is computed
    /// as:
    ///
    /// ```text
    /// native_x = 280 - y - h   native_w = h
    /// native_y = x             native_h = w
    /// ```
    ///
    /// Because the byte-alignment constraint applies to the *native* X axis,
    /// this means **`y` and `h` must both be multiples of 8** (`x` and `w` are
    /// unconstrained).
    pub fn new_landscape(x: u16, y: u16, w: u16, h: u16) -> Result<Self, WindowError> {
        if w == 0 || h == 0 {
            return Err(WindowError::Empty);
        }
        if y + h > WIDTH || x + w > HEIGHT {
            return Err(WindowError::OutOfBounds);
        }

        let mut frame = Self::new_native(WIDTH - y - h, x, h, w)?;
        frame.rotation = Rotation::Rotate90;
        Ok(frame)
    }

    /// Native X origin of the window, in pixels (always a multiple of 8).
    #[must_use]
    pub const fn x(&self) -> u16 {
        self.x
    }

    /// Native Y origin of the window, in pixels.
    #[must_use]
    pub const fn y(&self) -> u16 {
        self.y
    }

    /// Native width of the window, in pixels (always a multiple of 8).
    #[must_use]
    pub const fn width(&self) -> u16 {
        self.w
    }

    /// Native height of the window, in pixels.
    #[must_use]
    pub const fn height(&self) -> u16 {
        self.h
    }

    /// The window-local, native-layout bytes.
    #[must_use]
    pub fn buffer(&self) -> &[u8] {
        &self.buf
    }

    /// The current drawing rotation.
    #[must_use]
    pub const fn rotation(&self) -> Rotation {
        self.rotation
    }

    /// Change the drawing rotation. Existing content is left as-is.
    pub const fn set_rotation(&mut self, rotation: Rotation) {
        self.rotation = rotation;
    }

    /// Fill the whole window with one colour (a `memset`).
    pub fn fill(&mut self, color: BinaryColor) {
        let byte = match color {
            BinaryColor::On => 0x00,
            BinaryColor::Off => BW_WHITE_BYTE,
        };
        self.buf.fill(byte);
    }

    /// Fill the whole window with white.
    ///
    /// Note this shadows [`DrawTarget::clear`]; call `DrawTarget::clear(&mut
    /// frame, color)` or [`fill`](Self::fill) if you want a specific colour.
    pub fn clear(&mut self) {
        self.fill(BinaryColor::Off);
    }
}

impl OriginDimensions for PartialFrame {
    fn size(&self) -> Size {
        self.rotation.surface(u32::from(self.w), u32::from(self.h))
    }
}

impl DrawTarget for PartialFrame {
    type Color = BinaryColor;
    type Error = core::convert::Infallible;

    fn draw_iter<I>(&mut self, pixels: I) -> Result<(), Self::Error>
    where
        I: IntoIterator<Item = Pixel<Self::Color>>,
    {
        let line_bytes = usize::from(self.w / 8);
        for Pixel(point, color) in pixels {
            if let Some((x, y)) = self
                .rotation
                .map(i32::from(self.w), i32::from(self.h), point)
            {
                set_bit(&mut self.buf, line_bytes, x, y, color.is_off());
            }
        }
        Ok(())
    }

    fn clear(&mut self, color: Self::Color) -> Result<(), Self::Error> {
        self.fill(color);
        Ok(())
    }
}
