use crate::win;
use core::ffi::c_void;
use core::ptr::null_mut;
use core::sync::atomic::{AtomicU32, AtomicUsize, Ordering::Relaxed};

const MAX_PATH: usize = 260;
const FILE_NAME: &[u8] = b"!0fastload_lastslot.bin\0";
const MAX_PREFIX: usize = MAX_PATH - FILE_NAME.len();

type Handle = usize;
const INVALID_HANDLE_VALUE: Handle = usize::MAX;
const GENERIC_READ: u32 = 0x8000_0000;
const GENERIC_WRITE: u32 = 0x4000_0000;
const FILE_SHARE_READ: u32 = 1;
const FILE_SHARE_DELETE: u32 = 4;
const FILE_ATTRIBUTE_NORMAL: u32 = 0x80;
const CREATE_NEW: u32 = 1;
const OPEN_EXISTING: u32 = 3;
const MOVEFILE_REPLACE_EXISTING: u32 = 1;
const MOVEFILE_WRITE_THROUGH: u32 = 8;
const ERROR_ACCESS_DENIED: u32 = 5;
const ERROR_SHARING_VIOLATION: u32 = 32;
const ERROR_LOCK_VIOLATION: u32 = 33;
const ERROR_FILE_EXISTS: u32 = 80;

type OpenFile =
    unsafe extern "system" fn(*const u8, u32, u32, *mut c_void, u32, u32, Handle) -> Handle;

#[link(name = "kernel32")]
unsafe extern "system" {
    fn CreateFileA(
        name: *const u8,
        access: u32,
        share: u32,
        security: *mut c_void,
        creation: u32,
        flags: u32,
        template: Handle,
    ) -> Handle;
    fn ReadFile(
        file: Handle,
        data: *mut u8,
        len: u32,
        read: *mut u32,
        overlapped: *mut c_void,
    ) -> i32;
    fn WriteFile(
        file: Handle,
        data: *const u8,
        len: u32,
        written: *mut u32,
        overlapped: *mut c_void,
    ) -> i32;
    fn CloseHandle(file: Handle) -> i32;
    fn MoveFileExA(from: *const u8, to: *const u8, flags: u32) -> i32;
    fn DeleteFileA(path: *const u8) -> i32;
    fn GetCurrentProcessId() -> u32;
    fn GetLastError() -> u32;
    fn Sleep(ms: u32);
}

static OPEN_FILE: AtomicUsize = AtomicUsize::new(0);
static SEQUENCE: AtomicU32 = AtomicU32::new(0);

pub(crate) unsafe fn initialize(mod_loader: bool) {
    // Mod Loader can redirect even absolute paths through the ASI import table.
    let address = if mod_loader {
        let kernel = win::module!("kernel32.dll");
        if kernel == 0 {
            0
        } else {
            unsafe { win::proc_address(kernel, c"CreateFileA") }
        }
    } else {
        CreateFileA as *const () as usize
    };
    OPEN_FILE.store(address, Relaxed);
}

unsafe fn open(path: *const u8, access: u32, share: u32, creation: u32) -> Handle {
    let address = OPEN_FILE.load(Relaxed);
    if address == 0 {
        return INVALID_HANDLE_VALUE;
    }
    // Both branches in initialize resolve the same kernel32 signature.
    let create = unsafe { core::mem::transmute::<usize, OpenFile>(address) };
    unsafe {
        create(
            path,
            access,
            share,
            null_mut(),
            creation,
            FILE_ATTRIBUTE_NORMAL,
            0,
        )
    }
}

pub(crate) fn valid(slot: i32) -> bool {
    (0..8).contains(&slot)
}

fn hex(mut value: u32) -> [u8; 8] {
    let mut output = [0; 8];
    for digit in output.iter_mut().rev() {
        *digit = b"0123456789abcdef"[(value & 15) as usize];
        value >>= 4;
    }
    output
}

#[repr(C)]
struct TempName {
    tag: [u8; 5],
    process: [u8; 8],
    dot: u8,
    sequence: [u8; 8],
    nul: u8,
}

const _: () = assert!(size_of::<TempName>() <= FILE_NAME.len());

pub(crate) struct SlotPath {
    path: [u8; MAX_PATH],
    prefix: usize,
}

impl SlotPath {
    /// The getter must supply a readable NUL-terminated ANSI path. Query each
    /// region before reading it; a mod may return an invalid or short buffer.
    pub(crate) unsafe fn new(base: *const u8) -> Option<Self> {
        if base.is_null() {
            return None;
        }
        let mut bytes = [0; MAX_PREFIX + 1];
        let mut offset = 0;
        while offset < bytes.len() {
            let address = (base as usize).checked_add(offset)?;
            let chunk = win::readable_bytes(address).min(bytes.len() - offset);
            if chunk == 0 {
                return None;
            }
            for i in offset..offset + chunk {
                let byte = unsafe { core::ptr::read_volatile((base as usize + i) as *const u8) };
                if byte == 0 {
                    return Self::from_prefix(&bytes[..i]);
                }
                bytes[i] = byte;
            }
            offset += chunk;
        }
        None
    }

    fn from_prefix(base: &[u8]) -> Option<Self> {
        let prefix = base.len();
        if prefix == 0 || prefix > MAX_PREFIX {
            return None;
        }
        let mut result = Self {
            path: [0; MAX_PATH],
            prefix,
        };
        result.path[..prefix].copy_from_slice(base);
        if !matches!(base[prefix - 1], b'/' | b'\\') {
            if prefix == MAX_PREFIX {
                return None;
            }
            result.path[prefix] = b'\\';
            result.prefix += 1;
        }
        result.path[result.prefix..result.prefix + FILE_NAME.len()].copy_from_slice(FILE_NAME);
        Some(result)
    }

    pub(crate) fn is_absolute(&self) -> bool {
        let path = &self.path[..self.prefix];
        matches!(path, [drive, b':', b'\\' | b'/', ..] if drive.is_ascii_alphabetic())
            || matches!(path, [b'\\', b'\\', rest @ ..] if !rest.is_empty())
    }

    pub(crate) fn read(&self) -> Option<u8> {
        unsafe {
            let file = open(
                self.path.as_ptr(),
                GENERIC_READ,
                FILE_SHARE_READ | FILE_SHARE_DELETE,
                OPEN_EXISTING,
            );
            if file == INVALID_HANDLE_VALUE {
                return None;
            }
            let mut data = [0; 2];
            let mut size = 0;
            let ok = ReadFile(file, data.as_mut_ptr(), 2, &mut size, null_mut());
            CloseHandle(file);
            (ok != 0 && size == 1 && valid(data[0].into())).then_some(data[0])
        }
    }

    pub(crate) fn write(&self, slot: u8) {
        // Re-selecting the same slot needs no temporary file or forced disk sync.
        if !valid(slot.into()) || self.read() == Some(slot) {
            return;
        }
        let mut temporary = self.path;
        let process = hex(unsafe { GetCurrentProcessId() });
        for _ in 0..3 {
            let sequence = SEQUENCE.fetch_add(1, Relaxed).wrapping_add(1);
            // The temporary name fits where new() placed the NUL-terminated marker name.
            unsafe {
                temporary
                    .as_mut_ptr()
                    .add(self.prefix)
                    .cast::<TempName>()
                    .write(TempName {
                        tag: *b"!0fl.",
                        process,
                        dot: b'.',
                        sequence: hex(sequence),
                        nul: 0,
                    });
                let file = open(temporary.as_ptr(), GENERIC_WRITE, 0, CREATE_NEW);
                if file != INVALID_HANDLE_VALUE {
                    let mut written = 0;
                    let ok = WriteFile(file, &slot, 1, &mut written, null_mut());
                    let closed = CloseHandle(file);
                    if ok != 0 && closed != 0 && written == 1 && self.replace(temporary.as_ptr()) {
                        return;
                    }
                    DeleteFileA(temporary.as_ptr());
                    return;
                }
                if GetLastError() != ERROR_FILE_EXISTS {
                    return;
                }
            }
        }
    }

    unsafe fn replace(&self, temporary: *const u8) -> bool {
        for attempt in 0..3 {
            if unsafe {
                MoveFileExA(
                    temporary,
                    self.path.as_ptr(),
                    MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
                )
            } != 0
            {
                return true;
            }
            // A concurrent replacement can also yield ACCESS_DENIED.
            if attempt == 2
                || !matches!(
                    unsafe { GetLastError() },
                    ERROR_SHARING_VIOLATION | ERROR_LOCK_VIOLATION | ERROR_ACCESS_DENIED
                )
            {
                break;
            }
            unsafe { Sleep(1) };
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn userfiles_path() {
        for (base, expected) in [(c"x", c"x\\"), (c"x\\", c"x\\"), (c"x/", c"x/")] {
            let path = unsafe { SlotPath::new(base.as_ptr().cast()) }.unwrap();
            assert_eq!(&path.path[..path.prefix], expected.to_bytes());
            assert_eq!(
                &path.path[path.prefix..path.prefix + FILE_NAME.len()],
                FILE_NAME
            );
        }
        assert!(unsafe { SlotPath::new(core::ptr::null()) }.is_none());
        assert!(unsafe { SlotPath::new(c"".as_ptr().cast()) }.is_none());
    }

    #[test]
    fn userfiles_length_limit() {
        let mut base = [b'x'; MAX_PREFIX + 1];
        assert!(unsafe { SlotPath::new(base.as_ptr()) }.is_none());
        base[MAX_PREFIX] = 0;
        assert!(unsafe { SlotPath::new(base.as_ptr()) }.is_none());
        for end in [0, b'/', b'\\'] {
            base[MAX_PREFIX - 1] = end;
            let path = unsafe { SlotPath::new(base.as_ptr()) }.unwrap();
            assert_eq!(path.prefix, MAX_PREFIX);
            assert_eq!(&path.path[MAX_PREFIX..], FILE_NAME);
        }
    }

    #[test]
    fn inaccessible_path_boundary() {
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn VirtualAlloc(address: usize, size: usize, kind: u32, protect: u32) -> usize;
            fn VirtualFree(address: usize, size: usize, kind: u32) -> i32;
        }
        unsafe {
            let allocation = VirtualAlloc(0, win::PAGE * 2, 0x3000, 4);
            assert_ne!(allocation, 0);
            let mut old = 0;
            assert!(win::protect(allocation + win::PAGE, 1, &mut old)); // PAGE_NOACCESS
            let last = (allocation + win::PAGE - 2) as *mut u8;
            last.write(b'x');
            last.add(1).write(0);
            assert!(SlotPath::new(last).is_some());
            last.add(1).write(b'y');
            assert!(SlotPath::new(last).is_none());
            assert!(SlotPath::new(last.add(2)).is_none());
            assert_ne!(VirtualFree(allocation, 0, 0x8000), 0);
        }
    }

    #[test]
    fn marker_roundtrip_and_same_slot() {
        let directory = std::path::PathBuf::from(format!(
            "fastload-test-{}-{}",
            std::process::id(),
            SEQUENCE.fetch_add(1, Relaxed)
        ));
        std::fs::create_dir(&directory).unwrap();
        let base = std::ffi::CString::new(directory.to_str().unwrap()).unwrap();
        let marker = directory.join("!0fastload_lastslot.bin");
        unsafe { initialize(false) };
        let path = unsafe { SlotPath::new(base.as_ptr().cast()) }.unwrap();
        assert_eq!(path.read(), None);
        path.write(5);
        assert_eq!(path.read(), Some(5));
        let modified = std::fs::metadata(&marker).unwrap().modified().unwrap();
        path.write(5);
        assert_eq!(
            std::fs::metadata(&marker).unwrap().modified().unwrap(),
            modified
        );
        path.write(8);
        assert_eq!(path.read(), Some(5));
        path.write(2);
        assert_eq!(std::fs::read(&marker).unwrap(), [2]);
        std::fs::write(&marker, [2, 0]).unwrap();
        assert_eq!(path.read(), None);
        assert_eq!(std::fs::read_dir(&directory).unwrap().count(), 1);
        std::fs::remove_file(marker).unwrap();
        std::fs::remove_dir(directory).unwrap();
    }

    #[test]
    fn absolute_path_detection() {
        for base in [b"C:\\profiles".as_slice(), b"d:/foo", b"\\\\server\\share"] {
            assert!(SlotPath::from_prefix(base).unwrap().is_absolute());
        }
        for base in [b"data".as_slice(), b"C:data", b"\\data", b"."] {
            assert!(!SlotPath::from_prefix(base).unwrap().is_absolute());
        }
    }

    #[test]
    fn slots_and_suffix() {
        for slot in [i32::MIN, -1, 8, 256, i32::MAX] {
            assert!(!valid(slot));
        }
        assert!((0..8).all(valid));
        assert_eq!(hex(0x01abcdef), *b"01abcdef");
        assert_eq!(hex(1), *b"00000001");
    }
}
