use crate::game::{read, write};
use crate::patch::{self, CALL, Patch, equal, matches_code, target};
use crate::win::{READ, WRITE, memory};
use crate::{sp, startup};
use core::mem::transmute;

const CAMERA: usize = 0xb6f028;
const DURATION: usize = CAMERA + 0xc04;
const DIRECTION: usize = CAMERA + 0xc30;
const CAMERA_FADE: usize = 0x50ac20;
type CameraFade = unsafe extern "thiscall" fn(usize, f32, i16);

fn camera_ready() -> bool {
    memory(DURATION, 4, WRITE) && memory(DIRECTION, 2, READ)
}

// SA:MP MAIN: WAIT 500, DO_FADE 1000 1, GOTO 0xC6A2.
const WAIT: usize = 0xa55fe2;
const WAIT_COMMAND: &[u8] = &[1, 0, 5, 0xf4, 1];
const FADE: usize = WAIT + WAIT_COMMAND.len();
const FADE_SEQUENCE: &[u8] = &[0x6a, 1, 5, 0xe8, 3, 4, 1, 2, 0, 1, 0xa2, 0xc6, 0, 0];
static mut PENDING: bool = false;
static mut WAIT_SHORTENED: bool = false;
static mut SAMP_INSTALLED: bool = false;

unsafe fn restore_wait() {
    unsafe {
        if WAIT_SHORTENED
            && memory(WAIT, WAIT_COMMAND.len() + FADE_SEQUENCE.len(), READ)
            && equal(WAIT, &[1, 0, 5, 0, 0])
            && equal(FADE, FADE_SEQUENCE)
            && memory(WAIT + 3, 2, WRITE)
        {
            core::ptr::write_unaligned((WAIT + 3) as *mut u16, 500);
        }
        WAIT_SHORTENED = false;
    }
}

unsafe extern "fastcall" fn script_fade(camera: usize, next: usize, seconds: f32, direction: i16) {
    unsafe {
        let original: CameraFade = transmute(CAMERA_FADE);
        original(camera, seconds, direction);
        if !PENDING || camera != CAMERA || next != FADE + 7 || seconds != 1.0 || direction != 1 {
            return;
        }
        PENDING = false;
        restore_wait();
        if camera_ready()
            && memory(FADE, FADE_SEQUENCE.len(), READ)
            && read::<f32>(DURATION) == seconds
            && read::<u16>(DIRECTION) == 1
            && equal(FADE, FADE_SEQUENCE)
        {
            write(DURATION, 0.0f32);
        }
    }
}

// DO_FADE keeps CRunningScript in ESI. Pass its advanced instruction
// pointer in EDX, preserving ECX (camera) and both thiscall stack arguments.
#[unsafe(naked)]
unsafe extern "thiscall" fn script_fade_with_opcode(_: usize, _: f32, _: i16) {
    core::arch::naked_asm!("mov edx, [esi + 0x14]", "jmp {}", sym script_fade);
}

pub(crate) unsafe fn install_samp() {
    let camera_operand = &[0xb9, 0x28, 0xf0, 0xb6, 0x00, 0xd9, 0x1c, 0x24];
    unsafe {
        if SAMP_INSTALLED
            || !memory(WAIT, WAIT_COMMAND.len() + FADE_SEQUENCE.len(), READ)
            || !equal(WAIT, WAIT_COMMAND)
            || !equal(FADE, FADE_SEQUENCE)
            || !matches_code(0x47c7e3, camera_operand)
            || !camera_ready()
            || !patch::apply(&[Patch::call(
                0x47c7eb,
                CAMERA_FADE,
                script_fade_with_opcode as *const (),
            )])
        {
            return;
        }
        SAMP_INSTALLED = true;
        PENDING = true;
        // Arizona needs the original delay while streaming the login scene.
        if crate::win::module!("arizona.asi") == 0
            && memory(WAIT, WAIT_COMMAND.len(), READ)
            && equal(WAIT, WAIT_COMMAND)
            && memory(WAIT + 3, 2, WRITE)
        {
            core::ptr::write_unaligned((WAIT + 3) as *mut u16, 0);
            WAIT_SHORTENED = true;
        }
    }
}

const CLOCK_PENDING: usize = 0xc16edc;
const FADE_PENDING: usize = CLOCK_PENDING + 1;
const RESTART: usize = 0x53c680;
const PROCESS_FADE: usize = 0x50b5d0;
const PROCESS_MUSIC: usize = 0x50b6d0;

unsafe extern "C" fn restart_from_save() {
    unsafe {
        let had_clock = read::<u8>(CLOCK_PENDING) != 0;
        let original: unsafe extern "C" fn() = transmute(RESTART);
        original();
        if had_clock || startup::samp_launch() || sp::is_samp_now() {
            return;
        }
        // Only consume the stock immediate black request. Scripts can replace it.
        if read::<u8>(CLOCK_PENDING) != 1
            || read::<u8>(FADE_PENDING) != 1
            || read::<f32>(DURATION) != 0.0
            || read::<u16>(DIRECTION) != 0
            || target(0x53e664, CALL) != Some(CAMERA_FADE)
            || target(0x53e66e, CALL) != Some(PROCESS_FADE)
            || target(0x53e678, CALL) != Some(PROCESS_MUSIC)
        {
            return;
        }
        write(CLOCK_PENDING, 0u8);
        write(FADE_PENDING, 0u8);
        // Keep the stock music envelope, reveal the world on the next frame.
        let fade: CameraFade = transmute(CAMERA_FADE);
        let process: unsafe extern "thiscall" fn(usize) = transmute(PROCESS_FADE);
        let music: unsafe extern "thiscall" fn(usize) = transmute(PROCESS_MUSIC);
        fade(CAMERA, 3.0, 1);
        write(DURATION, 0.0f32);
        process(CAMERA);
        music(CAMERA);
    }
}

pub(crate) unsafe fn install_save() {
    if memory(CLOCK_PENDING, 2, WRITE) && camera_ready() {
        unsafe {
            patch::apply(&[Patch::call(
                0x748e09,
                RESTART,
                restart_from_save as *const (),
            )])
        };
    }
}
