//! libxml2's allocator (installed with `xmlMemSetup`).
//!
//! Two memory modes, chosen per extraction (`set_low_memory`, or `RUSTFILATURA_MEMORY=low`):
//!
//! - **fast** (default): while an extraction's arena scope is active on a thread, every libxml2
//!   allocation is a bump allocation in a per-thread region, `free` is a no-op, and the region
//!   is reset when the outermost scope ends. Tree teardown and most allocator work disappear;
//!   intermediate trees are only reclaimed at the end of the extraction.
//! - **low memory**: blocks come from the general allocator (mimalloc) and are freed
//!   individually, intermediate trees are released early and finished arenas are freed on a
//!   background thread.
//!
//! Region blocks carry a 16-byte header (size, tag) for `realloc`; general blocks have none.
//! `free`/`realloc` tell them apart by address (a pointer inside one of this thread's region
//! chunks). Region blocks are only ever freed on their own thread: trees never cross threads.
//! Objects that outlive an extraction (compiled libxml2 XPath expressions and their contexts,
//! libxml2's per-thread state) must be created with `outside_arena`.

use std::cell::{Cell, UnsafeCell};
use std::os::raw::{c_char, c_void};
use std::ptr;
use std::sync::atomic::{AtomicBool, Ordering};

const HDR: usize = 16;
const ALIGN: usize = 16;
const TAG_ARENA: usize = 0x4152_4e41_5441_0002;
/// Size of a region chunk (larger requests get a chunk of their own).
const CHUNK: usize = 1 << 20;
/// Chunk bytes kept for the next extraction after a reset; anything above is returned.
const RETAIN: usize = 32 << 20;

static LOW_MEMORY: AtomicBool = AtomicBool::new(false);
/// Threads currently inside a bump scope: when 0, `malloc` skips the thread-local lookup.
static BUMP_SCOPES: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
/// Some thread has region chunks: when false, `free`/`realloc` skip the thread-local lookup.
static REGIONS_EXIST: AtomicBool = AtomicBool::new(false);

/// Select the memory mode for extractions started from now on.
pub fn set_low_memory(low: bool) {
    LOW_MEMORY.store(low, Ordering::Relaxed);
}

pub fn low_memory() -> bool {
    LOW_MEMORY.load(Ordering::Relaxed)
}

/// `RUSTFILATURA_MEMORY=low` at startup selects the low-memory mode.
pub(crate) fn init_mode_from_env() {
    if std::env::var("RUSTFILATURA_MEMORY").is_ok_and(|v| v.eq_ignore_ascii_case("low")) {
        set_low_memory(true);
    }
}

/// `RUSTFILATURA_POISON_REGION=1`: fill region chunks with 0xA5 at every reset (testing).
static POISON: std::sync::LazyLock<bool> = std::sync::LazyLock::new(|| std::env::var_os("RUSTFILATURA_POISON_REGION").is_some());

struct Region {
    /// (pointer, capacity) of every chunk; `chunks[idx]` is the current one.
    chunks: Vec<(*mut u8, usize)>,
    idx: usize,
    /// Number of active arena scopes on this thread.
    depth: usize,
    /// The outermost active scope uses the bump region.
    bump: bool,
    /// `outside_arena` nesting: allocations go to the general allocator meanwhile.
    paused: usize,
}

impl Region {
    fn update_bounds(&mut self) {
        HOT.with(|h| {
            h.lo.set(self.chunks.iter().map(|&(c, _)| c as usize).min().unwrap_or(usize::MAX));
            h.hi.set(self.chunks.iter().map(|&(c, cap)| c as usize + cap).max().unwrap_or(0));
        });
    }

    #[inline]
    fn contains(&self, p: usize) -> bool {
        self.chunks.iter().any(|&(c, cap)| p >= c as usize && p < c as usize + cap)
    }

    /// recompute the hot-path flag
    fn sync_active(&self) {
        let active = self.depth > 0 && self.bump && self.paused == 0;
        HOT.with(|h| h.active.set(active));
    }
}

/// Per-thread state read on every libxml2 allocation; no destructor, so access is a plain
/// thread-local load (the chunk list, which owns memory, lives in `Region`).
struct Hot {
    /// bump-allocating now: inside a fast-mode scope and not paused
    active: Cell<bool>,
    cur: Cell<*mut u8>,
    end: Cell<*mut u8>,
    /// start of the current chunk: frees of recent blocks are recognized without a scan
    chunk: Cell<usize>,
    /// lowest chunk start / highest chunk end: quick rejection of general blocks
    lo: Cell<usize>,
    hi: Cell<usize>,
}

thread_local! {
    static HOT: Hot = const {
        Hot {
            active: Cell::new(false),
            cur: Cell::new(ptr::null_mut()),
            end: Cell::new(ptr::null_mut()),
            chunk: Cell::new(0),
            lo: Cell::new(usize::MAX),
            hi: Cell::new(0),
        }
    };
}

impl Drop for Region {
    // thread exit: give the chunks back (scopes never outlive their thread)
    fn drop(&mut self) {
        for &(c, cap) in &self.chunks {
            unsafe { std::alloc::dealloc(c, chunk_layout(cap)) };
        }
    }
}

thread_local! {
    static REGION: UnsafeCell<Region> = const {
        UnsafeCell::new(Region { chunks: Vec::new(), idx: 0, depth: 0, bump: false, paused: 0 })
    };
}

#[inline]
fn with_region<R>(f: impl FnOnce(&mut Region) -> R) -> Option<R> {
    // `try_with`: libxml2 may free blocks from TLS destructors after the region is gone
    REGION.try_with(|r| f(unsafe { &mut *r.get() })).ok()
}

fn chunk_layout(cap: usize) -> std::alloc::Layout {
    std::alloc::Layout::from_size_align(cap, ALIGN).expect("chunk layout")
}

/// Start an arena scope on this thread; returns whether it bump-allocates.
pub(crate) fn enter_scope() -> bool {
    with_region(|r| {
        if r.depth == 0 {
            r.bump = !low_memory();
            if r.bump {
                BUMP_SCOPES.fetch_add(1, Ordering::Relaxed);
            }
        }
        r.depth += 1;
        r.sync_active();
        r.bump
    })
    .unwrap_or(false)
}

/// End an arena scope; the outermost one resets the region.
pub(crate) fn leave_scope() {
    let reset = with_region(|r| {
        r.depth -= 1;
        if r.depth == 0 {
            // stop bump-allocating before resetting (xmlResetLastError frees into the region)
            HOT.with(|h| h.active.set(false));
        }
        r.depth == 0 && r.bump
    })
    .unwrap_or(false);
    if reset {
        BUMP_SCOPES.fetch_sub(1, Ordering::Relaxed);
        // libxml2's per-thread last error may hold a message allocated in the region
        unsafe { libxml2_sys::xmlResetLastError() };
        with_region(|r| {
            if *POISON {
                // debugging aid: stale pointers into the region read garbage instead of old data
                for &(c, cap) in &r.chunks {
                    unsafe { ptr::write_bytes(c, 0xA5, cap) };
                }
            }
            let mut kept = 0usize;
            r.chunks.retain(|&(c, cap)| {
                if kept + cap <= RETAIN {
                    kept += cap;
                    true
                } else {
                    unsafe { std::alloc::dealloc(c, chunk_layout(cap)) };
                    false
                }
            });
            r.idx = 0;
            HOT.with(|h| {
                h.cur.set(ptr::null_mut());
                h.end.set(ptr::null_mut());
                h.chunk.set(0);
            });
            r.bump = false;
            r.update_bounds();
            r.sync_active();
        });
    }
}

/// Is the current thread inside a bump-allocating scope?
pub(crate) fn bump_active() -> bool {
    with_region(|r| r.depth > 0 && r.bump).unwrap_or(false)
}

/// Run `f` with libxml2 allocations going to the general allocator (long-lived objects).
pub fn outside_arena<R>(f: impl FnOnce() -> R) -> R {
    with_region(|r| {
        r.paused += 1;
        r.sync_active();
    });
    struct Resume;
    impl Drop for Resume {
        fn drop(&mut self) {
            with_region(|r| {
                r.paused -= 1;
                r.sync_active();
            });
        }
    }
    let _resume = Resume;
    f()
}

#[inline]
unsafe fn write_header(base: *mut u8, size: usize, tag: usize) -> *mut c_void {
    (base as *mut usize).write(size);
    (base as *mut usize).add(1).write(tag);
    base.add(HDR) as *mut c_void
}

#[inline]
unsafe fn header(p: *mut c_void) -> (*mut u8, usize, usize) {
    let base = (p as *mut u8).sub(HDR);
    (base, (base as *const usize).read(), (base as *const usize).add(1).read())
}

/// Bump allocation; None when the region cannot serve it (then the general allocator does).
#[inline]
unsafe fn bump_alloc(size: usize) -> Option<*mut c_void> {
    let need = (size + HDR + ALIGN - 1) & !(ALIGN - 1);
    let fast = HOT.with(|h| {
        if !h.active.get() {
            return Some(None);
        }
        let cur = h.cur.get();
        if !cur.is_null() && (h.end.get() as usize) - (cur as usize) >= need {
            h.cur.set(cur.add(need));
            return Some(Some(write_header(cur, size, TAG_ARENA)));
        }
        None
    });
    match fast {
        Some(r) => r,
        None => with_region(|r| next_chunk(r, need)).flatten().map(|base| write_header(base, size, TAG_ARENA)),
    }
}

/// Switch to the next retained chunk that fits `need` bytes, or a new one; returns the block.
unsafe fn next_chunk(r: &mut Region, need: usize) -> Option<*mut u8> {
    let started = HOT.with(|h| !h.cur.get().is_null());
    let start = if started { r.idx + 1 } else { 0 };
    let found = (start..r.chunks.len()).find(|&i| r.chunks[i].1 >= need);
    let i = match found {
        Some(i) => {
            // keep chunk order simple: move the fitting one to `start`
            r.chunks.swap(start, i);
            start
        }
        None => {
            let cap = need.max(CHUNK);
            let c = std::alloc::alloc(chunk_layout(cap));
            if c.is_null() {
                return None;
            }
            let at = start.min(r.chunks.len());
            r.chunks.insert(at, (c, cap));
            r.update_bounds();
            REGIONS_EXIST.store(true, Ordering::Relaxed);
            at
        }
    };
    r.idx = i;
    let (c, cap) = r.chunks[i];
    HOT.with(|h| {
        h.cur.set(c.add(need));
        h.end.set(c.add(cap));
        h.chunk.set(c as usize);
    });
    Some(c)
}

#[inline]
unsafe fn sys_malloc(size: usize) -> *mut c_void {
    #[cfg(feature = "mimalloc")]
    return libmimalloc_sys::mi_malloc(size);
    #[cfg(not(feature = "mimalloc"))]
    return libc::malloc(size);
}

#[inline]
unsafe fn sys_free(p: *mut c_void) {
    #[cfg(feature = "mimalloc")]
    libmimalloc_sys::mi_free(p);
    #[cfg(not(feature = "mimalloc"))]
    libc::free(p);
}

#[inline]
unsafe fn sys_realloc(p: *mut c_void, size: usize) -> *mut c_void {
    #[cfg(feature = "mimalloc")]
    return libmimalloc_sys::mi_realloc(p, size);
    #[cfg(not(feature = "mimalloc"))]
    return libc::realloc(p, size);
}

/// Is `p` a block of this thread's bump region?
#[inline]
fn in_region(p: *mut c_void) -> bool {
    if !REGIONS_EXIST.load(Ordering::Relaxed) {
        return false;
    }
    let p = p as usize;
    let quick = HOT.with(|h| {
        if p < h.lo.get() || p >= h.hi.get() {
            Some(false)
        } else if h.chunk.get() != 0 && p >= h.chunk.get() && p < h.end.get() as usize {
            Some(true)
        } else {
            None
        }
    });
    match quick {
        Some(v) => v,
        None => with_region(|r| r.contains(p)).unwrap_or(false),
    }
}

/// for the C shim (trs_set_region_check)
pub(crate) unsafe extern "C" fn region_check(p: *const c_void) -> libc::c_int {
    in_region(p as *mut c_void) as libc::c_int
}

pub(crate) unsafe extern "C" fn x_malloc(size: usize) -> *mut c_void {
    if BUMP_SCOPES.load(Ordering::Relaxed) == 0 {
        return sys_malloc(size);
    }
    match bump_alloc(size) {
        Some(p) => p,
        None => sys_malloc(size),
    }
}

pub(crate) unsafe extern "C" fn x_free(p: *mut c_void) {
    if p.is_null() || in_region(p) {
        return;
    }
    sys_free(p)
}

pub(crate) unsafe extern "C" fn x_realloc(p: *mut c_void, size: usize) -> *mut c_void {
    if p.is_null() {
        return x_malloc(size);
    }
    if !in_region(p) {
        // a block keeps its kind: long-lived blocks never move into the region
        return sys_realloc(p, size);
    }
    let (_, old, tag) = header(p);
    if tag != TAG_ARENA {
        std::process::abort();
    }
    let np = x_malloc(size);
    if !np.is_null() {
        ptr::copy_nonoverlapping(p as *const u8, np as *mut u8, old.min(size));
    }
    np
}

pub(crate) unsafe extern "C" fn x_strdup(s: *const c_char) -> *mut c_char {
    let len = libc::strlen(s);
    let p = x_malloc(len + 1) as *mut c_char;
    if !p.is_null() {
        ptr::copy_nonoverlapping(s, p, len + 1);
    }
    p
}
