use core::ffi::CStr;
use core::mem::MaybeUninit;
use core::ptr;

#[repr(C)]
struct MemoryInfo {
    base: usize,
    allocation: usize,
    allocation_protect: u32,
    size: usize,
    state: u32,
    protect: u32,
    kind: u32,
}

const _: () = assert!(size_of::<MemoryInfo>() == 28);

#[link(name = "kernel32")]
unsafe extern "system" {
    pub(crate) fn DisableThreadLibraryCalls(module: usize) -> i32;
    pub(crate) fn GetCommandLineW() -> *const u16;
    pub(crate) fn GetModuleHandleW(name: *const u16) -> usize;
    fn GetModuleHandleExW(flags: u32, name: *const u16, result: *mut usize) -> i32;
    fn GetProcAddress(module: usize, name: *const u8) -> usize;
    fn VirtualQuery(address: usize, info: *mut MemoryInfo, size: usize) -> usize;
    fn VirtualProtect(address: usize, size: usize, protection: u32, old: *mut u32) -> i32;
    fn GetCurrentProcess() -> usize;
    fn FlushInstructionCache(process: usize, address: usize, size: usize) -> i32;
}

// Module names are ASCII literals. Encode them at compile time for GetModuleHandleW.
macro_rules! module {
    ($name:literal) => {{
        const NAME: [u16; $name.len() + 1] = {
            let mut out = [0; $name.len() + 1];
            let mut i = 0;
            while i < $name.len() {
                out[i] = $name.as_bytes()[i] as u16;
                i += 1;
            }
            out
        };
        fn handle() -> usize {
            unsafe { $crate::win::GetModuleHandleW(NAME.as_ptr()) }
        }
        handle()
    }};
}
pub(crate) use module;

pub(crate) fn main_image() -> usize {
    unsafe { GetModuleHandleW(ptr::null()) }
}

pub(crate) unsafe fn proc_address(module: usize, name: &CStr) -> usize {
    unsafe { GetProcAddress(module, name.as_ptr().cast()) }
}

pub(crate) fn pin(module: usize) -> bool {
    const PIN_FROM_ADDRESS: u32 = 1 | 4;
    let mut pinned = 0;
    unsafe { GetModuleHandleExW(PIN_FROM_ADDRESS, module as *const u16, &mut pinned) != 0 }
}

pub(crate) const IMAGE: usize = 0x400000;
pub(crate) const PAGE: usize = 0x1000;
pub(crate) const RWX: u32 = 0x40;
pub(crate) const CODE: u32 = 0x20 | RWX | 0x80;
pub(crate) const READ: u32 = CODE | 2 | 4 | 8;
pub(crate) const WRITE: u32 = 4 | 8 | RWX | 0x80;

fn query(address: usize) -> Option<MemoryInfo> {
    let mut info = MaybeUninit::uninit();
    let size = size_of::<MemoryInfo>();
    if unsafe { VirtualQuery(address, info.as_mut_ptr(), size) } != size {
        return None;
    }
    Some(unsafe { info.assume_init() })
}

fn accessible_bytes(info: &MemoryInfo, address: usize, access: u32) -> usize {
    let offset = address.wrapping_sub(info.base);
    if info.state == 0x1000 // MEM_COMMIT
        && info.protect & 0x100 == 0 // !PAGE_GUARD
        && info.protect & access != 0
        && offset < info.size
    {
        info.size - offset
    } else {
        0
    }
}

// Native path getters can return a mod-owned buffer rather than game memory.
pub(crate) fn readable_bytes(address: usize) -> usize {
    query(address).map_or(0, |info| accessible_bytes(&info, address, READ))
}

pub(crate) fn image_memory(address: usize, len: usize, access: u32, owner: usize) -> bool {
    query(address).is_some_and(|info| {
        info.kind == 0x1000000 // MEM_IMAGE
            && info.allocation == owner
            && len != 0
            && len <= accessible_bytes(&info, address, access)
    })
}

pub(crate) fn memory(address: usize, len: usize, access: u32) -> bool {
    image_memory(address, len, access, IMAGE)
}

pub(crate) unsafe fn protect(page: usize, protection: u32, old: &mut u32) -> bool {
    unsafe { VirtualProtect(page, PAGE, protection, old) != 0 }
}

pub(crate) fn current_process() -> usize {
    unsafe { GetCurrentProcess() }
}

pub(crate) fn flush(process: usize, page: usize) -> bool {
    unsafe { FlushInstructionCache(process, page, PAGE) != 0 }
}
