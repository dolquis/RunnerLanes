//! Redaction of registered secrets and a check that reports leaks by position.
//!
//! Redaction is a second line of defense. Replies and diagnostics should carry
//! bounded reason codes, so that no free text needs cleaning in the first place.
//!
//! A registered value is found as is, in base64 (standard and URL-safe, at any
//! alignment), percent-encoded and JSON-escaped. Each line of a multi-line value
//! is also matched alone. Other forms pass through: hexadecimal, UTF-16, wrapped
//! base64, compressed, encrypted or hashed data, and fragments of a value. Up to
//! one base64 character on each side of a match can remain. Process memory is
//! not cleared, so a memory dump can still contain secrets.

use std::fmt;
use std::io::{self, Write};

/// Text that replaces a secret.
pub const MARKER: &str = "[redacted]";

// A stream that stops inside a secret ends with the start of a pattern.
// Shorter endings are too common in ordinary text to remove.
const MIN_FRAGMENT: usize = 4;

/// A value that must not appear in any output.
pub struct Secret(Vec<u8>);

/// The value is too short to be replaced without damaging unrelated text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SecretTooShort;

impl Secret {
    pub const MIN_LEN: usize = 8;

    pub fn new(value: impl Into<Vec<u8>>) -> Result<Self, SecretTooShort> {
        let value = value.into();
        if value.len() < Self::MIN_LEN {
            return Err(SecretTooShort);
        }
        Ok(Self(value))
    }

    /// Return the value for the one call that needs it.
    pub fn expose(&self) -> &[u8] {
        &self.0
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Secret({MARKER})")
    }
}

impl fmt::Display for SecretTooShort {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "a secret needs at least {} bytes", Secret::MIN_LEN)
    }
}

impl std::error::Error for SecretTooShort {}

/// Where a secret was found. The value itself is never included.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Leak<'a> {
    pub sink: &'a str,
    pub offset: usize,
}

/// Finds and replaces registered secrets. It holds their values, so it has no
/// `Debug` implementation.
pub struct Redactor {
    patterns: Vec<Vec<u8>>,
    longest: usize,
}

impl Redactor {
    pub fn new<'a>(secrets: impl IntoIterator<Item = &'a Secret>) -> Self {
        let mut patterns = Vec::new();
        for secret in secrets {
            add_forms(&secret.0, &mut patterns);
            for line in secret.0.split(|byte| matches!(byte, b'\r' | b'\n')) {
                if line.len() >= Secret::MIN_LEN && line.len() < secret.0.len() {
                    add_forms(line, &mut patterns);
                }
            }
        }
        // Longest first, so the first match at a position covers the most text.
        patterns.sort_by(|a, b| b.len().cmp(&a.len()).then_with(|| a.cmp(b)));
        patterns.dedup();
        let longest = patterns.first().map_or(0, Vec::len);
        Self { patterns, longest }
    }

    /// Replace every secret in a complete text.
    pub fn redact(&self, text: &[u8]) -> Vec<u8> {
        let mut state = Pending {
            buffer: text.to_vec(),
            ..Pending::default()
        };
        state.finish(self)
    }

    /// Wrap an output that receives text in arbitrary pieces.
    pub fn writer<W: Write>(&self, output: W) -> RedactingWriter<'_, W> {
        RedactingWriter {
            redactor: self,
            state: Pending::default(),
            output,
        }
    }

    /// Report the first secret in each named output.
    pub fn scan<'a>(&self, sinks: &[(&'a str, &[u8])]) -> Vec<Leak<'a>> {
        sinks
            .iter()
            .filter_map(|&(sink, text)| self.find(text).map(|offset| Leak { sink, offset }))
            .collect()
    }

    pub(crate) fn find(&self, text: &[u8]) -> Option<usize> {
        (0..text.len()).find(|&start| self.match_len(&text[start..]).is_some())
    }

    fn match_len(&self, text: &[u8]) -> Option<usize> {
        self.patterns
            .iter()
            .find(|pattern| text.starts_with(pattern))
            .map(Vec::len)
    }

    fn is_fragment(&self, tail: &[u8]) -> bool {
        tail.len() >= MIN_FRAGMENT && self.patterns.iter().any(|p| p.starts_with(tail))
    }
}

/// Redacts a stream, including secrets split across writes.
///
/// The end of the stream is held back until it cannot be part of a secret.
/// Call [`finish`](Self::finish) when the stream ends for any reason.
/// Dropping the writer discards the held text.
#[must_use = "call finish to write the held text"]
pub struct RedactingWriter<'a, W> {
    redactor: &'a Redactor,
    state: Pending,
    output: W,
}

impl<W: Write> RedactingWriter<'_, W> {
    /// Write the held text and return the output. An ending that could be the
    /// start of a secret is replaced.
    pub fn finish(mut self) -> io::Result<W> {
        let rest = self.state.finish(self.redactor);
        self.output.write_all(&rest)?;
        self.output.flush()?;
        Ok(self.output)
    }
}

impl<W: Write> Write for RedactingWriter<'_, W> {
    fn write(&mut self, text: &[u8]) -> io::Result<usize> {
        self.state.buffer.extend_from_slice(text);
        let held = self.redactor.longest.saturating_sub(1);
        let ready = self.state.buffer.len().saturating_sub(held);
        let clean = self.state.take(ready, self.redactor);
        self.output.write_all(&clean)?;
        Ok(text.len())
    }

    /// Flush the output. Held text stays held.
    fn flush(&mut self) -> io::Result<()> {
        self.output.flush()
    }
}

#[derive(Default)]
struct Pending {
    buffer: Vec<u8>,
    // Leading bytes of the buffer that belong to a secret already found.
    covered: usize,
    // The last byte taken was part of a secret, so its marker is written.
    marked: bool,
}

impl Pending {
    // Overlapping and adjacent secrets share one marker.
    fn take(&mut self, count: usize, redactor: &Redactor) -> Vec<u8> {
        let mut clean = Vec::with_capacity(count);
        for index in 0..count {
            if let Some(len) = redactor.match_len(&self.buffer[index..]) {
                self.covered = self.covered.max(index + len);
            }
            if index >= self.covered {
                self.marked = false;
                clean.push(self.buffer[index]);
            } else if !self.marked {
                self.marked = true;
                clean.extend_from_slice(MARKER.as_bytes());
            }
        }
        self.buffer.drain(..count);
        self.covered = self.covered.saturating_sub(count);
        clean
    }

    fn finish(&mut self, redactor: &Redactor) -> Vec<u8> {
        let len = self.buffer.len();
        let tail = len.saturating_sub(redactor.longest);
        let cut = (tail..len).find(|&start| redactor.is_fragment(&self.buffer[start..]));
        let mut clean = self.take(cut.unwrap_or(len), redactor);
        if cut.is_some() && !self.marked {
            clean.extend_from_slice(MARKER.as_bytes());
        }
        self.buffer.clear();
        clean
    }
}

fn add_forms(value: &[u8], patterns: &mut Vec<Vec<u8>>) {
    patterns.push(value.to_vec());
    for last in [b"+/", b"-_"] {
        patterns.extend((0..3).map(|shift| base64_core(value, shift, last)));
    }
    patterns.push(percent(value, b"0123456789ABCDEF"));
    patterns.push(percent(value, b"0123456789abcdef"));
    patterns.push(json(value, false));
    patterns.push(json(value, true));
}

// Encode the value as it appears after `shift` unknown bytes, and keep only the
// characters that depend on the value alone.
fn base64_core(value: &[u8], shift: usize, last: &[u8; 2]) -> Vec<u8> {
    let mut bytes = vec![0; shift];
    bytes.extend_from_slice(value);
    let first = (shift * 8).div_ceil(6);
    let end = bytes.len() * 8 / 6;
    (first..end)
        .map(|index| {
            let bit = index * 6;
            let high = u16::from(bytes[bit / 8]) << 8;
            let low = u16::from(bytes.get(bit / 8 + 1).copied().unwrap_or(0));
            let digit = ((high | low) >> (10 - bit % 8)) as u8 & 0x3f;
            match digit {
                0..=25 => b'A' + digit,
                26..=51 => b'a' + digit - 26,
                52..=61 => b'0' + digit - 52,
                _ => last[usize::from(digit - 62)],
            }
        })
        .collect()
}

fn percent(value: &[u8], digits: &[u8; 16]) -> Vec<u8> {
    let mut text = Vec::new();
    for &byte in value {
        if byte.is_ascii_alphanumeric() || b"-._~".contains(&byte) {
            text.push(byte);
        } else {
            let (high, low) = (usize::from(byte >> 4), usize::from(byte & 15));
            text.extend([b'%', digits[high], digits[low]]);
        }
    }
    text
}

fn json(value: &[u8], escape_slash: bool) -> Vec<u8> {
    let mut text = Vec::new();
    for &byte in value {
        match byte {
            b'"' | b'\\' => text.extend([b'\\', byte]),
            b'/' if escape_slash => text.extend(b"\\/"),
            b'\n' => text.extend(b"\\n"),
            b'\r' => text.extend(b"\\r"),
            b'\t' => text.extend(b"\\t"),
            0..=0x1f => text.extend(format!("\\u{byte:04x}").bytes()),
            _ => text.push(byte),
        }
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    fn redactor(values: &[&str]) -> Redactor {
        let secrets: Vec<_> = values.iter().map(|v| Secret::new(*v).unwrap()).collect();
        Redactor::new(&secrets)
    }

    fn clean(values: &[&str], text: &str) -> String {
        String::from_utf8(redactor(values).redact(text.as_bytes())).unwrap()
    }

    #[test]
    fn encoded_forms_are_replaced() {
        let letters = "m".repeat(12);
        let slashes = "/".repeat(12);
        let quotes = "\"".repeat(12);
        let mixed = "/\"".repeat(6);
        let bells = "\u{7}".repeat(12);
        // Expected encodings are written out, not taken from the encoder.
        for (value, text) in [
            (&letters, "m".repeat(12)),
            (&letters, "bW1t".repeat(4)),
            (&slashes, "%2F".repeat(12)),
            (&slashes, "%2f".repeat(12)),
            (&slashes, "\\/".repeat(12)),
            (&quotes, "\\\"".repeat(12)),
            (&mixed, "/\\\"".repeat(6)),
            (&bells, "\\u0007".repeat(12)),
        ] {
            assert_eq!(clean(&[value], &format!("a {text} b")), "a [redacted] b");
        }
    }

    #[test]
    fn base64_is_found_at_every_alignment_and_in_both_alphabets() {
        // The prefixes "x", "xy" and "xyz" shift the value by one, two and
        // three bytes. Only characters that mix in a neighbor may remain.
        let m = "m".repeat(12);
        for (text, expected) in [
            ("eG1tbW1tbW1tbW1tbW0=", "eG[redacted]0="),
            ("eHltbW1tbW1tbW1tbW1t", "eHl[redacted]"),
            ("eHl6bW1tbW1tbW1tbW1t", "eHl6[redacted]"),
        ] {
            assert_eq!(clean(&[&m], text), expected);
        }
        let bytes = Secret::new(vec![0xfb; 12]).unwrap();
        for text in ["+/v7".repeat(4), "-_v7".repeat(4)] {
            let text = Redactor::new([&bytes]).redact(text.as_bytes());
            assert_eq!(text, MARKER.as_bytes());
        }
    }

    #[test]
    fn overlapping_secrets_leave_no_remainder() {
        let (left, right) = ("aaaabbbb", "bbbbcccc");
        assert_eq!(clean(&[left, right], "-aaaabbbbcccc-"), "-[redacted]-");
        assert_eq!(
            clean(&[left, right], "aaaabbbb bbbbcccc"),
            "[redacted] [redacted]"
        );
        assert_eq!(clean(&["aaaaaaaa"], &"a".repeat(30)), MARKER);
        // The inner secret ends first and must not expose the rest.
        let nested = ["xxbbbbbbbbyy", "bbbbbbbb"];
        assert_eq!(clean(&nested, "xxbbbbbbbbyy end"), "[redacted] end");
    }

    #[test]
    fn lines_of_a_long_value_are_replaced_separately() {
        let value = format!("{}\r\n{}\n", "k".repeat(16), "q".repeat(16));
        let text = format!("1 {}\n2 {}\n", "q".repeat(16), "k".repeat(16));
        assert_eq!(clean(&[&value], &text), "1 [redacted]\n2 [redacted]\n");
    }

    #[test]
    fn every_split_of_a_stream_gives_the_same_text() {
        let redactor = redactor(&["aaaabbbb", "bbbbcccc"]);
        let text = b"x aaaabbbbcccc y bbbbcccc aaa aaaabbb";
        let expected = b"x [redacted] y [redacted] aaa [redacted]";
        for size in 1..=text.len() {
            let mut writer = redactor.writer(vec![]);
            for piece in text.chunks(size) {
                writer.write_all(piece).unwrap();
            }
            assert_eq!(writer.finish().unwrap(), expected, "pieces of {size}");
        }
    }

    #[test]
    fn output_errors_reach_the_caller() {
        struct Closed;
        impl Write for Closed {
            fn write(&mut self, _: &[u8]) -> io::Result<usize> {
                Err(io::ErrorKind::BrokenPipe.into())
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }
        let redactor = redactor(&["aaaaaaaa"]);
        assert!(redactor.writer(Closed).write_all(&[b'x'; 100]).is_err());
        let mut writer = redactor.writer(Closed);
        writer.write_all(b"x").unwrap();
        assert!(writer.finish().is_err());
    }

    #[test]
    fn ordinary_text_and_short_values_are_left_alone() {
        assert_eq!(clean(&["aaaaaaaa"], "a aaaaaaa b"), "a aaaaaaa b");
        assert_eq!(redactor(&[]).redact(b"text"), b"text");
        assert_eq!(Secret::new("aaaaaaa").unwrap_err(), SecretTooShort);
        assert_eq!(
            format!("{:?}", Secret::new("aaaaaaaa").unwrap()),
            "Secret([redacted])"
        );
    }
}
