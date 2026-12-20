//! Pages go from Chromium to the screen without leaving the graphics card. Copying a big page
//! through memory takes longer than the time between two frames.

use crate::engine::TabId;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ffi::c_void;
use std::num::NonZeroU32;

#[link(name = "OpenGL", kind = "framework")]
unsafe extern "C" {
    fn CGLGetCurrentContext() -> *mut c_void;
    fn CGLSetCurrentContext(context: *mut c_void) -> i32;
    fn CGLTexImageIOSurface2D(context: *mut c_void, target: u32, internal: u32, width: i32, height: i32, format: u32, kind: u32, surface: *mut c_void, plane: u32) -> i32;
    fn glGenTextures(n: i32, names: *mut u32);
    fn glDeleteTextures(n: i32, names: *const u32);
    fn glBindTexture(target: u32, name: u32);
    fn glTexImage2D(target: u32, level: i32, internal: i32, width: i32, height: i32, border: i32, format: u32, kind: u32, data: *const c_void);
    fn glTexParameteri(target: u32, name: u32, value: i32);
    fn glGenFramebuffers(n: i32, names: *mut u32);
    fn glDeleteFramebuffers(n: i32, names: *const u32);
    fn glBindFramebuffer(target: u32, name: u32);
    fn glFramebufferTexture2D(target: u32, attachment: u32, kind: u32, texture: u32, level: i32);
    fn glCheckFramebufferStatus(target: u32) -> u32;
    fn glBlitFramebuffer(x0: i32, y0: i32, x1: i32, y1: i32, to_x0: i32, to_y0: i32, to_x1: i32, to_y1: i32, mask: u32, filter: u32);
    fn glGetIntegerv(name: u32, value: *mut i32);
    fn glIsEnabled(name: u32) -> u8;
    fn glEnable(name: u32);
    fn glDisable(name: u32);
    fn glFlush();
}

const TEXTURE_2D: u32 = 0x0DE1;
const TEXTURE_RECTANGLE: u32 = 0x84F5;
const READ: u32 = 0x8CA8;
const DRAW: u32 = 0x8CA9;
const SCISSOR: u32 = 0x0C11;

/// A picture on the graphics card.
#[derive(Clone, Copy)]
pub struct Frame {
    texture: NonZeroU32,
    width: u32,
    height: u32,
}

impl Frame {
    pub fn image(self) -> slint::Image {
        // SAFETY: the texture is from `copy`, in the context of our window, and lives until `forget`.
        unsafe { slint::BorrowedOpenGLTextureBuilder::new_gl_2d_rgba_texture(self.texture, [self.width, self.height].into()).build() }
    }
}

/// Two take turns: one is on screen while the other is written, and a new name makes Slint draw.
#[derive(Default)]
struct Pair {
    names: [u32; 2],
    size: (i32, i32),
    turn: usize,
}

thread_local! {
    /// The OpenGL context of our window.
    static CONTEXT: Cell<*mut c_void> = const { Cell::new(std::ptr::null_mut()) };
    /// The second half of the key is true for the list of an open <select>.
    static PAIRS: RefCell<HashMap<(TabId, bool), Pair>> = RefCell::default();
}

/// Call this while our window is being drawn.
pub fn remember_context() {
    // SAFETY: only asks.
    CONTEXT.set(unsafe { CGLGetCurrentContext() });
}

/// Runs `f` in the context of our window, if there is one.
fn with_context<R>(f: impl FnOnce(*mut c_void) -> R) -> Option<R> {
    let ours = Some(CONTEXT.get()).filter(|c| !c.is_null())?;
    // SAFETY: the window, and its context, lives as long as Tern. All of this is on one thread.
    unsafe {
        let before = CGLGetCurrentContext();
        CGLSetCurrentContext(ours);
        let result = f(ours);
        CGLSetCurrentContext(before);
        Some(result)
    }
}

/// Takes a picture over from Chromium, which wants its `surface` back right after.
pub fn copy(tab: TabId, popup: bool, surface: *mut c_void, width: i32, height: i32) -> Option<Frame> {
    if surface.is_null() || width <= 0 || height <= 0 {
        return None;
    }
    let texture = with_context(|context| PAIRS.with_borrow_mut(|all| {
        let pair = all.entry((tab, popup)).or_default();
        // SAFETY: every name is made here, and everything that was bound is bound again.
        unsafe {
            let get = |name| { let mut value = 0; glGetIntegerv(name, &mut value); value as u32 };
            let (flat, rectangle, read, draw) = (get(0x8069), get(0x84F6), get(0x8CAA), get(0x8CA6));
            let scissor = glIsEnabled(SCISSOR) != 0;
            if pair.size != (width, height) {
                glDeleteTextures(2, pair.names.as_ptr());
                glGenTextures(2, pair.names.as_mut_ptr());
                for name in pair.names {
                    glBindTexture(TEXTURE_2D, name);
                    glTexImage2D(TEXTURE_2D, 0, 0x8058, width, height, 0, 0x1908, 0x1401, std::ptr::null()); // RGBA8
                    for (key, value) in [(0x2800, 0x2601), (0x2801, 0x2601), (0x2802, 0x812F), (0x2803, 0x812F)] {
                        glTexParameteri(TEXTURE_2D, key, value); // Linear, and no repeating
                    }
                }
                pair.size = (width, height);
            }
            pair.turn = 1 - pair.turn;
            let to = pair.names[pair.turn];

            let (mut from, mut buffers) = (0, [0; 2]);
            glGenTextures(1, &mut from);
            glGenFramebuffers(2, buffers.as_mut_ptr());
            glBindTexture(TEXTURE_RECTANGLE, from);
            // BGRA, the way Chromium draws.
            let taken = CGLTexImageIOSurface2D(context, TEXTURE_RECTANGLE, 0x1908, width, height, 0x80E1, 0x8367, surface, 0) == 0;
            glBindFramebuffer(READ, buffers[0]);
            glFramebufferTexture2D(READ, 0x8CE0, TEXTURE_RECTANGLE, from, 0);
            glBindFramebuffer(DRAW, buffers[1]);
            glFramebufferTexture2D(DRAW, 0x8CE0, TEXTURE_2D, to, 0);
            let ready = taken && [READ, DRAW].iter().all(|b| glCheckFramebufferStatus(*b) == 0x8CD5);
            if ready {
                glDisable(SCISSOR);
                glBlitFramebuffer(0, 0, width, height, 0, 0, width, height, 0x4000, 0x2600);
            }

            glBindFramebuffer(READ, read);
            glBindFramebuffer(DRAW, draw);
            glBindTexture(TEXTURE_RECTANGLE, rectangle);
            glBindTexture(TEXTURE_2D, flat);
            if scissor {
                glEnable(SCISSOR);
            }
            glDeleteFramebuffers(2, buffers.as_ptr());
            glDeleteTextures(1, &from);
            glFlush();
            ready.then_some(to)
        }
    }))??;
    Some(Frame { texture: NonZeroU32::new(texture)?, width: width as u32, height: height as u32 })
}

/// Frees the pictures of a tab that is not on screen any more.
pub fn forget(tab: TabId) {
    let gone: Vec<_> = PAIRS.with_borrow_mut(|all| [false, true].into_iter().filter_map(|popup| all.remove(&(tab, popup))).collect());
    if !gone.is_empty() {
        // SAFETY: the names are ours.
        with_context(|_| gone.iter().for_each(|pair| unsafe { glDeleteTextures(2, pair.names.as_ptr()) }));
    }
}
