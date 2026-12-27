//! Single-player frontend. The game calls these hooks synchronously on the
//! main thread. Copy the attempt state before re-entering the game.
use crate::game::{
    self, GET_USER_FILES, MENU, MENU_ACTIVE as ACTIVE, MENU_PAGE as PAGE, STATE, USER_PAUSE, read,
    write,
};
use crate::patch::{self, CALL, Patch, target};
use crate::slot::{self, SlotPath};
use crate::win::{self, CODE, IMAGE, WRITE, memory};
use core::mem::transmute;

const FRONTEND_SITE: usize = 0x53eccb;
const FRONTEND: usize = 0x53e770;
const CAMERA_BEGIN: usize = 0x619450;
const CHECK_SLOT: usize = 0x5d1380;
const LOAD_ERROR: usize = 0x576ae0;
const DEACTIVATE: usize = MENU + 0x32;
const ACTIVATE: usize = MENU + 0x33;
const LOADING: usize = MENU + 0x60;
const SLOT: usize = MENU + 0x15f;
const REQUEST: usize = MENU + 0x1b3c;
const MISSION_PACK: usize = 0xb72910;
const SAVE_STATUS: usize = 0xc17034;
const LOAD_PAGE: u8 = 13;
const MAIN_MENU: u8 = 34;
const UNINITIALIZED_MENU: u8 = 42;
const STARTUP_TICKS: u8 = 2;
const MAX_HIDDEN_TICKS: u8 = 16;

#[derive(Clone, Copy, PartialEq)]
enum LoadResult {
    Pending = 1,
    Accepted,
    Rejected,
    Restored,
    Superseded,
}

#[derive(Clone, Copy)]
struct Attempt {
    slot: u8,
    previous_page: u8,
    previous_slot: u8,
    mission_pack: u8,
    user_pause: u8,
    save_status: u32,
    result: LoadResult,
}

static mut ORIGINAL_FRONTEND: usize = 0;
static mut ENABLED: bool = false;
static mut HIDE_CAMERA: bool = false;
static mut SAMP_DETECTED: bool = false;
static mut TICKS: u8 = 0;
static mut HIDDEN_LEFT: u8 = 0;
static mut ATTEMPT: Option<Attempt> = None;
static mut NATIVE_PATH_READY: bool = false;

pub(crate) unsafe fn mark_native_path_ready() {
    unsafe { NATIVE_PATH_READY = true };
}

pub(crate) unsafe fn is_samp_now() -> bool {
    unsafe {
        SAMP_DETECTED = SAMP_DETECTED || game::samp_loaded();
        SAMP_DETECTED
    }
}

unsafe fn current_path(startup: bool) -> Option<SlotPath> {
    unsafe {
        if is_samp_now() {
            return None;
        }
        if startup && NATIVE_PATH_READY {
            NATIVE_PATH_READY = false;
            if game::native_user_files()
                && let Some(path) = SlotPath::new(game::USER_FILES_CACHE as *const u8)
                && path.is_absolute()
            {
                return Some(path);
            }
        }
        let base = game::user_files();
        if is_samp_now() {
            None
        } else {
            SlotPath::new(base)
        }
    }
}

fn menu_allows_autoload(
    active: u8,
    activate: u8,
    deactivate: u8,
    loading: u8,
    request: u8,
    page: u8,
) -> bool {
    active != 0
        && activate == 0
        && deactivate == 0
        && loading == 0
        && request == 0
        // Page 42 is the native initial page before the first menu draw;
        // page 34 is FEM_MM (main menu). Never replace an unrelated menu.
        && matches!(page, MAIN_MENU | UNINITIALIZED_MENU)
}

unsafe fn can_load() -> bool {
    unsafe {
        menu_allows_autoload(
            read(ACTIVE),
            read(ACTIVATE),
            read(DEACTIVATE),
            read(LOADING),
            read(REQUEST),
            read(PAGE),
        )
    }
}

impl Attempt {
    // Keep file I/O and its stack buffers off the normal frontend path.
    #[inline(never)]
    unsafe fn begin() -> Option<Self> {
        unsafe {
            if !can_load() {
                return None;
            }
            let slot = current_path(true)?.read()?;
            if is_samp_now() || !can_load() {
                return None;
            }
            let attempt = Self {
                slot,
                previous_page: read(PAGE),
                previous_slot: read(SLOT),
                mission_pack: read(MISSION_PACK),
                user_pause: read(USER_PAUSE),
                save_status: read(SAVE_STATUS),
                result: LoadResult::Pending,
            };
            write(SLOT, slot);
            write(PAGE, LOAD_PAGE);
            write(REQUEST, 1u8);
            write(MISSION_PACK, 0u8);
            write(USER_PAUSE, 0u8);
            Some(attempt)
        }
    }

    unsafe fn restore(&self) {
        unsafe {
            let owns_request = read::<u8>(PAGE) == LOAD_PAGE && read::<u8>(SLOT) == self.slot;
            if !owns_request {
                return;
            }
            write(PAGE, self.previous_page);
            write(SLOT, self.previous_slot);
            if read::<u8>(REQUEST) == 1 {
                write(REQUEST, 0u8);
            }
            if read::<u8>(MISSION_PACK) == 0 {
                write(MISSION_PACK, self.mission_pack);
            }
            if read::<u8>(USER_PAUSE) == 0 {
                write(USER_PAUSE, self.user_pause);
            }
            if self.result == LoadResult::Rejected && read::<u32>(SAVE_STATUS) == 7 {
                write(SAVE_STATUS, self.save_status);
            }
        }
    }
}

unsafe extern "C" fn camera_begin(camera: usize) -> usize {
    unsafe {
        if HIDE_CAMERA && !is_samp_now() {
            return 0;
        }
        let original: unsafe extern "C" fn(usize) -> usize = transmute(CAMERA_BEGIN);
        original(camera)
    }
}

unsafe extern "C" fn check_slot(slot: i32) -> u8 {
    unsafe {
        let original: unsafe extern "C" fn(i32) -> u8 = transmute(CHECK_SLOT);
        if !ENABLED {
            return original(slot);
        }
        if let Some(mut attempt) = ATTEMPT
            && attempt.result == LoadResult::Pending
        {
            if i32::from(attempt.slot) != slot {
                let accepted = original(slot);
                if accepted != 0 {
                    attempt.result = LoadResult::Superseded;
                    ATTEMPT = Some(attempt);
                }
                return accepted;
            }
            let accepted = !is_samp_now() && original(slot) != 0 && !is_samp_now();
            attempt.result = if accepted {
                LoadResult::Accepted
            } else {
                LoadResult::Rejected
            };
            ATTEMPT = Some(attempt);
            return u8::from(accepted);
        }

        let accepted = original(slot);
        if accepted != 0
            && { ATTEMPT }.is_none()
            && slot::valid(slot)
            && let Some(path) = current_path(false)
        {
            path.write(slot as u8);
        }
        accepted
    }
}

unsafe extern "thiscall" fn load_error(menu: usize, page: i32, title: usize, text: usize) -> usize {
    unsafe {
        if let Some(mut attempt) = ATTEMPT
            && attempt.result == LoadResult::Rejected
            && menu == MENU
            && page == 20
            && title == 0x8653f8
            && text == 0x865400
            && read::<u8>(PAGE) == LOAD_PAGE
            && read::<u8>(SLOT) == attempt.slot
        {
            attempt.restore();
            attempt.result = LoadResult::Restored;
            ATTEMPT = Some(attempt);
            return 0;
        }
        let original: unsafe extern "thiscall" fn(usize, i32, usize, usize) -> usize =
            transmute(LOAD_ERROR);
        original(menu, page, title, text)
    }
}

unsafe extern "C" fn frontend_idle() {
    unsafe {
        let original: unsafe extern "C" fn() = transmute(ORIGINAL_FRONTEND);
        if !ENABLED || (TICKS == STARTUP_TICKS && HIDDEN_LEFT == 0) || HIDE_CAMERA || is_samp_now()
        {
            return original();
        }

        let state = read::<u32>(STATE);
        if state != 7 {
            if state >= 9 {
                TICKS = STARTUP_TICKS;
                HIDDEN_LEFT = 0;
            }
            return original();
        }
        if TICKS == STARTUP_TICKS {
            HIDDEN_LEFT -= 1;
        } else {
            TICKS += 1;
            if TICKS == STARTUP_TICKS {
                ATTEMPT = Attempt::begin();
                if { ATTEMPT }.is_none() {
                    // The stock menu has initialized. If there's nothing to
                    // autoload, render this frame instead of hiding one more.
                    return original();
                }
            }
        }

        HIDE_CAMERA = true;
        original();
        HIDE_CAMERA = false;
        if let Some(attempt) = ATTEMPT {
            match attempt.result {
                LoadResult::Accepted => HIDDEN_LEFT = MAX_HIDDEN_TICKS - STARTUP_TICKS,
                LoadResult::Restored | LoadResult::Superseded => {}
                _ => attempt.restore(),
            }
            ATTEMPT = None;
        }
    }
}

pub(crate) unsafe fn install() {
    const WRITABLE: &[(usize, usize)] = &[
        (DEACTIVATE, SLOT - DEACTIVATE + 1),
        (REQUEST, 1),
        (MISSION_PACK, 1),
        (USER_PAUSE, 1),
        (SAVE_STATUS, 4),
    ];
    if !WRITABLE
        .iter()
        .all(|&(address, len)| memory(address, len, WRITE))
        || !memory(GET_USER_FILES, 5, CODE)
    {
        return;
    }
    let mod_loader = win::module!("modloader.asi");
    let Some(frontend) = target(FRONTEND_SITE, CALL) else {
        return;
    };
    let owner = if frontend == FRONTEND {
        IMAGE
    } else {
        mod_loader
    };
    unsafe {
        slot::initialize(mod_loader != 0);
        ORIGINAL_FRONTEND = frontend;
        ENABLED = patch::apply(&[
            Patch::call(FRONTEND_SITE, frontend, frontend_idle as *const ()).with_owner(owner),
            Patch::call(0x53e80e, CAMERA_BEGIN, camera_begin as *const ()),
            Patch::call(0x578ef2, CHECK_SLOT, check_slot as *const ()),
            Patch::call(0x578f37, LOAD_ERROR, load_error as *const ()),
        ]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_autoload_from_initialized_startup_menu() {
        for page in [MAIN_MENU, UNINITIALIZED_MENU] {
            assert!(menu_allows_autoload(1, 0, 0, 0, 0, page));
            assert!(!menu_allows_autoload(0, 0, 0, 0, 0, page));
            assert!(!menu_allows_autoload(1, 1, 0, 0, 0, page));
            assert!(!menu_allows_autoload(1, 0, 1, 0, 0, page));
            assert!(!menu_allows_autoload(1, 0, 0, 1, 0, page));
            assert!(!menu_allows_autoload(1, 0, 0, 0, 1, page));
        }
        for page in [0, 1, 9, LOAD_PAGE, 20, 33, 35, 41, 43, 255] {
            assert!(!menu_allows_autoload(1, 0, 0, 0, 0, page));
        }
    }
}
