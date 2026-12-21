#![cfg_attr(not(test), no_std)]

#[cfg(not(all(target_arch = "x86", target_env = "msvc", target_os = "windows")))]
compile_error!("!0fastload requires i686-pc-windows-msvc");

mod fade;
mod game;
mod launch;
mod patch;
#[cfg(not(test))]
mod runtime;
mod slot;
mod sp;
mod startup;
mod win;

#[cfg(not(test))]
#[panic_handler]
fn panic(_: &core::panic::PanicInfo<'_>) -> ! {
    unsafe { core::arch::asm!("ud2", options(noreturn)) }
}

// Provide the MSVC entry symbol without exposing DllMain as a DLL export.
#[cfg(not(test))]
core::arch::global_asm!(
    ".globl _DllMain@12",
    ".set _DllMain@12, {entry}",
    entry = sym dll_main,
);

unsafe extern "system" fn dll_main(module: usize, reason: u32, _: usize) -> i32 {
    if reason == 1 {
        unsafe { win::DisableThreadLibraryCalls(module) };
        // GTA keeps the CALL targets for the lifetime of the process.
        if game::supported_host() && win::pin(module) {
            unsafe { startup::install() };
        }
    }
    1
}

#[cfg(test)]
#[test]
fn ignores_non_attach_notifications() {
    for reason in [0, 2, 3] {
        assert_eq!(unsafe { dll_main(0, reason, 0) }, 1);
    }
}
