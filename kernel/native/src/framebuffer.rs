//! A text console drawn on the framebuffer that the firmware set up.
//!
//! The font is an 8 by 16 bitmap of the printable ASCII characters, generated
//! by tools/make_font.py. Any other character is shown as a question mark.

use core::cell::UnsafeCell;

const FONT: &[u8; 95 * 16] = include_bytes!("font8x16.bin");
const GLYPH_WIDTH: usize = 8;
const GLYPH_HEIGHT: usize = 16;
const TAB: usize = 4;

/// Palette of the console, as red, green and blue.
const FOREGROUND: (u8, u8, u8) = (0xD0, 0xD0, 0xD0);
const BACKGROUND: (u8, u8, u8) = (0x00, 0x00, 0x00);

/// How the firmware packs the colors of a pixel.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PixelFormat {
    /// The first byte of a pixel is red.
    Rgb,
    /// The first byte of a pixel is blue.
    Bgr,
}

/// Where the pixels are and how they are laid out.
#[derive(Clone, Copy, Debug)]
pub struct Framebuffer {
    pub base: usize,
    pub width: usize,
    pub height: usize,
    /// Pixels per row, which can be more than the width.
    pub stride: usize,
    pub format: PixelFormat,
}

struct Console {
    fb: Framebuffer,
    column: usize,
    row: usize,
    foreground: u32,
    background: u32,
}

struct Cell(UnsafeCell<Option<Console>>);

// SAFETY: the kernel prints from one thread of control and never from interrupt handlers.
unsafe impl Sync for Cell {}

static CONSOLE: Cell = Cell(UnsafeCell::new(None));

fn pack(format: PixelFormat, (r, g, b): (u8, u8, u8)) -> u32 {
    match format {
        PixelFormat::Rgb => u32::from(r) | u32::from(g) << 8 | u32::from(b) << 16,
        PixelFormat::Bgr => u32::from(b) | u32::from(g) << 8 | u32::from(r) << 16,
    }
}

/// Starts the console on a framebuffer and clears the screen.
///
/// # Safety
///
/// The framebuffer must describe memory that is mapped, writable and not used by anything else.
pub unsafe fn init(fb: Framebuffer) {
    let console = Console {
        fb,
        column: 0,
        row: 0,
        foreground: pack(fb.format, FOREGROUND),
        background: pack(fb.format, BACKGROUND),
    };
    console.clear();
    // SAFETY: single threaded access, see the Sync implementation.
    unsafe { *CONSOLE.0.get() = Some(console) };
}

/// Writes text on the screen, if a framebuffer was set up.
pub fn print(text: &str) {
    // SAFETY: single threaded access, see the Sync implementation.
    if let Some(console) = unsafe { (*CONSOLE.0.get()).as_mut() } {
        for ch in text.chars() {
            console.put(ch);
        }
    }
}

impl Console {
    fn columns(&self) -> usize {
        self.fb.width / GLYPH_WIDTH
    }

    fn rows(&self) -> usize {
        self.fb.height / GLYPH_HEIGHT
    }

    fn pixel(&self, x: usize, y: usize) -> *mut u32 {
        (self.fb.base as *mut u32).wrapping_add(y * self.fb.stride + x)
    }

    fn clear(&self) {
        for y in 0..self.fb.height {
            for x in 0..self.fb.width {
                // SAFETY: the coordinates are inside the framebuffer.
                unsafe { self.pixel(x, y).write_volatile(self.background) };
            }
        }
    }

    fn put(&mut self, ch: char) {
        match ch {
            '\n' => self.new_line(),
            '\r' => self.column = 0,
            '\t' => {
                let next = (self.column / TAB + 1) * TAB;
                while self.column < next {
                    self.put(' ');
                }
            }
            ch => {
                if self.column >= self.columns() {
                    self.new_line();
                }
                let code = if ch.is_ascii() && (' '..='~').contains(&ch) {
                    ch as usize
                } else {
                    '?' as usize
                };
                self.draw(code, self.column, self.row);
                self.column += 1;
            }
        }
    }

    fn draw(&self, code: usize, column: usize, row: usize) {
        let glyph = &FONT[(code - 32) * GLYPH_HEIGHT..][..GLYPH_HEIGHT];
        for (dy, bits) in glyph.iter().enumerate() {
            for dx in 0..GLYPH_WIDTH {
                let on = bits & (0x80 >> dx) != 0;
                let color = if on { self.foreground } else { self.background };
                let (x, y) = (column * GLYPH_WIDTH + dx, row * GLYPH_HEIGHT + dy);
                // SAFETY: the cell is inside the framebuffer, the callers keep it there.
                unsafe { self.pixel(x, y).write_volatile(color) };
            }
        }
    }

    fn new_line(&mut self) {
        self.column = 0;
        if self.row + 1 < self.rows() {
            self.row += 1;
            return;
        }
        // Scroll up by one text row and clear the last one.
        let line = GLYPH_HEIGHT * self.fb.stride;
        let total = self.rows() * line;
        let base = self.fb.base as *mut u32;
        // SAFETY: both ranges are inside the framebuffer and `copy` handles the overlap.
        unsafe {
            core::ptr::copy(base.add(line), base, total - line);
            for i in total - line..total {
                base.add(i).write_volatile(self.background);
            }
        }
    }
}

/// The size of the screen in pixels, None when there is no framebuffer.
pub fn size() -> Option<(usize, usize)> {
    // SAFETY: the kernel prints from one thread of control, see `Cell`.
    unsafe {
        (*CONSOLE.0.get())
            .as_ref()
            .map(|c| (c.fb.width, c.fb.height))
    }
}
