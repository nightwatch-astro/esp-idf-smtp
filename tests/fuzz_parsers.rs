#![allow(clippy::unwrap_used, clippy::expect_used)]
// `replay` and Bolero hand each check a `&T` for the generated type, so `&Vec`/`&String` are required.
#![allow(clippy::ptr_arg)]
// Tests use unwrap for brevity — panics are the assertion mechanism
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Bolero harnesses for everything a server or a caller can feed into the crate.
//!
//! Each harness has two parts that both run under `cargo test`/`cargo nextest`:
//! - a fixed replay corpus: `CORPUS_SIZE` byte buffers from a seeded generator, decoded by the
//!   same generator Bolero uses, so every pull-request run feeds the same inputs;
//! - the Bolero target itself, which under plain `cargo test` only reads committed
//!   `corpus`/`crashes` files (`with_iterations(0)`). Random exploration runs under
//!   `cargo bolero test <name>` (or `BOLERO_RANDOM_ITERATIONS=n cargo test <name>`).
//!
//! Every harness checks a value, not just "no panic": parsed fields against what was rendered,
//! the decoded body against the normalized input, and for sessions the exact commands sent at
//! the stage where the script stops.

mod common;

use bolero::generator::bolero_generator::driver::{ByteSliceDriver, Options};
use bolero::generator::TypeGenerator;
use common::{simple_email, ScriptedTransport};
use esp_idf_smtp::protocol::{send_email, EhloCapabilities};
use esp_idf_smtp::{Email, SmtpConfig, SmtpError, SmtpResponse, TlsMode};
use std::fmt::Write as _;

const CORPUS_SIZE: usize = 200;
const CORPUS_BYTES: usize = 512;
const CORPUS_SEED: u64 = 0x5EED_5317;

/// Replay `CORPUS_SIZE` fixed inputs through the generator Bolero would use.
fn replay<T: TypeGenerator>(check: impl Fn(&T)) {
    let mut state = CORPUS_SEED;
    for _ in 0..CORPUS_SIZE {
        let mut bytes = [0u8; CORPUS_BYTES];
        for chunk in bytes.chunks_mut(8) {
            // splitmix64
            state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
            let mut z = state;
            z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
            z ^= z >> 31;
            chunk.copy_from_slice(&z.to_le_bytes()[..chunk.len()]);
        }
        let mut driver = ByteSliceDriver::new(&bytes, &Options::default());
        let input = T::generate(&mut driver).expect("corpus bytes always generate an input");
        check(&input);
    }
}

/// Map arbitrary bytes to printable ASCII (one reply line or token body, never CR/LF).
fn printable(bytes: &[u8]) -> String {
    bytes.iter().map(|b| char::from(b % 95 + 32)).collect()
}

// --- SmtpResponse::parse ---

#[test]
fn fuzz_response_parse_arbitrary_bytes() {
    fn check(data: &Vec<u8>) {
        if let Some(resp) = SmtpResponse::parse(data) {
            assert!(resp.code < 1000, "code {}", resp.code);
            assert!(std::str::from_utf8(data).is_ok());
        }
    }
    replay(check);
    bolero::check!()
        .with_type::<Vec<u8>>()
        .with_iterations(0)
        .for_each(check);
}

/// (code, line texts, CRLF or bare LF endings, text after the final line)
type ReplyInput = (u16, Vec<Vec<u8>>, bool, Vec<u8>);

fn render_reply(code: u16, lines: &[String], eol: &str, final_separator: char) -> String {
    let mut out = String::new();
    for (i, line) in lines.iter().enumerate() {
        let separator = if i + 1 == lines.len() {
            final_separator
        } else {
            '-'
        };
        write!(out, "{code:03}{separator}{line}{eol}").unwrap();
    }
    out
}

fn check_reply_fields(input: &ReplyInput) {
    let (code, raw_lines, crlf, raw_tail) = input;
    let code = code % 1000;
    let mut lines: Vec<String> = raw_lines.iter().map(|l| printable(l)).collect();
    if lines.is_empty() {
        lines.push(String::new());
    }
    let eol = if *crlf { "\r\n" } else { "\n" };

    // A complete reply decodes to its code and the lines joined with `\n`;
    // text after the final line is ignored.
    let complete = render_reply(code, &lines, eol, ' ');
    let with_tail = format!("{complete}{}", printable(raw_tail));
    for data in [&complete, &with_tail] {
        let resp = SmtpResponse::parse(data.as_bytes())
            .unwrap_or_else(|| panic!("valid reply rejected: {data:?}"));
        assert_eq!(resp.code, code, "{data:?}");
        assert_eq!(resp.message, lines.join("\n"), "{data:?}");
    }

    // The same reply whose last line is still a continuation is incomplete.
    assert!(SmtpResponse::parse(render_reply(code, &lines, eol, '-').as_bytes()).is_none());
}

#[test]
fn fuzz_response_parse_valid_replies() {
    replay(check_reply_fields);
    bolero::check!()
        .with_type::<ReplyInput>()
        .with_iterations(0)
        .for_each(check_reply_fields);
}

// --- EhloCapabilities::parse ---

#[test]
fn fuzz_ehlo_capabilities_arbitrary_text() {
    fn check(message: &String) {
        let _ = EhloCapabilities::parse(&SmtpResponse {
            code: 250,
            message: message.clone(),
        });
    }
    replay(check);
    bolero::check!()
        .with_type::<String>()
        .with_iterations(0)
        .for_each(check);
}

/// (AUTH method tokens, STARTTLS advertised, SIZE, noise line picks, lowercase keywords)
type CapabilitiesInput = (Vec<Vec<u8>>, bool, Option<u32>, Vec<u8>, bool);

const NOISE: [&str; 4] = ["PIPELINING", "8BITMIME", "ENHANCEDSTATUSCODES", "SMTPUTF8"];

fn check_ehlo_fields(input: &CapabilitiesInput) {
    let (raw_methods, starttls, size, noise, lowercase) = input;
    let methods: Vec<String> = raw_methods
        .iter()
        .take(4)
        .map(|token| {
            let mut text: String = token
                .iter()
                .take(8)
                .map(|b| {
                    char::from(b"ABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789-_"[usize::from(*b) % 38])
                })
                .collect();
            if text.is_empty() {
                text.push('X');
            }
            text
        })
        .collect();

    let mut lines: Vec<String> = noise
        .iter()
        .take(3)
        .map(|n| NOISE[usize::from(*n) % NOISE.len()].to_string())
        .collect();
    if *starttls {
        lines.push("STARTTLS".into());
    }
    if !methods.is_empty() {
        lines.push(format!("AUTH {}", methods.join(" ")));
    }
    if let Some(size) = size {
        lines.push(format!("SIZE {size}"));
    }
    if *lowercase {
        lines = lines.iter().map(|l| l.to_lowercase()).collect();
    }
    let message = format!("mail.example.com\n{}", lines.join("\n"));

    let caps = EhloCapabilities::parse(&SmtpResponse { code: 250, message });

    assert_eq!(caps.auth_methods, methods);
    assert_eq!(caps.starttls, *starttls);
    assert_eq!(
        caps.max_size,
        size.map_or(0, |s| usize::try_from(s).unwrap())
    );
}

#[test]
fn fuzz_ehlo_capabilities_valid_lines() {
    replay(check_ehlo_fields);
    bolero::check!()
        .with_type::<CapabilitiesInput>()
        .with_iterations(0)
        .for_each(check_ehlo_fields);
}

// --- Email::formatted_body ---

fn check_framed_body(body: &String) {
    let email = Email::builder()
        .from("a@b.com")
        .to("c@d.com")
        .subject("s")
        .body(body)
        .build()
        .unwrap();
    let framed = email.formatted_body();

    // Dot-stuffing: a line of just "." (the end-of-data marker) can never appear.
    let framed_lines: Vec<&str> = framed
        .strip_suffix("\r\n")
        .expect("framed body ends with CRLF")
        .split("\r\n")
        .collect();
    assert!(!framed_lines.contains(&"."));

    // Undoing the framing (an SMTP receiver removes one leading dot per line) recovers the input with line endings normalized to LF.
    let decoded: Vec<&str> = framed_lines
        .iter()
        .map(|line| line.strip_prefix('.').unwrap_or(line))
        .collect();
    let normalized: Vec<&str> = body
        .split('\n')
        .map(|line| line.strip_suffix('\r').unwrap_or(line))
        .collect();
    assert_eq!(decoded, normalized);
}

#[test]
fn fuzz_formatted_body() {
    // Random strings rarely start a line with a dot, so the dot cases are pinned.
    for body in [
        ".",
        ".note",
        "..",
        "..x",
        "a\r\n.\r\nb",
        "a\n.b\n..c\n.",
        "\r\n",
    ] {
        check_framed_body(&body.to_string());
    }
    replay(check_framed_body);
    bolero::check!()
        .with_type::<String>()
        .with_iterations(0)
        .for_each(check_framed_body);
}

// --- send_email sessions ---

/// A scripted session: the server replies in order, the client sends one command per reply
/// after the greeting. The last command (`DATA` payload) is written as several chunks.
struct Session {
    replies: Vec<&'static str>,
    commands: Vec<String>,
    /// Number of delivered replies after which the TLS upgrade has happened.
    upgrade_after: Option<usize>,
}

fn session(tls_mode: TlsMode) -> Session {
    let email = simple_email();
    let data = format!("{}\r\n{}.\r\n", email.headers(), email.formatted_body());
    let tail_replies = ["250 OK\r\n", "250 OK\r\n", "354 go\r\n", "250 queued\r\n"];
    let tail_commands = [
        "MAIL FROM:<sender@example.com>\r\n".to_string(),
        "RCPT TO:<recipient@example.com>\r\n".to_string(),
        "DATA\r\n".to_string(),
        data,
    ];
    let ehlo = "EHLO localhost\r\n".to_string();
    let auth = "AUTH PLAIN AHVzZXIAcGFzcw==\r\n".to_string();
    let greeting = "220 smtp.example.com ESMTP\r\n";
    let auth_ehlo = "250-smtp.example.com\r\n250 AUTH PLAIN\r\n";

    if tls_mode == TlsMode::StartTls {
        let mut replies = vec![
            greeting,
            "250-smtp.example.com\r\n250 STARTTLS\r\n",
            "220 go\r\n",
            auth_ehlo,
            "235 OK\r\n",
        ];
        replies.extend(tail_replies);
        let mut commands = vec![ehlo.clone(), "STARTTLS\r\n".to_string(), ehlo, auth];
        commands.extend(tail_commands);
        Session {
            replies,
            commands,
            upgrade_after: Some(3),
        }
    } else {
        let mut replies = vec![greeting, auth_ehlo, "235 OK\r\n"];
        replies.extend(tail_replies);
        let mut commands = vec![ehlo, auth];
        commands.extend(tail_commands);
        Session {
            replies,
            commands,
            upgrade_after: None,
        }
    }
}

/// (TLS mode pick, replies delivered pick, arbitrary server chunks after the delivered replies)
type SessionInput = (u8, u8, Option<Vec<Vec<u8>>>);

fn check_session(input: &SessionInput) {
    let (mode, delivered, garbage) = input;
    let (tls_mode, port) = match mode % 3 {
        0 => (TlsMode::ImplicitTls, 465),
        1 => (TlsMode::StartTls, 587),
        _ => (TlsMode::Plain, 25),
    };
    let config = SmtpConfig::new("h", port)
        .tls_mode(tls_mode)
        .credentials("user", "pass");
    let script = session(tls_mode);
    let total = script.replies.len();
    // `delivered == total` is the complete valid script; fewer replies stop the session early.
    let delivered = usize::from(*delivered) % (total + 1);

    let mut chunks: Vec<Vec<u8>> = script.replies[..delivered]
        .iter()
        .map(|r| r.as_bytes().to_vec())
        .collect();
    if delivered == total {
        chunks.push(b"221 Bye\r\n".to_vec());
    } else if let Some(garbage) = garbage {
        chunks.extend(garbage.iter().cloned());
    }
    let mut transport = ScriptedTransport::from_bytes(chunks);

    let result = send_email(&mut transport, &config, &simple_email());

    let wire = transport.wire();
    let sent: String = script.commands[..delivered.min(script.commands.len())].concat();
    let upgraded = usize::from(script.upgrade_after.is_some_and(|after| delivered >= after));
    // Every session ends with QUIT, and the commands that the delivered replies unlock were sent.
    assert!(wire.ends_with("QUIT\r\n"), "wire {wire:?}");
    assert!(
        wire.starts_with(&sent),
        "wire {wire:?}, expected prefix {sent:?}"
    );
    assert!(transport.tls_upgrades.len() >= upgraded);

    if delivered == total {
        result.unwrap();
        assert_eq!(wire, format!("{sent}QUIT\r\n"));
        assert_eq!(transport.tls_upgrades.len(), upgraded);
    } else if garbage.is_none() {
        // The server went silent after `delivered` replies: the next command is the last one sent.
        assert!(matches!(result, Err(SmtpError::Io(_))), "got {result:?}");
        assert_eq!(wire, format!("{sent}QUIT\r\n"));
        assert_eq!(transport.tls_upgrades.len(), upgraded);
    }
}

#[test]
fn fuzz_session_valid_prefix_then_arbitrary_server() {
    replay(check_session);
    bolero::check!()
        .with_type::<SessionInput>()
        .with_iterations(0)
        .for_each(check_session);
}
