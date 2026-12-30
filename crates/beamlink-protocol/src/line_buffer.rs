use std::sync::Mutex;

/// Splits a byte stream into newline-delimited lines across arbitrary reads.
///
/// A pipe read returns whatever happens to be buffered: two lines written
/// back to back can arrive in one read, and one line can be cut across two.
/// Treating each read as one line drops every line in a merged read and both
/// halves of a split one. Behind a lock so a read handler can share it.
#[derive(Default)]
pub struct NewlineDelimitedBuffer {
    pending: Mutex<Vec<u8>>,
}

impl NewlineDelimitedBuffer {
    pub fn new() -> Self {
        Self::default()
    }

    /// Appends `data` and returns every line it completed, trimmed, with
    /// empty lines skipped. An unterminated tail stays buffered.
    pub fn append(&self, data: &[u8]) -> Vec<String> {
        let mut pending = self
            .pending
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        pending.extend_from_slice(data);
        let mut lines = Vec::new();
        while let Some(newline) = pending.iter().position(|byte| *byte == b'\n') {
            let line: Vec<u8> = pending.drain(..=newline).collect();
            if let Some(line) = decode(&line[..newline]) {
                lines.push(line);
            }
        }
        lines
    }

    /// Returns the unterminated tail once the stream has ended.
    pub fn flush(&self) -> Vec<String> {
        let mut pending = self
            .pending
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let tail = std::mem::take(&mut *pending);
        decode(&tail).into_iter().collect()
    }
}

/// Lossy UTF-8 (Swift `String(decoding:as:)`), trimmed of Unicode white
/// space and newlines. Rust's `trim` uses the Unicode White_Space set, which
/// equals Foundation's `whitespacesAndNewlines` (Zs + tab + U+000A-000D,
/// U+0085, U+2028/2029).
fn decode(bytes: &[u8]) -> Option<String> {
    let text = String::from_utf8_lossy(bytes);
    let line = text.trim();
    (!line.is_empty()).then(|| line.to_string())
}
