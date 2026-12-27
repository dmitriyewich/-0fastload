//! GTA SA 1.0 US. Access game data through volatile operations, without
//! retaining Rust references across callbacks into the game or other plugins.
use crate::patch::matches_code;
use crate::win::{self, IMAGE, PAGE, READ, WRITE, memory};
use core::ptr;

pub(crate) const MENU: usize = 0xba6748;
pub(crate) const MENU_ACTIVE: usize = MENU + 0x5c;
pub(crate) const MENU_PAGE: usize = MENU + 0x15d;
pub(crate) const USER_PAUSE: usize = 0xb7cb49;
pub(crate) const STATE: usize = 0xc8d4c0;
pub(crate) const SCREEN_ACTIVE: usize = 0xbab318;
pub(crate) const GET_USER_FILES: usize = 0x744fb0;
pub(crate) const USER_FILES_CACHE: usize = 0xc92368;
const USER_FILES_RETURN: &[u8] = &[0xb8, 0x68, 0x23, 0xc9, 0, 0x83, 0xc4, 0x0c, 0xc3];

// The stock getter populates USER_FILES_CACHE on every invocation, doing
// registry and filesystem work even when the path is already known.
pub(crate) fn native_user_files() -> bool {
    win::module!("portablegta.asi") == 0
        && matches_code(
            GET_USER_FILES,
            &[0x83, 0xec, 0x0c, 0x8d, 0x44, 0x24, 0, 0x50],
        )
        && [0x74515c, 0x74516c, 0x745198]
            .iter()
            .all(|&address| matches_code(address, USER_FILES_RETURN))
        && memory(USER_FILES_CACHE, 256, READ)
}
const WINDOW: usize = 0xc8cf88;

// SET_DIR copies the getter's returned path here before changing directory.
pub(crate) fn native_cache_matches_dir() -> bool {
    const CURRENT_DIR: usize = 0xb71a60;
    if !memory(CURRENT_DIR, 256, READ) || !memory(USER_FILES_CACHE, 256, READ) {
        return false;
    }
    for i in 0..256 {
        let byte = unsafe { read::<u8>(CURRENT_DIR + i) };
        if byte != unsafe { read::<u8>(USER_FILES_CACHE + i) } {
            return false;
        }
        if byte == 0 {
            return i != 0;
        }
    }
    false
}

pub(crate) unsafe fn read<T: Copy>(address: usize) -> T {
    unsafe { ptr::read_volatile(address as *const T) }
}

pub(crate) unsafe fn write<T>(address: usize, value: T) {
    unsafe { ptr::write_volatile(address as *mut T, value) };
}

pub(crate) unsafe fn user_files() -> *const u8 {
    let getter: unsafe extern "C" fn() -> *const u8 =
        unsafe { core::mem::transmute(GET_USER_FILES) };
    unsafe { getter() }
}

pub(crate) fn samp_loaded() -> bool {
    win::module!("samp.dll") != 0
}

/// STATE must have been validated as game image memory.
pub(crate) unsafe fn early_state() -> bool {
    matches!(unsafe { read::<u32>(STATE) }, 0 | 5)
}

fn valid_headers() -> bool {
    // Stay inside the first page even when e_lfanew is corrupt or unaligned.
    const NT_HEADERS_SIZE: usize = 24 + 224;
    unsafe {
        let offset = read::<usize>(IMAGE + 0x3c);
        if read::<u16>(IMAGE) != 0x5a4d || !(64..=PAGE - NT_HEADERS_SIZE).contains(&offset) {
            return false;
        }
        let pe = IMAGE + offset;
        let word = |n: usize| ptr::read_unaligned((pe + n) as *const u16);
        let dword = |n: usize| ptr::read_unaligned((pe + n) as *const u32);
        dword(0) == 0x4550
            && word(4) == 0x14c
            && word(20) >= 224
            && word(24) == 0x10b
            && dword(24 + 28) == IMAGE as u32
            && dword(24 + 56) >= (STATE - IMAGE + 4) as u32
    }
}

pub(crate) fn supported_host() -> bool {
    const DISPATCH: &[u8] = &[
        0xa1, 0xc0, 0xd4, 0xc8, 0x00, 0x83, 0xf8, 0x09, 0x0f, 0x87, 0x02, 0x03, 0, 0, 0xff, 0x24,
        0x85, 0xf8, 0x8e, 0x74, 0,
    ];
    win::main_image() == IMAGE
        && memory(IMAGE, PAGE, READ)
        && valid_headers()
        && matches_code(0x748a93, DISPATCH)
        && memory(STATE, 4, WRITE)
        && memory(WINDOW, 4, READ)
        && memory(SCREEN_ACTIVE, 1, READ)
        && unsafe { read::<usize>(WINDOW) == 0 && early_state() }
}
