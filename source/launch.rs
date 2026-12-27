//! Detect SA:MP switches without allocating or calling the CRT.

// 253 UTF-16 code units for the host, plus a two-character switch.
const MAX_ARGUMENT: usize = 255;

fn is_space(ch: u16) -> bool {
    ch == u16::from(b' ') || ch == u16::from(b'\t')
}

fn is_port(value: &[u8]) -> bool {
    let mut port = 0u32;
    for &ch in value {
        if !ch.is_ascii_digit() {
            return false;
        }
        port = port * 10 + u32::from(ch - b'0');
        if port > 65535 {
            return false;
        }
    }
    port != 0
}

// Slice equality at opt-level=z would otherwise import memcmp from the CRT.
fn is_localhost(value: &[u8]) -> bool {
    const LOCALHOST: &[u8; 9] = b"localhost";
    value.len() == LOCALHOST.len() && (0..LOCALHOST.len()).all(|i| value[i] == LOCALHOST[i])
}

fn is_host(value: &[u8], attached: bool) -> bool {
    if value.first() == Some(&b'-') {
        return false;
    }

    let bracketed = value.first() == Some(&b'[');
    if bracketed != (value.last() == Some(&b']')) {
        return false;
    }
    let mut name = false;
    let mut dotted = false;
    let mut colons = 0;
    for (i, &ch) in value.iter().enumerate() {
        match ch {
            b'a'..=b'z' | b'0'..=b'9' | 128.. => name = true,
            b'.' => dotted = true,
            b':' => colons += 1,
            b'-' | b'_' => {}
            b'[' if i == 0 => {}
            b']' if i + 1 == value.len() => {}
            _ => return false,
        }
    }
    // A bare attached name could be another switch such as -help.
    if colons != 0 || bracketed {
        // Reject malformed bracket/colon forms without restricting named hosts.
        let address = if bracketed {
            &value[1..value.len() - 1]
        } else {
            value
        };
        return colons >= 2
            && (address.iter().any(|&ch| ch != b':') || address.len() == 2)
            && !address.windows(3).any(|w| w.iter().all(|&ch| ch == b':'));
    }
    name && (!attached || dotted || is_localhost(value))
}

fn accepts(flag: u8, value: &[u8], attached: bool) -> bool {
    match flag {
        b'h' => is_host(value, attached),
        b'p' => is_port(value),
        _ => false,
    }
}

/// # Safety
/// A non-null pointer must reference a readable NUL-terminated UTF-16 string
/// that remains unchanged for the duration of this call.
pub(crate) unsafe fn has_samp_arguments(mut command_line: *const u16) -> bool {
    if command_line.is_null() {
        return false;
    }
    // Never call next after NUL. The last increment leaves a one-past pointer.
    let mut next = || unsafe {
        let ch = *command_line;
        command_line = command_line.add(1);
        ch
    };

    // argv[0] only toggles quotes, with no backslash escaping.
    let mut ch = next();
    let mut quoted = false;
    while ch != 0 && (quoted || !is_space(ch)) {
        quoted ^= ch == u16::from(b'"');
        ch = next();
    }
    if ch == 0 {
        return false;
    }

    let mut pending = 0;
    let mut buf = [0; MAX_ARGUMENT];
    while ch != 0 {
        while is_space(ch) {
            ch = next();
        }
        let mut len = 0;
        let mut quoted = false;
        let mut escaped = false;
        while ch != 0 && (quoted || !is_space(ch)) {
            if ch == u16::from(b'"') && !escaped {
                ch = next();
                if !quoted || ch != u16::from(b'"') {
                    quoted = !quoted;
                    continue;
                }
                // Inside quotes, "" produces one literal quote.
            }
            // A backslash run always leaves a slash or quote, both invalid.
            // Its parity still matters for finding the next argument.
            escaped = ch == u16::from(b'\\') && !escaped;
            if let Some(byte) = buf.get_mut(len) {
                // All non-ASCII code units have the same meaning in this grammar.
                *byte = (ch.min(128) as u8).to_ascii_lowercase();
            }
            len += 1;
            ch = next();
        }

        let Some(arg) = buf.get(..len) else {
            pending = 0;
            continue;
        };
        if accepts(pending, arg, false) {
            return true;
        }
        pending = 0;
        if let [b'-' | b'/', flag, value @ ..] = arg {
            if value.is_empty() {
                if matches!(flag, b'c' | b'd') {
                    return true;
                }
                pending = *flag;
            } else if accepts(*flag, value, true) {
                return true;
            }
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    fn detects(line: &str) -> bool {
        let wide: Vec<_> = line.encode_utf16().chain([0]).collect();
        unsafe { has_samp_arguments(wide.as_ptr()) }
    }

    #[test]
    fn skips_executable_and_matches_whole_switches() {
        assert!(!unsafe { has_samp_arguments(core::ptr::null()) });
        for line in [
            "",
            "-c",
            r#""a -d b.exe" -help"#,
            "game /debug -cc",
            "game\0 -c",
            "game -\u{163}",
        ] {
            assert!(!detects(line), "{line}");
        }
        for line in ["game -C", "game\t/d", r#""a b.exe" "-c""#, "game -h /D"] {
            assert!(detects(line), "{line}");
        }
    }

    #[test]
    fn validates_ports_and_hosts() {
        for arg in [
            "/P0001",
            "-p 65535",
            "-hHOST.net",
            "/hLoCaLhOsT",
            "-h [::1]",
            "-h ::",
            "-h [::]",
            "-h 2001:db8::1",
            "-h сервер",
        ] {
            assert!(detects(&format!("game {arg}")), "{arg}");
        }
        for arg in [
            "-p0",
            "-p -1",
            "-p65536",
            "-p 12a",
            "-h-foo.net",
            "-hhost",
            "-hlocalhost2",
            "-h ...",
            "-h []",
            "-h [::1",
            "-h ::1]",
            "-h ::::",
            "-h server:123",
            "-h [server]",
        ] {
            assert!(!detects(&format!("game {arg}")), "{arg}");
        }
    }

    #[test]
    fn preserves_quoted_argument_boundaries() {
        for arg in [
            r#"-h "" server"#,
            r#"-h "a""b""#,
            r#"-h "a\"b""#,
            r#""x\" -c""#,
            r#"-h "a\\""#,
        ] {
            assert!(!detects(&format!("game {arg}")), "{arg}");
        }
        for arg in [
            r#"-h"127.0.0.1""#,
            r#"-p "7"7"#,
            r#""x\\" -c"#,
            r#"-h "server"#,
        ] {
            assert!(detects(&format!("game {arg}")), "{arg}");
        }
    }

    #[test]
    fn rejects_overflow_without_losing_next_argument() {
        let arg = format!("game -h{}.ru", "я".repeat(250));
        assert!(detects(&arg));
        assert!(!detects(&format!("{arg}a")));
        assert!(detects(&format!("{arg}a -d")));
    }
}
