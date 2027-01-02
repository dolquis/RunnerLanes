//! Redaction of registered secrets and a check that reports leaks by position.
//!
//! Redaction is a second line of defense. Replies and diagnostics should carry
//! bounded reason codes, so that no free text needs cleaning in the first place.
//!
//! A registered value is found as is and in base64 (standard and URL-safe, at any
//! alignment). In both forms, any character may be percent-encoded as UTF-8 or
//! JSON-escaped. Bytes that are not UTF-8 have no JSON form, so they are found
//! only as is, percent-encoded or in base64. Each line of a multi-line value is
//! also matched alone.
//!
//! Other forms pass through: hexadecimal, UTF-16, wrapped base64, repeated
//! escaping, compressed, encrypted or hashed data, the decoded content of a
//! value that is itself encoded, and fragments of a value. Up to one base64
//! character on each side of a match can remain. Process memory is not cleared,
//! so a memory dump can still contain secrets.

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
        patterns.sort();
        patterns.dedup();
        Self { patterns }
    }

    /// Replace every secret in a complete text.
    pub fn redact(&self, text: &[u8]) -> Vec<u8> {
        let mut state = Pending {
            buffer: text.to_vec(),
            ..Pending::default()
        };
        state.take(self, true)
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
        (0..text.len()).find(|&start| self.look(&text[start..]).len > 0)
    }

    // Describe the secrets that start at the beginning of the text.
    fn look(&self, text: &[u8]) -> Found {
        let mut found = Found::default();
        for pattern in &self.patterns {
            // Most positions cannot start a secret. Skip them cheaply.
            if matches!(text.first(), Some(b'%' | b'\\')) || text.first() == pattern.first() {
                let next = Reading::of(pattern, text);
                found.len = found.len.max(next.len);
                found.cut_off |= next.cut_off;
            }
        }
        found
    }
}

#[derive(Default)]
struct Found {
    // Length of the longest complete secret, or zero.
    len: usize,
    // More text could complete a longer secret.
    cut_off: bool,
}

// Reads a text as one pattern, with any character escaped.
//
// A value can contain text that looks like an escape, so the same text can have
// several readings. All of them are followed. Readings that end at the same
// position are merged, which keeps the work polynomial.
struct Reading<'a> {
    text: &'a [u8],
    // Positions after the part of the pattern read so far.
    ends: Vec<usize>,
    spare: Vec<usize>,
    cut_off: bool,
}

impl<'a> Reading<'a> {
    fn of(pattern: &[u8], text: &'a [u8]) -> Found {
        let mut reading = Self {
            text,
            ends: vec![0],
            spare: vec![],
            cut_off: false,
        };
        let mut rest = pattern;
        while !rest.is_empty() && !reading.ends.is_empty() {
            // Decode one character at a time. Most readings stop early, and a
            // pattern can be long.
            let head = &rest[..rest.len().min(4)];
            let valid = head.utf8_chunks().next().map_or("", |chunk| chunk.valid());
            let length = if let Some(character) = valid.chars().next() {
                reading.character(character);
                character.len_utf8()
            } else {
                reading.byte(rest[0]);
                1
            };
            rest = &rest[length..];
        }
        Found {
            len: reading.ends.last().copied().unwrap_or(0),
            cut_off: reading.cut_off,
        }
    }

    // JSON escapes a whole character, with two units outside the basic plane.
    fn character(&mut self, character: char) {
        let mut after = Vec::new();
        for index in 0..self.ends.len() {
            let at = self.ends[index];
            if self.text.get(at) == Some(&b'\\') {
                let mut units = [0; 2];
                let units = character.encode_utf16(&mut units).iter();
                let escape: String = units.map(|unit| format!("\\u{unit:04x}")).collect();
                after.extend(self.escape(at, &escape));
            }
        }
        for &byte in character.encode_utf8(&mut [0; 4]).as_bytes() {
            self.byte(byte);
        }
        if !after.is_empty() {
            self.ends.extend(after);
            self.merge();
        }
    }

    // Percent-encoding works on bytes. So do short JSON escapes, which exist
    // for ASCII only.
    fn byte(&mut self, byte: u8) {
        let from = std::mem::replace(&mut self.ends, std::mem::take(&mut self.spare));
        for &at in &from {
            let Some(&first) = self.text.get(at) else {
                self.cut_off = true;
                continue;
            };
            if first == byte {
                self.ends.push(at + 1);
            }
            let escape = match (first, byte) {
                (b'%', _) => format!("%{byte:02x}"),
                (b'\\', 8) => "\\b".into(),
                (b'\\', b'\t') => "\\t".into(),
                (b'\\', b'\n') => "\\n".into(),
                (b'\\', 12) => "\\f".into(),
                (b'\\', b'\r') => "\\r".into(),
                (b'\\', b'"' | b'\\' | b'/') => format!("\\{}", char::from(byte)),
                _ => continue,
            };
            let end = self.escape(at, &escape);
            self.ends.extend(end);
        }
        self.spare = from;
        self.spare.clear();
        self.merge();
    }

    // The position after an escape, if the text has it. Hexadecimal digits can
    // have either case. Ignoring case everywhere only widens the match.
    fn escape(&mut self, at: usize, escape: &str) -> Option<usize> {
        let rest = &self.text[at..];
        let shared = rest.len().min(escape.len());
        if !rest[..shared].eq_ignore_ascii_case(&escape.as_bytes()[..shared]) {
            return None;
        }
        if shared < escape.len() {
            self.cut_off = true;
            return None;
        }
        Some(at + shared)
    }

    fn merge(&mut self) {
        self.ends.sort_unstable();
        self.ends.dedup();
    }
}

/// Redacts a stream, including secrets split across writes.
///
/// An ending that could be part of a secret is held back until more text arrives.
/// Use one writer for each stream. If another text follows a secret that was cut
/// off, the fragment is no longer at the end and stays visible.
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
        let rest = self.state.take(self.redactor, true);
        self.output.write_all(&rest)?;
        self.output.flush()?;
        Ok(self.output)
    }
}

impl<W: Write> Write for RedactingWriter<'_, W> {
    fn write(&mut self, text: &[u8]) -> io::Result<usize> {
        self.state.buffer.extend_from_slice(text);
        let clean = self.state.take(self.redactor, false);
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
    // Take the text whose secrets are known. At the end of a stream, take all of
    // it and treat a cut-off secret as a whole one. Overlapping and adjacent
    // secrets share one marker.
    fn take(&mut self, redactor: &Redactor, last: bool) -> Vec<u8> {
        let mut clean = Vec::new();
        let mut index = 0;
        while index < self.buffer.len() {
            let rest = self.buffer.len() - index;
            let mut found = redactor.look(&self.buffer[index..]);
            if found.cut_off {
                if !last {
                    break;
                }
                if rest >= MIN_FRAGMENT {
                    found.len = rest;
                }
            }
            if found.len > 0 {
                self.covered = self.covered.max(index + found.len);
            }
            if index >= self.covered {
                self.marked = false;
                clean.push(self.buffer[index]);
            } else if !self.marked {
                self.marked = true;
                clean.extend_from_slice(MARKER.as_bytes());
            }
            index += 1;
        }
        self.buffer.drain(..index);
        self.covered = self.covered.saturating_sub(index);
        clean
    }
}

fn add_forms(value: &[u8], patterns: &mut Vec<Vec<u8>>) {
    patterns.push(value.to_vec());
    for last in [b"+/", b"-_"] {
        patterns.extend((0..3).map(|shift| base64_core(value, shift, last)));
    }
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
            (&bells, "%07".repeat(12)),
        ] {
            assert_eq!(clean(&[value], &format!("a {text} b")), "a [redacted] b");
        }
    }

    #[test]
    fn escapes_can_be_mixed_and_can_cover_base64() {
        // Encoders disagree about which characters they escape.
        let value = "/+=\u{8}".repeat(3);
        for text in [
            "/%2B%3D%08".repeat(3),
            "%2f+%3d%08".repeat(3),
            "/\\u002B=\\b".repeat(3),
            "\\/\\u002b\\u003D\\u0008".repeat(3),
        ] {
            assert_eq!(clean(&[&value], &format!("a {text} b")), "a [redacted] b");
        }
        let bytes = Secret::new(vec![0xfb; 12]).unwrap();
        let text = Redactor::new([&bytes]).redact("%2B%2Fv7".repeat(4).as_bytes());
        assert_eq!(text, MARKER.as_bytes());
        // These values look like escapes of something else.
        for value in ["%25".repeat(4), "\\n".repeat(4), "\\u0041".repeat(2)] {
            assert_eq!(clean(&[&value], &format!("a {value} b")), "a [redacted] b");
        }
        // Here only some of the characters are escaped.
        for (value, text) in [
            (r#"aa%25bb"cc"#, r#"aa%25bb\"cc"#),
            (r#"aa%25bb"cc"#, "aa%2525bb%22cc"),
            (r#"a\\b"cccc"#, r"a\\b%22cccc"),
            (r#"a\\b"cccc"#, r#"a\\\\b\"cccc"#),
        ] {
            assert_eq!(clean(&[value], &format!("a {text} b")), "a [redacted] b");
        }
        assert_eq!(clean(&["aaaaaaaa"], "100% a \\u 50%"), "100% a \\u 50%");
    }

    #[test]
    fn characters_outside_ascii_can_be_escaped() {
        let value = "a\u{e4}\u{1f600}".repeat(2);
        for text in [
            value.clone(),
            "a\\u00e4\\ud83d\\ude00".repeat(2),
            "a\\u00E4\u{1f600}".repeat(2),
            "a%C3%a4\\uD83D\\uDE00".repeat(2),
            "a\u{e4}%F0%9F%98%80".repeat(2),
        ] {
            assert_eq!(clean(&[&value], &format!("a {text} b")), "a [redacted] b");
        }
        // Half of a pair is another character.
        let half = "a\\u00e4\\ud83d".repeat(2);
        assert_eq!(clean(&[&value], &format!("{half} b")), format!("{half} b"));
        // Bytes that are not UTF-8 are found as is and percent-encoded.
        let bytes = Secret::new([b"a\xfb".repeat(4), "\u{e4}".into()].concat()).unwrap();
        for text in [
            [b"a\xfb".repeat(4), b"\\u00e4".to_vec()].concat(),
            [b"a%FB".repeat(4), b"%c3%a4".to_vec()].concat(),
        ] {
            assert_eq!(Redactor::new([&bytes]).redact(&text), MARKER.as_bytes());
        }
    }

    #[test]
    fn many_possible_readings_stay_fast() {
        // Trying each reading separately would double the work at every step.
        let value = "\\".repeat(64);
        let text = format!("{}x", "\\".repeat(127));
        assert_eq!(clean(&[&value], &text), "[redacted]x");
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
        let redactor = redactor(&[
            "aaaabbbb",
            "bbbbcccc",
            "////////",
            "%%%%%%%%",
            "\\\\\\\\\\\\\\\\",
            r#"dd%25ee"ff"#,
            r#"g\\h"iiii"#,
            "j\u{e4}\u{1f600}kk",
        ]);
        let percent = "%25".repeat(8);
        let backslash = "\\u005c".repeat(8);
        let text = format!(
            "x aaaabbbbcccc y bbbbcccc %2F/\\/\\u002f//%2f/ {percent} {backslash} {} aaa aaaab%6",
            r#"dd%25ee\"ff g\\h%22iiii j\u00e4\ud83d\ude00kk j%c3%a4\uD83D\uDE00kk"#
        );
        let text = text.as_bytes();
        let expected = format!("x [redacted] y{} aaa [redacted]", " [redacted]".repeat(8));
        let expected = expected.as_bytes();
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
        // This could be the start of the secret, so it is written by `finish`.
        let mut writer = redactor.writer(Closed);
        writer.write_all(b"aaaa").unwrap();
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
