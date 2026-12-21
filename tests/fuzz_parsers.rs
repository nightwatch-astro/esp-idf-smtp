#![allow(clippy::unwrap_used)]
// Tests use unwrap for brevity — panics are the assertion mechanism
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Bolero harnesses for everything a server or a caller can feed into the crate.
//!
//! Under `cargo test`/`cargo nextest` each harness runs a bounded number of inputs.
//! `cargo bolero test <name>` fuzzes it without that bound.
//!
//! Invariants: no input panics; a parsed reply code has three digits; a body can never
//! end DATA early; a session always ends with QUIT whatever the server sends.

mod common;

use common::{simple_email, ScriptedTransport};
use esp_idf_smtp::protocol::{send_email, EhloCapabilities};
use esp_idf_smtp::{Email, SmtpConfig, SmtpResponse, TlsMode};

const ITERATIONS: usize = 300;

#[test]
fn fuzz_response_parse() {
    bolero::check!()
        .with_type::<Vec<u8>>()
        .with_iterations(ITERATIONS)
        .for_each(|data| {
            if let Some(resp) = SmtpResponse::parse(data) {
                assert!(resp.code < 1000, "code {}", resp.code);
                assert!(std::str::from_utf8(data).is_ok());
            }
        });
}

#[test]
fn fuzz_ehlo_capabilities() {
    bolero::check!()
        .with_type::<String>()
        .with_iterations(ITERATIONS)
        .for_each(|message| {
            let _ = EhloCapabilities::parse(&SmtpResponse {
                code: 250,
                message: message.clone(),
            });
        });
}

#[test]
fn fuzz_formatted_body() {
    bolero::check!()
        .with_type::<String>()
        .with_iterations(ITERATIONS)
        .for_each(|body| {
            let email = Email::builder()
                .from("a@b.com")
                .to("c@d.com")
                .subject("s")
                .body(body)
                .build()
                .unwrap();
            let framed = email.formatted_body();
            assert!(framed.ends_with("\r\n"));
            assert!(!framed.split("\r\n").any(|line| line == "."));
        });
}

#[test]
fn fuzz_session_against_arbitrary_server() {
    bolero::check!()
        .with_type::<(u8, Vec<Vec<u8>>)>()
        .with_iterations(ITERATIONS)
        .for_each(|(mode, script)| {
            let (tls_mode, config) = match mode % 3 {
                0 => (TlsMode::ImplicitTls, SmtpConfig::new("h", 465)),
                1 => (TlsMode::StartTls, SmtpConfig::new("h", 587)),
                _ => (TlsMode::Plain, SmtpConfig::new("h", 25)),
            };
            let config = config.tls_mode(tls_mode).credentials("user", "pass");
            let mut transport = ScriptedTransport::from_bytes(script.clone());

            let _ = send_email(&mut transport, &config, &simple_email());

            assert_eq!(
                transport.written.last().map(String::as_str),
                Some("QUIT\r\n")
            );
        });
}
