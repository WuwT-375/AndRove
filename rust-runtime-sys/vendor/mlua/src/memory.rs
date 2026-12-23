use std::alloc::{self, Layout};
use std::os::raw::c_void;
use std::ptr;

pub(crate) static ALLOCATOR: ffi::lua_Alloc = allocator;

#[repr(C)]
#[derive(Default)]
pub(crate) struct MemoryState {
    used_memory: isize,
    memory_limit: isize,
    // Can be set to temporary ignore the memory limit.
    // This is used when calling `lua_pushcfunction` for lua5.1/jit/luau.
    ignore_limit: bool,
    // Indicates that the memory limit was reached on the last allocation.
    #[cfg(feature = "luau")]
    limit_reached: bool,
}

impl MemoryState {
    #[cfg(feature = "luau")]
    #[inline]
    pub(crate) unsafe fn get(state: *mut ffi::lua_State) -> *mut Self {
        let mut mem_state = ptr::null_mut();
        ffi::lua_getallocf(state, &mut mem_state);
        mlua_assert!(!mem_state.is_null(), "Luau state has no allocator userdata");
        mem_state as *mut MemoryState
    }

    #[cfg(not(feature = "luau"))]
    #[inline]
    pub(crate) unsafe fn get(state: *mut ffi::lua_State) -> *mut Self {
        let mut mem_state = ptr::null_mut();
        if !ptr::fn_addr_eq(ffi::lua_getallocf(state, &mut mem_state), ALLOCATOR) {
            mem_state = ptr::null_mut();
        }
        mem_state as *mut MemoryState
    }

    #[inline]
    pub(crate) fn used_memory(&self) -> usize {
        self.used_memory as usize
    }

    #[inline]
    pub(crate) fn memory_limit(&self) -> usize {
        self.memory_limit as usize
    }

    #[inline]
    pub(crate) fn set_memory_limit(&mut self, limit: usize) -> usize {
        let prev_limit = self.memory_limit;
        self.memory_limit = limit.min(isize::MAX as usize) as isize;
        prev_limit as usize
    }

    // This function is used primarily for calling `lua_pushcfunction` in lua5.1/jit/luau
    // to bypass the memory limit (if set).
    #[cfg(any(feature = "lua51", feature = "luajit", feature = "luau"))]
    #[inline]
    pub(crate) unsafe fn relax_limit_with(state: *mut ffi::lua_State, f: impl FnOnce()) {
        let mem_state = Self::get(state);
        if !mem_state.is_null() {
            (*mem_state).ignore_limit = true;
            f();
            (*mem_state).ignore_limit = false;
        } else {
            f();
        }
    }

    // Does nothing apart from calling `f()`, we don't need to bypass any limits
    #[cfg(any(feature = "lua55", feature = "lua54", feature = "lua53", feature = "lua52"))]
    #[inline]
    pub(crate) unsafe fn relax_limit_with(_state: *mut ffi::lua_State, f: impl FnOnce()) {
        f();
    }

    // Returns `true` if the memory limit was reached on the last memory operation
    #[cfg(feature = "luau")]
    #[inline]
    pub(crate) unsafe fn limit_reached(state: *mut ffi::lua_State) -> bool {
        (*Self::get(state)).limit_reached
    }
}

/// Rove: hand the memory of freed Luau GC pages back to the OS.
///
/// Luau keeps small objects in 16 KB and 32 KB pages and frees a page as soon
/// as its last object dies. The allocator keeps such a block for reuse, but in
/// a big game Luau's heap shrinks after loading and the freed pages are spread
/// over thousands of allocator pages that also hold live ones, so the memory
/// stays resident (26 MB of freed 16 KB pages in a Brookhaven client). Before
/// a Luau page is freed, the whole OS pages inside it are discarded; the first
/// one, where the allocator keeps its free-list link, is kept. A reused block
/// reads zeros there, which a fresh allocation may hold anyway.
/// `ROVE_LUAU_PAGE_RELEASE=0` turns this off.
#[cfg(all(feature = "luau", target_os = "linux"))]
pub mod luau_pages {
    use std::os::raw::c_void;
    use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

    /// lmem.cpp's kSmallPageSize and kLargePageSize.
    pub const PAGE_SIZES: [usize; 2] = [16 * 1024 - 24, 32 * 1024 - 24];
    /// Bytes at the block's start the allocator may write after the free.
    pub const KEEP: usize = 64;

    static OS_PAGE: AtomicUsize = AtomicUsize::new(0);
    static RELEASED: AtomicU64 = AtomicU64::new(0);

    /// The OS page size, or usize::MAX when releasing is off.
    pub fn os_page() -> usize {
        let cached = OS_PAGE.load(Ordering::Relaxed);
        if cached != 0 {
            return cached;
        }
        let off = std::env::var("ROVE_LUAU_PAGE_RELEASE").is_ok_and(|v| v == "0");
        let size = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
        let page = if off || size <= 0 { usize::MAX } else { size as usize };
        OS_PAGE.store(page, Ordering::Relaxed);
        page
    }

    /// The OS pages inside the block `[ptr, ptr + size)` past its first `KEEP`
    /// bytes, when it is a Luau page.
    pub fn interior(ptr: usize, size: usize, page: usize) -> Option<(usize, usize)> {
        if !PAGE_SIZES.contains(&size) || page == usize::MAX || !page.is_power_of_two() {
            return None;
        }
        let start = ptr.checked_add(KEEP)?.checked_add(page - 1)? & !(page - 1);
        let end = ptr.checked_add(size)? & !(page - 1);
        (end > start).then(|| (start, end - start))
    }

    #[inline]
    pub unsafe fn release_interior(ptr: *mut c_void, size: usize) {
        if !PAGE_SIZES.contains(&size) {
            return;
        }
        if let Some((start, len)) = interior(ptr as usize, size, os_page()) {
            if libc::madvise(start as *mut c_void, len, libc::MADV_DONTNEED) == 0 {
                RELEASED.fetch_add(1, Ordering::Relaxed);
            }
        }
    }

    /// Luau pages whose memory was handed back so far (all threads).
    pub fn released() -> u64 {
        RELEASED.load(Ordering::Relaxed)
    }
}

unsafe extern "C" fn allocator(
    extra: *mut c_void,
    ptr: *mut c_void,
    osize: usize,
    nsize: usize,
) -> *mut c_void {
    let mem_state = &mut *(extra as *mut MemoryState);
    #[cfg(feature = "luau")]
    {
        // Reset the flag
        mem_state.limit_reached = false;
    }

    if nsize == 0 {
        // Free memory
        if !ptr.is_null() {
            #[cfg(all(feature = "luau", target_os = "linux"))]
            luau_pages::release_interior(ptr, osize);
            let layout = Layout::from_size_align_unchecked(osize, ffi::SYS_MIN_ALIGN);
            alloc::dealloc(ptr as *mut u8, layout);
            mem_state.used_memory -= osize as isize;
        }
        return ptr::null_mut();
    }

    // Do not allocate more than isize::MAX
    if nsize > isize::MAX as usize {
        return ptr::null_mut();
    }

    // Are we fit to the memory limits?
    let mut mem_diff = nsize as isize;
    if !ptr.is_null() {
        mem_diff -= osize as isize;
    }
    let mem_limit = mem_state.memory_limit;
    let new_used_memory = mem_state.used_memory + mem_diff;
    if mem_diff > 0 && mem_limit > 0 && new_used_memory > mem_limit && !mem_state.ignore_limit {
        #[cfg(feature = "luau")]
        {
            mem_state.limit_reached = true;
        }
        return ptr::null_mut();
    }
    mem_state.used_memory += mem_diff;

    if ptr.is_null() {
        // Allocate new memory
        let new_layout = match Layout::from_size_align(nsize, ffi::SYS_MIN_ALIGN) {
            Ok(layout) => layout,
            Err(_) => return ptr::null_mut(),
        };
        let new_ptr = alloc::alloc(new_layout) as *mut c_void;
        if new_ptr.is_null() {
            alloc::handle_alloc_error(new_layout);
        }
        return new_ptr;
    }

    // Reallocate memory
    let old_layout = Layout::from_size_align_unchecked(osize, ffi::SYS_MIN_ALIGN);
    let new_ptr = alloc::realloc(ptr as *mut u8, old_layout, nsize) as *mut c_void;
    if new_ptr.is_null() {
        alloc::handle_alloc_error(old_layout);
    }
    new_ptr
}
