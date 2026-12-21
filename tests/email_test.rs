#![allow(clippy::unwrap_used)] // Tests use unwrap for brevity — panics are the assertion mechanism
                               // This Source Code Form is subject to the terms of the Mozilla Public
                               // License, v. 2.0. If a copy of the MPL was not distributed with this
                               // file, You can obtain one at https://mozilla.org/MPL/2.0/.

mod common;

use esp_idf_smtp::{Address, Email, SmtpError};
use proptest::prelude::*;

/// Every combination of the four required fields: only the full set builds, and the
/// error names the first missing field.
#[test]
fn build_requires_from_to_subject_body() {
    // (mask bit, fragment of the error message)
    let required = [
        (0b0001, "from"),
        (0b0010, "To"),
        (0b0100, "subject"),
        (0b1000, "body"),
    ];
    for mask in 0u8..16 {
        let mut builder = Email::builder();
        if mask & 0b0001 != 0 {
            builder = builder.from("sender@example.com");
        }
        if mask & 0b0010 != 0 {
            builder = builder.to("recipient@example.com");
        }
        if mask & 0b0100 != 0 {
            builder = builder.subject("Test Subject");
        }
        if mask & 0b1000 != 0 {
            builder = builder.body("Hello, world!");
        }
        let result = builder.build();
        let first_missing = required.iter().find(|(bit, _)| mask & bit == 0);
        match (result, first_missing) {
            (Ok(email), None) => {
                assert_eq!(email.from.email, "sender@example.com");
                assert_eq!(email.to.len(), 1);
                assert_eq!(email.subject, "Test Subject");
                assert_eq!(email.body, "Hello, world!");
            }
            (Err(SmtpError::InvalidEmail { message }), Some((_, fragment))) => {
                assert!(
                    message.contains(fragment),
                    "mask {mask:04b}: {message:?} should mention {fragment:?}"
                );
            }
            (other, expected) => {
                panic!("mask {mask:04b}: got {other:?}, first missing field {expected:?}")
            }
        }
    }
}

#[test]
fn headers_exact_minimal() {
    let email = Email::builder()
        .from("sender@example.com")
        .to("recipient@example.com")
        .subject("Test Subject")
        .body("Body")
        .build()
        .unwrap();

    assert_eq!(
        email.headers(),
        format!(
            "From: sender@example.com\r\n\
             To: recipient@example.com\r\n\
             Subject: Test Subject\r\n\
             MIME-Version: 1.0\r\n\
             Content-Type: text/plain; charset=UTF-8\r\n\
             X-Mailer: esp-idf-smtp/{}\r\n",
            env!("CARGO_PKG_VERSION")
        )
    );
}

#[test]
fn headers_exact_full() {
    let email = Email::builder()
        .from_named("Dev Ice", "device@example.com")
        .to("a@example.com")
        .to("b@example.com")
        .cc("copy@example.com")
        .subject("Alert")
        .date("Fri, 28 Mar 2026 12:00:00 +0000")
        .message_id("unique-123@example.com")
        .body("Body")
        .build()
        .unwrap();

    assert_eq!(
        email.headers(),
        format!(
            "From: \"Dev Ice\" <device@example.com>\r\n\
             To: a@example.com, b@example.com\r\n\
             Cc: copy@example.com\r\n\
             Subject: Alert\r\n\
             Date: Fri, 28 Mar 2026 12:00:00 +0000\r\n\
             MIME-Version: 1.0\r\n\
             Content-Type: text/plain; charset=UTF-8\r\n\
             Message-ID: <unique-123@example.com>\r\n\
             X-Mailer: esp-idf-smtp/{}\r\n",
            env!("CARGO_PKG_VERSION")
        )
    );
}

/// BCC recipients must never leak into the message headers.
#[test]
fn headers_omit_bcc() {
    let email = Email::builder()
        .from("a@b.com")
        .to("c@d.com")
        .bcc("secret@hidden.com")
        .subject("Test")
        .body("Body")
        .build()
        .unwrap();

    let headers = email.headers();
    assert!(!headers.contains("secret@hidden.com"));
    assert!(!headers.contains("Bcc"));
}

#[test]
fn all_recipients_lists_to_then_cc_then_bcc() {
    let email = Email::builder()
        .from("a@b.com")
        .to("to1@x.com")
        .to("to2@x.com")
        .cc("cc1@x.com")
        .bcc("bcc1@x.com")
        .subject("Test")
        .body("Body")
        .build()
        .unwrap();

    let recipients: Vec<&str> = email.all_recipients().map(|a| a.email.as_str()).collect();
    assert_eq!(
        recipients,
        ["to1@x.com", "to2@x.com", "cc1@x.com", "bcc1@x.com"]
    );
}

#[test]
fn address_formats() {
    let plain = Address::new("test@example.com");
    assert_eq!(plain.to_header(), "test@example.com");
    assert_eq!(plain.to_envelope(), "test@example.com");

    let named = Address::with_name("John Doe", "john@example.com");
    assert_eq!(named.to_header(), "\"John Doe\" <john@example.com>");
    assert_eq!(named.to_envelope(), "john@example.com");
}

fn email_with_body(body: &str) -> Email {
    Email::builder()
        .from("a@b.com")
        .to("c@d.com")
        .subject("Test")
        .body(body)
        .build()
        .unwrap()
}

/// Known answers: dot-stuffing (RFC 5321 §4.5.2) and CRLF normalisation.
#[test]
fn formatted_body_table() {
    let cases = [
        ("", "\r\n"),
        ("plain", "plain\r\n"),
        (
            ".leading dot\nnormal line\n..double dot",
            "..leading dot\r\nnormal line\r\n...double dot\r\n",
        ),
        (".", "..\r\n"),
        ("line1\nline2\r\nline3", "line1\r\nline2\r\nline3\r\n"),
        ("trailing\n", "trailing\r\n\r\n"),
    ];
    for (body, expected) in cases {
        assert_eq!(
            email_with_body(body).formatted_body(),
            expected,
            "body {body:?}"
        );
    }
}

proptest! {
    #![proptest_config(common::pinned_proptest_config())]

    /// The body is a payload, not protocol: whatever it contains, the framed text
    /// ends in CRLF, contains no bare LF, and never carries the lone `.` line
    /// that would end DATA early (message truncation / command injection).
    #[test]
    fn formatted_body_cannot_end_data_early(body in "[a. \r\n]{0,40}") {
        let framed = email_with_body(&body).formatted_body();
        prop_assert!(framed.ends_with("\r\n"));
        let lines: Vec<&str> = framed.strip_suffix("\r\n").unwrap().split("\r\n").collect();
        for line in &lines {
            prop_assert!(!line.contains('\n'), "bare LF in {:?}", line);
            prop_assert_ne!(*line, ".");
        }

        // Receiver-side dot-unstuffing recovers the CRLF-normalised lines.
        let unstuffed: Vec<&str> = lines.iter().map(|l| l.strip_prefix('.').unwrap_or(l)).collect();
        let expected: Vec<&str> = body.split('\n').map(|l| l.strip_suffix('\r').unwrap_or(l)).collect();
        prop_assert_eq!(unstuffed, expected);
    }
}
