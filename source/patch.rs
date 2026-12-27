//! Checked five-byte x86 patches. Each group is installed as a transaction.
use crate::win::{self, CODE, IMAGE, PAGE, RWX, memory};
use core::ptr;

const MAX_PATCHES: usize = 6;
pub(crate) const CALL: u8 = 0xe8;
pub(crate) const JMP: u8 = 0xe9;
type Instruction = [u8; 5];

fn instruction(opcode: u8, operand: usize) -> Instruction {
    let [a, b, c, d] = operand.to_le_bytes();
    [opcode, a, b, c, d]
}

fn branch(site: usize, opcode: u8, target: usize) -> Instruction {
    instruction(opcode, target.wrapping_sub(site.wrapping_add(5)))
}

/// The caller must ensure the entire range is readable.
pub(crate) unsafe fn equal(address: usize, expected: &[u8]) -> bool {
    expected
        .iter()
        .enumerate()
        .all(|(i, &byte)| unsafe { ptr::read_volatile((address + i) as *const u8) == byte })
}

pub(crate) fn matches_code(site: usize, expected: &[u8]) -> bool {
    memory(site, expected.len(), CODE) && unsafe { equal(site, expected) }
}

pub(crate) fn target(site: usize, opcode: u8) -> Option<usize> {
    if !memory(site, 5, CODE) || unsafe { ptr::read_volatile(site as *const u8) } != opcode {
        return None;
    }
    let displacement = unsafe { ptr::read_unaligned((site + 1) as *const usize) };
    Some((site + 5).wrapping_add(displacement))
}

pub(crate) struct Patch {
    site: usize,
    original: Instruction,
    replacement: Instruction,
    owner: usize,
}

impl Patch {
    // All original CALL destinations are fixed except for the Mod Loader frontend.
    pub(crate) fn call(site: usize, original: usize, hook: *const ()) -> Self {
        Self {
            site,
            original: branch(site, CALL, original),
            replacement: branch(site, CALL, hook as usize),
            owner: IMAGE,
        }
    }

    pub(crate) fn replace_load_al(site: usize, address: usize, hook: *const ()) -> Self {
        Self {
            site,
            original: instruction(0xa0, address),
            replacement: branch(site, JMP, hook as usize),
            owner: IMAGE,
        }
    }

    pub(crate) fn with_owner(mut self, owner: usize) -> Self {
        self.owner = owner;
        self
    }

    fn valid(&self) -> bool {
        if self.site - self.page() > PAGE - 5 || !matches_code(self.site, &self.original) {
            return false;
        }
        let [opcode, a, b, c, d] = self.original;
        if opcode != CALL {
            return true;
        }
        let dest = (self.site + 5).wrapping_add(usize::from_le_bytes([a, b, c, d]));
        self.owner != 0 && win::image_memory(dest, 1, CODE, self.owner)
    }

    fn page(&self) -> usize {
        self.site & !(PAGE - 1)
    }

    unsafe fn write(&self, bytes: Instruction) {
        unsafe { ptr::write(self.site as *mut Instruction, bytes) };
    }
}

#[derive(Clone, Copy, Default)]
struct Page {
    address: usize,
    protection: u32,
    open: bool,
}

impl Page {
    unsafe fn open(&mut self, save: bool) -> bool {
        if self.open {
            return true;
        }
        let mut old = 0;
        self.open = unsafe { win::protect(self.address, RWX, &mut old) };
        if save && self.open {
            self.protection = old;
        }
        self.open
    }
}

fn close(pages: &mut [Page]) -> bool {
    let mut restored = true;
    for page in pages {
        if page.open {
            page.open = !unsafe { win::protect(page.address, page.protection, &mut 0) };
            restored &= !page.open;
        }
    }
    restored
}

fn flush(pages: &[Page]) -> bool {
    let mut ok = true;
    let process = win::current_process();
    for page in pages {
        ok &= win::flush(process, page.address);
    }
    ok
}

/// Hook addresses must be permanent and match the original ABI. Only the
/// frontend CALL can target a different module, whose owner is checked as well.
pub(crate) unsafe fn apply(patches: &[Patch]) -> bool {
    if patches.is_empty() || patches.len() > MAX_PATCHES {
        return false;
    }
    let mut pages = [Page::default(); MAX_PATCHES];
    let mut count = 0;
    for (index, patch) in patches.iter().enumerate() {
        let page = patch.page();
        if patches[..index]
            .iter()
            .any(|other| other.site.abs_diff(patch.site) < 5)
            || !patch.valid()
        {
            return false;
        }
        let Some(entry) = pages
            .iter_mut()
            .find(|p| p.address == page || p.address == 0)
        else {
            return false;
        };
        if entry.address == 0 {
            entry.address = page;
            count += 1;
        }
    }

    let Some(pages) = pages.get_mut(..count) else {
        return false;
    };
    if pages.iter_mut().all(|p| unsafe { p.open(true) })
        && patches
            .iter()
            .all(|p| unsafe { equal(p.site, &p.original) })
    {
        for p in patches {
            unsafe { p.write(p.replacement) };
        }
        if flush(pages) && close(pages) {
            return true;
        }

        // Do not undo someone else's later changes, even after a partial close.
        for page in pages.iter_mut() {
            if unsafe { page.open(false) } {
                for p in patches {
                    if p.page() == page.address && unsafe { equal(p.site, &p.replacement) } {
                        unsafe { p.write(p.original) };
                    }
                }
            }
        }
        if !flush(pages) {
            flush(pages);
        }
    }
    if !close(pages) {
        close(pages);
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relative_operands_wrap_in_both_directions() {
        assert_eq!(
            branch(0x748995, CALL, 0x538860),
            [0xe8, 0xc6, 0xfe, 0xde, 0xff]
        );
        assert_eq!(branch(0xffff_fffe, JMP, 5), [0xe9, 2, 0, 0, 0]);
        assert_eq!(instruction(0xa0, 0xbab31c), [0xa0, 0x1c, 0xb3, 0xba, 0]);
    }
}
