#![allow(clippy::unwrap_used)] // Tests use unwrap for brevity — panics are the assertion mechanism
                               // This Source Code Form is subject to the terms of the Mozilla Public
                               // License, v. 2.0. If a copy of the MPL was not distributed with this
                               // file, You can obtain one at https://mozilla.org/MPL/2.0/.

mod common;

use esp_idf_smtp::SmtpResponse;
use proptest::prelude::*;
use std::fmt::Write as _;

type Case<'a> = (&'a [u8], Option<(u16, &'a str)>);

/// Raw bytes -> expected `(code, message)`; `None` means "no complete response yet".
#[test]
fn parse_table() {
    let cases: &[Case] = &[
        (
            b"220 smtp.example.com ESMTP ready\r\n",
            Some((220, "smtp.example.com ESMTP ready")),
        ),
        (
            b"250-smtp.example.com\r\n250-SIZE 35882577\r\n250-AUTH LOGIN PLAIN\r\n250 STARTTLS\r\n",
            Some((
                250,
                "smtp.example.com\nSIZE 35882577\nAUTH LOGIN PLAIN\nSTARTTLS",
            )),
        ),
        (b"550 User not found\r\n", Some((550, "User not found"))),
        (b"334 VXNlcm5hbWU6\r\n", Some((334, "VXNlcm5hbWU6"))),
        // A bare code is a final line with an empty message.
        (b"250\r\n", Some((250, ""))),
        // Bare `\n` line endings are accepted.
        (b"250 OK\n", Some((250, "OK"))),
        // Bytes after the final line belong to the next response.
        (b"250 OK\r\n354 next\r\n", Some((250, "OK"))),
        // Incomplete: no final line yet.
        (b"", None),
        (b"250-first\r\n250-second\r\n", None),
        // Malformed: non-numeric code, mixed codes, invalid UTF-8.
        (b"abc bad response\r\n", None),
        (b"250-first\r\n251 second\r\n", None),
        (b"250 ab\xe9\r\n", None),
        // Past bug: a multibyte char straddling byte 3 or 4 panicked on a str slice.
        (" \u{c55}".as_bytes(), None),
        ("250\u{e9} x\r\n".as_bytes(), None),
    ];
    for (data, expected) in cases {
        let got = SmtpResponse::parse(data).map(|r| (r.code, r.message));
        let expected = expected.map(|(code, msg)| (code, msg.to_string()));
        assert_eq!(got, expected, "input {:?}", String::from_utf8_lossy(data));
    }
}

/// Class boundaries: 2xx is success, 3xx is intermediate, nothing else is either.
#[test]
fn status_class_boundaries() {
    let cases = [
        (0, false, false),
        (199, false, false),
        (200, true, false),
        (299, true, false),
        (300, false, true),
        (399, false, true),
        (400, false, false),
        (999, false, false),
    ];
    for (code, success, intermediate) in cases {
        let resp = SmtpResponse {
            code,
            message: String::new(),
        };
        assert_eq!(resp.is_success(), success, "is_success({code})");
        assert_eq!(
            resp.is_intermediate(),
            intermediate,
            "is_intermediate({code})"
        );
    }
}

/// Render `lines` as one SMTP reply: `code-line` continuations, then `code line`.
fn render(code: u16, lines: &[String], final_separator: char) -> String {
    let mut out = String::new();
    for (i, line) in lines.iter().enumerate() {
        let separator = if i + 1 == lines.len() {
            final_separator
        } else {
            '-'
        };
        write!(out, "{code:03}{separator}{line}\r\n").unwrap();
    }
    out
}

/// Printable ASCII only: no CR or LF, so each element is exactly one reply line.
fn reply_lines() -> impl Strategy<Value = Vec<String>> {
    prop::collection::vec("[ -~]{0,30}", 1..5)
}

proptest! {
    #![proptest_config(common::pinned_proptest_config())]

    /// `parse(render(x)) == x` for every 3-digit code and any multiline body.
    #[test]
    fn parse_inverts_render(code in 0u16..1000, lines in reply_lines()) {
        let resp = SmtpResponse::parse(render(code, &lines, ' ').as_bytes()).unwrap();
        prop_assert_eq!(resp.code, code);
        prop_assert_eq!(resp.message, lines.join("\n"));
    }

    /// Valid UTF-8 text after the final line is ignored. (Invalid bytes anywhere in the buffer
    /// make `parse` return `None`: it validates the whole buffer first. See `parse_table`.)
    #[test]
    fn parse_ignores_valid_text_after_final_line(
        code in 0u16..1000,
        lines in reply_lines(),
        tail in "\\PC{0,20}",
    ) {
        let head = render(code, &lines, ' ');
        let whole = format!("{head}{tail}");
        let a = SmtpResponse::parse(head.as_bytes()).unwrap();
        let b = SmtpResponse::parse(whole.as_bytes()).unwrap();
        prop_assert_eq!((a.code, a.message), (b.code, b.message));
    }

    /// A reply whose last line is still a continuation is incomplete.
    #[test]
    fn parse_waits_for_final_line(code in 0u16..1000, lines in reply_lines()) {
        prop_assert!(SmtpResponse::parse(render(code, &lines, '-').as_bytes()).is_none());
    }

    /// A code change mid-reply is rejected.
    #[test]
    fn parse_rejects_inconsistent_codes(
        first in 0u16..1000,
        second in 0u16..1000,
        text in "[ -~]{0,10}",
    ) {
        prop_assume!(first != second);
        let data = format!("{first:03}-{text}\r\n{second:03} {text}\r\n");
        prop_assert!(SmtpResponse::parse(data.as_bytes()).is_none());
    }

    /// The status helpers agree with the RFC 5321 reply classes for every code.
    #[test]
    fn status_classes_match_first_digit(code in 0u16..1000) {
        let resp = SmtpResponse { code, message: String::new() };
        prop_assert_eq!(resp.is_success(), code / 100 == 2);
        prop_assert_eq!(resp.is_intermediate(), code / 100 == 3);
    }

    /// A malicious or corrupt server must not be able to panic the parser.
    #[test]
    fn parse_never_panics_on_text(text in "\\PC{0,40}") {
        let _ = SmtpResponse::parse(text.as_bytes());
    }
}
