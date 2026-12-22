//! Executor helpers shared by tools: output truncation and bounded file reads.

/// Truncates long tool output for the model: keeps the head and tail with a
/// clear elision marker so the model knows content was cut.
pub fn truncate_output(s: &str, max_chars: usize) -> String {
    let total = s.chars().count();
    if total <= max_chars {
        return s.to_string();
    }
    let head_len = max_chars * 2 / 3;
    let tail_len = max_chars - head_len;
    let head_end = s
        .char_indices()
        .nth(head_len)
        .map(|(i, _)| i)
        .unwrap_or(s.len());
    let tail_start = s
        .char_indices()
        .nth(total.saturating_sub(tail_len))
        .map(|(i, _)| i)
        .unwrap_or(s.len());
    format!(
        "{}\n… [truncated {} chars] …\n{}",
        &s[..head_end],
        total.saturating_sub(head_len + tail_len),
        &s[tail_start..]
    )
}

/// Returns true if the filename stem is a Windows reserved DOS device name
/// (`CON`, `PRN`, `AUX`, `NUL`, `COM1`-`COM9`, `LPT1`-`LPT9`, plus the
/// `CONIN$`/`CONOUT$` console handles that Win32 `CreateFileW` special-cases
/// regardless of path prefix).
pub fn is_windows_reserved_name(name: &str) -> bool {
    let stem = name
        .trim_end_matches(['.', ' '])
        .split('.')
        .next()
        .unwrap_or("")
        .to_ascii_uppercase();
    matches!(
        stem.as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "CONIN$"
            | "CONOUT$"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    )
}

fn read_bounded_bytes(path: &std::path::Path, max_bytes: u64) -> std::io::Result<(Vec<u8>, bool)> {
    use std::io::Read;
    // Reserved device names are a Windows-only hazard (`CON`, `CONIN$`, …);
    // on Unix `aux.rs` and friends are legal files. NUL-bytes are still
    // rejected by the permission layer on every platform.
    if cfg!(windows)
        && let Some(name) = path.file_name().and_then(|n| n.to_str())
        && is_windows_reserved_name(name)
    {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "refusing to open reserved device name",
        ));
    }
    let mut file = std::fs::File::open(path)?;
    let meta = file.metadata()?;
    if !meta.is_file() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            if meta.is_dir() {
                "path is a directory"
            } else {
                "path is not a regular file"
            },
        ));
    }
    let limit = max_bytes.saturating_add(1);
    let mut buf = Vec::new();
    let mut chunk = [0u8; 64 * 1024];
    let mut read = 0u64;
    loop {
        if read >= limit {
            break;
        }
        let want = ((limit - read).min(chunk.len() as u64)) as usize;
        let n = file.read(&mut chunk[..want])?;
        if n == 0 {
            break;
        }
        read += n as u64;
        buf.extend_from_slice(&chunk[..n]);
    }
    let truncated = read > max_bytes;
    if truncated {
        buf.truncate(max_bytes as usize);
    }
    Ok((buf, truncated))
}

/// Reads a file into a string, bounded to `max_bytes` (reads at most
/// `max_bytes + 1` so oversized files are detectable). Walks back up to 3 bytes
/// on truncation so valid UTF-8 is not split mid-codepoint.
#[cfg(test)]
pub fn read_bounded(path: &std::path::Path, max_bytes: u64) -> std::io::Result<(String, bool)> {
    let (mut buf, truncated) = read_bounded_bytes(path, max_bytes)?;
    if truncated {
        // Walk back up to 3 bytes if truncation cut a multi-byte UTF-8 sequence.
        for back in 0..=3usize {
            let len = buf.len().saturating_sub(back);
            if std::str::from_utf8(&buf[..len]).is_ok() {
                buf.truncate(len);
                break;
            }
        }
    }
    // Lossy decode is intentional here: binary file content must not abort read-only tools.
    Ok((String::from_utf8_lossy(&buf).into_owned(), truncated))
}

/// Reads a file requiring strict UTF-8 (no silent corruption of UTF-16/binary files).
pub fn read_bounded_strict_utf8(
    path: &std::path::Path,
    max_bytes: u64,
) -> std::io::Result<(String, bool)> {
    let (buf, truncated) = read_bounded_bytes(path, max_bytes)?;
    if truncated {
        return Ok((String::new(), true));
    }
    if buf.contains(&0) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "file appears to be binary or UTF-16 (contains NUL bytes)",
        ));
    }
    let text = String::from_utf8(buf).map_err(|_| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "file is not valid UTF-8; refusing to edit to avoid corrupting encoding",
        )
    })?;
    Ok((text, false))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn truncation_keeps_head_and_tail() {
        let s = "abcdefghij";
        let out = truncate_output(s, 9);
        assert!(out.contains("abcdef"));
        assert!(out.contains("hij"));
        assert!(out.contains("j"));
        assert!(out.contains("truncated"));
        assert_eq!(truncate_output("short", 100), "short");
    }

    #[test]
    fn bounded_read_detects_truncation() {
        let dir = std::env::temp_dir().join(format!(
            "utter-exec-{}-{}",
            std::process::id(),
            crate::harness::test_unique_id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("bounded.txt");
        std::fs::write(&p, "0123456789").unwrap();
        let (s, trunc) = read_bounded(&p, 5).unwrap();
        assert_eq!(s, "01234");
        assert!(trunc);
        let (s2, trunc2) = read_bounded(&p, 100).unwrap();
        assert_eq!(s2, "0123456789");
        assert!(!trunc2);
    }

    #[test]
    fn reserved_names_include_console_handles() {
        assert!(is_windows_reserved_name("CON"));
        assert!(is_windows_reserved_name("aux.rs"));
        assert!(is_windows_reserved_name("lpt9.txt."));
        // `CONIN$`/`CONOUT$` are special-cased by CreateFileW even with
        // extensions or path prefixes.
        assert!(is_windows_reserved_name("CONIN$"));
        assert!(is_windows_reserved_name("conout$.txt"));
        assert!(!is_windows_reserved_name("CONSOLE"));
        assert!(!is_windows_reserved_name("CONIN$1"));
        assert!(!is_windows_reserved_name("CONN"));
    }
}
