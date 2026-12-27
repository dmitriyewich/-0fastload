use crate::game::{self, GET_USER_FILES, SCREEN_ACTIVE, STATE, read};
use crate::patch::{self, CALL, JMP, Patch, matches_code, target};
use crate::win::{self, CODE};
use crate::{fade, launch, sp};
use core::mem::transmute;
use core::sync::atomic::{AtomicU32, Ordering::SeqCst};

const SET_DIR: usize = 0x538860;
const INIT_SCREEN: usize = 0x5902b0;
const FADE_IN: usize = 0x590860;
const FADE_OUT: usize = 0x590990;
const START_TUNE: usize = 0x507410;
const POST_LOADING: usize = 0x5078f0;
const POST_SITE: usize = 0x748d15;
const FADE_OUT_SITE: usize = 0x748c9a;
const DRAW_SITE: usize = 0x58ffcb;
static DRAW_CONTINUE: usize = DRAW_SITE + 5;

// Initialized under the loader lock, then used by the game thread only.
// Do not keep references to these flags across calls into the game.
static mut INSTALLED: bool = false;
static mut SAMP: bool = false;
static mut COLD: bool = false;
static mut SKIPPED: bool = false;
static mut LOADING_FINISHED: bool = false;
static mut PORTABLE_CALLED: bool = false;

/// Only called on the game thread after initialization.
pub(crate) unsafe fn samp_launch() -> bool {
    unsafe { SAMP }
}

fn portable_ready() -> bool {
    let module = win::module!("portablegta.asi");
    module != 0
        && target(GET_USER_FILES, JMP).is_some_and(|dest| win::image_memory(dest, 1, CODE, module))
}

unsafe fn portable_once(native: bool) {
    unsafe {
        if PORTABLE_CALLED || (!native && !portable_ready()) {
            return;
        }
        PORTABLE_CALLED = true;
        if !native {
            game::user_files();
        }
    }
}

unsafe extern "C" fn before_startup() -> i32 {
    unsafe {
        let ready = INSTALLED && portable_ready();
        let native = ready && target(SET_DIR, CALL) == Some(GET_USER_FILES);
        let original: unsafe extern "C" fn() -> i32 = transmute(SET_DIR);
        let native_cache = INSTALLED
            && !SAMP
            && target(SET_DIR, CALL) == Some(GET_USER_FILES)
            && matches_code(SET_DIR + 5, &[0xba, 0x60, 0x1a, 0xb7, 0])
            && game::native_user_files();
        let result = original();
        if !INSTALLED {
            return result;
        }
        if ready {
            portable_once(native);
        }
        if game::early_state() {
            COLD = target(POST_SITE, CALL) == Some(post_loading as *const () as usize);
            SAMP = SAMP || game::samp_loaded();
            if !SAMP {
                if native_cache && game::native_cache_matches_dir() {
                    sp::mark_native_path_ready();
                }
                // Leave SA:MP's state transition to the client.
                let state = AtomicU32::from_ptr(STATE as *mut u32);
                let _ = state.compare_exchange(0, 5, SeqCst, SeqCst);
            }
        }
        result
    }
}

fn disabled_fade_out() -> bool {
    matches_code(FADE_OUT_SITE, &[0x90; 5])
}

// RenderSplash has 0x18 bytes of locals and two pending cdecl arguments.
// The normal branch must reproduce MOV AL and leave the stack untouched.
#[unsafe(naked)]
unsafe extern "C" fn guard_splash_draw() {
    core::arch::naked_asm!(
        "cmp byte ptr [{skipped}], 0",
        "je 2f",
        "cmp byte ptr [{active}], 0",
        "jne 3f",
        "add esp, 0x20",
        "ret",
        "3:",
        "mov byte ptr [{skipped}], 0",
        "2:",
        "mov al, byte ptr [0xbab31c]",
        "jmp dword ptr [{resume}]",
        skipped = sym SKIPPED,
        active = const SCREEN_ACTIVE,
        resume = sym DRAW_CONTINUE,
    );
}

unsafe fn install_draw_guard() -> bool {
    let guard = guard_splash_draw as *const ();
    if target(DRAW_SITE, JMP) == Some(guard as usize) {
        return true;
    }
    // Arizona can restore all three Draw calls while textures are absent.
    // Intercept after its fade callback and before the first sprite access.
    matches_code(DRAW_CONTINUE, &[0x83, 0xc4, 0x08, 0x84, 0xc0])
        && unsafe { patch::apply(&[Patch::replace_load_al(DRAW_SITE, 0xbab31c, guard)]) }
}

unsafe extern "C" fn init_screen(start: i32, dont_fade: i32) {
    unsafe {
        SKIPPED = false;
        let original: unsafe extern "C" fn(i32, i32) = transmute(INIT_SCREEN);
        if !COLD {
            return original(start, dont_fade);
        }
        if !SAMP || read::<u8>(SCREEN_ACTIVE) != 0 {
            return;
        }
        let vorbis = win::module!("vorbisFile.dll");
        let hide = if vorbis == 0 {
            0
        } else {
            win::proc_address(vorbis, c"HideSplash")
        };
        if hide == 0 && !disabled_fade_out() {
            return;
        }
        if !install_draw_guard() {
            return original(start, dont_fade);
        }
        SKIPPED = true;
        if hide != 0 {
            let hide: unsafe extern "C" fn() = transmute(hide);
            hide();
        }
    }
}

unsafe extern "C" fn fade_in() {
    unsafe {
        if !COLD || read::<u8>(SCREEN_ACTIVE) != 0 {
            let original: unsafe extern "C" fn() = transmute(FADE_IN);
            original();
        }
    }
}

unsafe extern "C" fn fade_out() {
    unsafe {
        if COLD {
            portable_once(false);
        }
        if !COLD || read::<u8>(SCREEN_ACTIVE) != 0 {
            let original: unsafe extern "C" fn() = transmute(FADE_OUT);
            original();
        }
    }
}

unsafe extern "thiscall" fn start_tune(audio: usize) {
    unsafe {
        if !COLD {
            let original: unsafe extern "thiscall" fn(usize) = transmute(START_TUNE);
            return original(audio);
        }
        portable_once(false);
        COLD = false;
    }
}

// The frontend can leave the timer paused on page 42 after closing the menu.
unsafe fn resume_samp_startup() {
    const END_USER_PAUSE: usize = 0x561b00;
    unsafe {
        if read::<u32>(STATE) == 9
            && win::memory(game::MENU_ACTIVE, 1, win::READ)
            && win::memory(game::MENU_PAGE, 1, win::READ)
            && win::memory(game::USER_PAUSE, 1, win::WRITE)
            && read::<u8>(game::MENU_ACTIVE) == 0
            && read::<u8>(game::MENU_PAGE) == 42
            && read::<u8>(game::USER_PAUSE) == 1
            && matches_code(
                END_USER_PAUSE,
                &[0xc6, 0x05, 0x49, 0xcb, 0xb7, 0x00, 0x00, 0xc3],
            )
        {
            let resume: unsafe extern "C" fn() = transmute(END_USER_PAUSE);
            resume();
        }
    }
}

unsafe extern "thiscall" fn post_loading(audio: usize) {
    unsafe {
        let original: unsafe extern "thiscall" fn(usize) = transmute(POST_LOADING);
        original(audio);
        if !INSTALLED {
            return;
        }
        portable_once(false);
        // start_tune already consumed COLD. Only the first load may own this pause.
        let first_load = !LOADING_FINISHED;
        LOADING_FINISHED = true;
        COLD = false;
        // A launcher can load samp.dll after before_startup.
        SAMP = SAMP || game::samp_loaded();
        if SAMP {
            fade::install_samp();
            if first_load {
                resume_samp_startup();
            }
        }
    }
}

pub(crate) unsafe fn install() {
    unsafe {
        SAMP = launch::has_samp_arguments(win::GetCommandLineW()) || game::samp_loaded();
        let common = [
            Patch::call(0x748995, SET_DIR, before_startup as *const ()),
            Patch::call(0x748c23, INIT_SCREEN, init_screen as *const ()),
            Patch::call(0x748c2b, FADE_IN, fade_in as *const ()),
            Patch::call(0x748cf6, START_TUNE, start_tune as *const ()),
            Patch::call(POST_SITE, POST_LOADING, post_loading as *const ()),
            Patch::call(FADE_OUT_SITE, FADE_OUT, fade_out as *const ()),
        ];
        // Arizona may already have removed the last CALL. Preserve its bytes.
        INSTALLED = patch::apply(if SAMP && disabled_fade_out() {
            &common[..5]
        } else {
            &common
        });
        if !SAMP {
            sp::install();
            if INSTALLED {
                fade::install_save();
            }
        }
    }
}
