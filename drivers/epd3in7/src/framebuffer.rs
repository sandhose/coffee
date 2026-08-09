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
    ///
    /// Concretely: the landscape top-right corner (logical `(479, 0)`) is
    /// the native panel's bottom-right corner (its last byte, low bit); the
    /// landscape bottom-left corner (logical `(0, 279)`) is the native
    /// panel's top-left corner (byte `0`, high bit).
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

/// Read one bit in a 1bpp row-major buffer.
///
/// The exact inverse of [`set_bit`]: same index and mask arithmetic, read
/// instead of written.
#[inline]
fn get_bit(buf: &[u8], line_bytes: usize, x: usize, y: usize) -> bool {
    let index = y * line_bytes + x / 8;
    let mask = 0x80_u8 >> (x % 8);
    buf[index] & mask != 0
}

/// Byte index and bit shift for the 2-bit luma of pixel `(x, y)` in a 2bpp
/// row-major buffer, packed four pixels per byte MSB-first.
///
/// Shared between [`Gray4Frame`]'s `DrawTarget` write path and its
/// [`pixel`](Gray4Frame::pixel) read path so the packing math lives in
/// exactly one place.
#[inline]
fn gray4_location(line_bytes: usize, x: usize, y: usize) -> (usize, usize) {
    let index = y * line_bytes + x / 4;
    let shift = (3 - (x % 4)) * 2;
    (index, shift)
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

    /// Read back the colour at logical point `p`, honouring the current
    /// rotation.
    ///
    /// Returns `None` when `p` falls outside the current drawing surface
    /// (see [`OriginDimensions::size`]). Uses the exact same rotation
    /// mapping and bit arithmetic as the `DrawTarget` write path, so this is
    /// its inverse.
    #[must_use]
    pub fn pixel(&self, p: Point) -> Option<BinaryColor> {
        let (x, y) = self.rotation.map(i32::from(WIDTH), i32::from(HEIGHT), p)?;
        Some(if get_bit(&*self.buf, BW_LINE_BYTES, x, y) {
            BinaryColor::Off
        } else {
            BinaryColor::On
        })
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

    /// Read back the grey level at logical point `p`, honouring the current
    /// rotation.
    ///
    /// Returns `None` when `p` falls outside the current drawing surface.
    /// Shares [`gray4_location`]'s index/shift arithmetic with the
    /// `DrawTarget` write path, so this is its inverse.
    #[must_use]
    pub fn pixel(&self, p: Point) -> Option<Gray2> {
        let (x, y) = self.rotation.map(i32::from(WIDTH), i32::from(HEIGHT), p)?;
        let (index, shift) = gray4_location(GRAY4_LINE_BYTES, x, y);
        Some(Gray2::new((self.buf[index] >> shift) & 0b11))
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

            let (index, shift) = gray4_location(GRAY4_LINE_BYTES, x, y);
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

    /// Read back the colour at window-local logical point `p`, honouring the
    /// current rotation.
    ///
    /// Returns `None` when `p` falls outside the window's current drawing
    /// surface. Uses the same rotation mapping and bit arithmetic as the
    /// `DrawTarget` write path, so this is its inverse.
    #[must_use]
    pub fn pixel(&self, p: Point) -> Option<BinaryColor> {
        let line_bytes = usize::from(self.w / 8);
        let (x, y) = self.rotation.map(i32::from(self.w), i32::from(self.h), p)?;
        Some(if get_bit(&self.buf, line_bytes, x, y) {
            BinaryColor::Off
        } else {
            BinaryColor::On
        })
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

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

// This crate's first unit tests. They run on the host: `cargo test -p
// epd3in7` from the workspace root (the `riscv32imc` target pin in
// `firmware/.cargo/config.toml` only applies when cargo is invoked from
// inside `firmware/`).
#[cfg(test)]
mod tests {
    use super::*;

    const ROTATIONS: [Rotation; 4] = [
        Rotation::Rotate0,
        Rotation::Rotate90,
        Rotation::Rotate180,
        Rotation::Rotate270,
    ];

    /// A scatter of logical points covering both corners, edge midpoints and
    /// the interior of a `w` x `h` surface.
    fn scatter(w: i32, h: i32) -> [Point; 10] {
        [
            Point::new(0, 0),
            Point::new(w - 1, 0),
            Point::new(0, h - 1),
            Point::new(w - 1, h - 1),
            Point::new(w / 2, 0),
            Point::new(0, h / 2),
            Point::new(w - 1, h / 2),
            Point::new(w / 2, h - 1),
            Point::new(w / 3, h / 3),
            Point::new(2 * w / 3, 2 * h / 3),
        ]
    }

    /// Draw a single pixel through the `DrawTarget` interface.
    fn draw_one<T: DrawTarget>(target: &mut T, p: Point, color: T::Color) {
        target.draw_iter(core::iter::once(Pixel(p, color))).ok();
    }

    // -- draw -> read round trips --------------------------------------------

    #[test]
    fn bw_round_trip_all_rotations() {
        for &rotation in &ROTATIONS {
            let mut frame = BwFrame::with_rotation(rotation);
            let size = frame.size();
            #[allow(clippy::cast_possible_wrap, reason = "panel dimensions fit i32")]
            let (w, h) = (size.width as i32, size.height as i32);

            let points = scatter(w, h);
            for (i, &p) in points.iter().enumerate() {
                let color = if i % 2 == 0 {
                    BinaryColor::On
                } else {
                    BinaryColor::Off
                };
                draw_one(&mut frame, p, color);
            }
            for (i, &p) in points.iter().enumerate() {
                let expected = if i % 2 == 0 {
                    BinaryColor::On
                } else {
                    BinaryColor::Off
                };
                assert_eq!(
                    frame.pixel(p),
                    Some(expected),
                    "rotation {rotation:?} point {p:?}"
                );
            }

            // An untouched neighbour, clear of every scatter point above,
            // must still read back as background white.
            let neighbor = Point::new(15, 15);
            assert!(!points.contains(&neighbor));
            assert_eq!(
                frame.pixel(neighbor),
                Some(BinaryColor::Off),
                "untouched neighbour should stay white, rotation {rotation:?}"
            );
        }
    }

    #[test]
    fn gray4_round_trip_all_rotations() {
        let levels = [Gray2::new(0), Gray2::new(1), Gray2::new(2), Gray2::new(3)];

        for &rotation in &ROTATIONS {
            let mut frame = Gray4Frame::with_rotation(rotation);
            let size = frame.size();
            #[allow(clippy::cast_possible_wrap, reason = "panel dimensions fit i32")]
            let (w, h) = (size.width as i32, size.height as i32);

            let points = scatter(w, h);
            for (i, &p) in points.iter().enumerate() {
                draw_one(&mut frame, p, levels[i % levels.len()]);
            }
            for (i, &p) in points.iter().enumerate() {
                assert_eq!(
                    frame.pixel(p),
                    Some(levels[i % levels.len()]),
                    "rotation {rotation:?} point {p:?}"
                );
            }

            let neighbor = Point::new(15, 15);
            assert!(!points.contains(&neighbor));
            assert_eq!(
                frame.pixel(neighbor),
                Some(Gray2::WHITE),
                "untouched neighbour should stay white, rotation {rotation:?}"
            );
        }
    }

    // -- rotation mapping -----------------------------------------------------

    /// [`Rotation::Rotate90`]'s doc comment claims the landscape top-right
    /// corner is the native bottom-right corner, and the landscape
    /// bottom-left corner is the native top-left corner. Verify both, down
    /// to the exact byte and bit.
    #[test]
    fn rotate90_landscape_corners_match_docs() {
        let mut frame = BwFrame::with_rotation(Rotation::Rotate90);
        draw_one(&mut frame, Point::new(479, 0), BinaryColor::On);
        assert_eq!(
            *frame.buffer().last().unwrap(),
            0b1111_1110,
            "logical (479, 0) should clear the low bit of the native buffer's last byte"
        );
        assert_eq!(frame.pixel(Point::new(479, 0)), Some(BinaryColor::On));

        let mut frame = BwFrame::with_rotation(Rotation::Rotate90);
        draw_one(&mut frame, Point::new(0, 279), BinaryColor::On);
        assert_eq!(
            frame.buffer()[0],
            0b0111_1111,
            "logical (0, 279) should clear the high bit of the native buffer's first byte"
        );
        assert_eq!(frame.pixel(Point::new(0, 279)), Some(BinaryColor::On));
    }

    // -- window agreement -----------------------------------------------------

    /// The brewing screen's windowed animation draws into a
    /// [`PartialFrame`] and relies on that landing on exactly the same
    /// native bits a full-screen [`BwFrame`] would produce for the
    /// equivalent region. Verify that invariant directly, byte for byte.
    #[test]
    fn windowed_partial_frame_agrees_with_full_frame_bytes() {
        let mut full = BwFrame::with_rotation(Rotation::Rotate90);
        let mut window =
            PartialFrame::new_landscape(0, 96, 480, 112).expect("valid landscape window");

        let points = scatter(480, 112);
        for (i, &p) in points.iter().enumerate() {
            let color = if i % 2 == 0 {
                BinaryColor::On
            } else {
                BinaryColor::Off
            };
            draw_one(&mut window, p, color);
            draw_one(&mut full, Point::new(p.x, p.y + 96), color);
        }

        let full_buf = full.buffer();
        let window_buf = window.buffer();
        let window_line_bytes = usize::from(window.width() / 8);
        let window_native_x_byte = usize::from(window.x() / 8);

        for row in 0..usize::from(HEIGHT) {
            let window_row = &window_buf[row * window_line_bytes..(row + 1) * window_line_bytes];
            let full_row_start = row * BW_LINE_BYTES + window_native_x_byte;
            let full_row = &full_buf[full_row_start..full_row_start + window_line_bytes];
            assert_eq!(window_row, full_row, "native row {row} mismatch");
        }
    }

    // -- bounds ---------------------------------------------------------------

    #[test]
    fn pixel_out_of_bounds_returns_none_and_in_bounds_never_panics() {
        for &rotation in &ROTATIONS {
            let bw = BwFrame::with_rotation(rotation);
            let size = bw.size();
            #[allow(clippy::cast_possible_wrap, reason = "panel dimensions fit i32")]
            let (w, h) = (size.width as i32, size.height as i32);

            assert_eq!(bw.pixel(Point::new(-1, 0)), None);
            assert_eq!(bw.pixel(Point::new(0, -1)), None);
            assert_eq!(bw.pixel(Point::new(w, 0)), None);
            assert_eq!(bw.pixel(Point::new(0, h)), None);
            assert_eq!(bw.pixel(Point::new(w, h)), None);
            assert!(bw.pixel(Point::new(0, 0)).is_some());
            assert!(bw.pixel(Point::new(w - 1, h - 1)).is_some());

            let gray = Gray4Frame::with_rotation(rotation);
            assert_eq!(gray.pixel(Point::new(-1, -1)), None);
            assert_eq!(gray.pixel(Point::new(w, h)), None);
            assert!(gray.pixel(Point::new(0, 0)).is_some());
            assert!(gray.pixel(Point::new(w - 1, h - 1)).is_some());
        }

        let window = PartialFrame::new_landscape(0, 96, 480, 112).expect("valid landscape window");
        assert_eq!(window.pixel(Point::new(-1, 0)), None);
        assert_eq!(window.pixel(Point::new(0, -1)), None);
        assert_eq!(window.pixel(Point::new(480, 0)), None);
        assert_eq!(window.pixel(Point::new(0, 112)), None);
        assert!(window.pixel(Point::new(0, 0)).is_some());
        assert!(window.pixel(Point::new(479, 111)).is_some());
    }
}
