#![allow(clippy::unwrap_used)]
// Tests use unwrap for brevity — panics are the assertion mechanism
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! SMTP sessions against a scripted server behind the `SmtpTransport` seam.

mod common;

use common::{simple_email, ScriptedTransport};
use esp_idf_smtp::config::TlsVerify;
use esp_idf_smtp::protocol::send_email;
use esp_idf_smtp::{Email, SmtpConfig, SmtpError, TlsMode};

const GREETING: &str = "220 smtp.example.com ESMTP\r\n";
const OK: &str = "250 OK\r\n";
const BYE: &str = "221 Bye\r\n";

/// The writes of a one-recipient `simple_email()` after authentication.
fn envelope_and_data() -> Vec<String> {
    let email = simple_email();
    vec![
        "MAIL FROM:<sender@example.com>\r\n".into(),
        "RCPT TO:<recipient@example.com>\r\n".into(),
        "DATA\r\n".into(),
        email.headers(),
        "\r\n".into(),
        "Hello\r\n".into(),
        ".\r\n".into(),
    ]
}

fn expect(prefix: &[&str], tail: Vec<String>) -> Vec<String> {
    prefix
        .iter()
        .map(|s| (*s).to_string())
        .chain(tail)
        .chain(["QUIT\r\n".to_string()])
        .collect()
}

#[test]
fn config_defaults_are_secure() {
    let config = SmtpConfig::new("mail.example.com", 587);
    assert_eq!(config.tls_mode, TlsMode::ImplicitTls);
    assert!(matches!(config.tls_verify, TlsVerify::Verify));
    assert!(config.credentials.is_none());
    assert_eq!(config.timeout_ms, 5000);
}

#[test]
fn session_implicit_tls_no_auth_exact_wire() {
    let mut transport = ScriptedTransport::new(&[
        GREETING,
        "250-smtp.example.com\r\n250 SIZE 35882577\r\n",
        OK,
        OK,
        "354 Start mail input\r\n",
        "250 OK: queued\r\n",
        BYE,
    ]);

    send_email(
        &mut transport,
        &SmtpConfig::new("smtp.example.com", 465),
        &simple_email(),
    )
    .unwrap();

    assert_eq!(
        transport.written,
        expect(&["EHLO localhost\r\n"], envelope_and_data())
    );
    assert!(transport.tls_upgrades.is_empty());
}

#[test]
fn session_plain_mode_never_negotiates_tls() {
    let mut transport = ScriptedTransport::new(&[
        "220 localhost ESMTP\r\n",
        "250 localhost\r\n",
        OK,
        OK,
        "354 Start mail input\r\n",
        "250 OK: queued\r\n",
        BYE,
    ]);
    let config = SmtpConfig::new("localhost", 25).tls_mode(TlsMode::Plain);

    send_email(&mut transport, &config, &simple_email()).unwrap();

    assert!(transport.tls_upgrades.is_empty());
    assert!(!transport.wire().contains("STARTTLS"));
}

#[test]
fn session_multi_recipient_sends_rcpt_to_for_to_cc_bcc() {
    let mut transport = ScriptedTransport::new(&[
        GREETING,
        "250 smtp.example.com\r\n",
        OK,
        OK,
        OK,
        OK,
        OK,
        "354 Start\r\n",
        OK,
        BYE,
    ]);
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

    send_email(
        &mut transport,
        &SmtpConfig::new("smtp.example.com", 465),
        &email,
    )
    .unwrap();

    let rcpts: Vec<&str> = transport
        .written
        .iter()
        .filter(|w| w.starts_with("RCPT TO:"))
        .map(String::as_str)
        .collect();
    assert_eq!(
        rcpts,
        [
            "RCPT TO:<to1@x.com>\r\n",
            "RCPT TO:<to2@x.com>\r\n",
            "RCPT TO:<cc1@x.com>\r\n",
            "RCPT TO:<bcc1@x.com>\r\n",
        ]
    );
}

/// RCPT TO accepts 250 and 251 only.
#[test]
fn rcpt_accepts_250_and_251_rejects_other_2xx() {
    for (reply, accepted) in [
        ("250 OK\r\n", true),
        ("251 Forwarded\r\n", true),
        ("252 Cannot verify\r\n", false),
    ] {
        let mut transport = ScriptedTransport::new(&[
            GREETING,
            "250 smtp.example.com\r\n",
            OK,
            reply,
            "354 Start\r\n",
            OK,
            BYE,
        ]);
        let result = send_email(
            &mut transport,
            &SmtpConfig::new("smtp.example.com", 465),
            &simple_email(),
        );
        assert_eq!(result.is_ok(), accepted, "reply {reply:?}");
        if !accepted {
            assert!(matches!(
                result,
                Err(SmtpError::RejectedRecipient { code: 252, .. })
            ));
        }
    }
}

// --- AUTH ---

/// RFC 4616 known answer: `\0user\0pass` is `AHVzZXIAcGFzcw==`.
#[test]
fn auth_plain_is_preferred_and_encoded_per_rfc4616() {
    let mut transport = ScriptedTransport::new(&[
        GREETING,
        "250-smtp.example.com\r\n250 AUTH LOGIN PLAIN\r\n",
        "235 Authentication successful\r\n",
        OK,
        OK,
        "354 Start mail input\r\n",
        "250 OK: queued\r\n",
        BYE,
    ]);
    let config = SmtpConfig::new("smtp.example.com", 465).credentials("user", "pass");

    send_email(&mut transport, &config, &simple_email()).unwrap();

    assert_eq!(
        transport.written,
        expect(
            &["EHLO localhost\r\n", "AUTH PLAIN AHVzZXIAcGFzcw==\r\n"],
            envelope_and_data()
        )
    );
}

#[test]
fn auth_login_exchanges_base64_username_then_password() {
    let mut transport = ScriptedTransport::new(&[
        GREETING,
        "250-smtp.example.com\r\n250 AUTH LOGIN\r\n",
        "334 VXNlcm5hbWU6\r\n",
        "334 UGFzc3dvcmQ6\r\n",
        "235 Authentication successful\r\n",
        OK,
        OK,
        "354 Start mail input\r\n",
        "250 OK: queued\r\n",
        BYE,
    ]);
    let config = SmtpConfig::new("smtp.example.com", 465).credentials("user", "pass");

    send_email(&mut transport, &config, &simple_email()).unwrap();

    assert_eq!(
        transport.written,
        expect(
            &[
                "EHLO localhost\r\n",
                "AUTH LOGIN\r\n",
                "dXNlcg==\r\n",
                "cGFzcw==\r\n"
            ],
            envelope_and_data()
        )
    );
}

/// Some servers only advertise AUTH after STARTTLS; with none advertised, try PLAIN.
#[test]
fn auth_falls_back_to_plain_when_none_advertised() {
    let mut transport = ScriptedTransport::new(&[
        GREETING,
        "250 smtp.example.com\r\n",
        "235 OK\r\n",
        OK,
        OK,
        "354 Start\r\n",
        OK,
        BYE,
    ]);
    let config = SmtpConfig::new("smtp.example.com", 465).credentials("user", "pass");

    send_email(&mut transport, &config, &simple_email()).unwrap();

    assert!(transport
        .written
        .contains(&"AUTH PLAIN AHVzZXIAcGFzcw==\r\n".to_string()));
}

#[test]
fn no_credentials_means_no_auth_command() {
    let mut transport = ScriptedTransport::new(&[
        GREETING,
        "250-smtp.example.com\r\n250 AUTH PLAIN LOGIN\r\n",
        OK,
        OK,
        "354 Start mail input\r\n",
        "250 OK: queued\r\n",
        BYE,
    ]);

    send_email(
        &mut transport,
        &SmtpConfig::new("smtp.example.com", 465),
        &simple_email(),
    )
    .unwrap();

    assert!(!transport.wire().contains("AUTH"));
}

#[test]
fn unsupported_auth_methods_are_reported() {
    let mut transport = ScriptedTransport::new(&[
        GREETING,
        "250-smtp.example.com\r\n250 AUTH CRAM-MD5 XOAUTH2\r\n",
        BYE,
    ]);
    let config = SmtpConfig::new("smtp.example.com", 465).credentials("user", "pass");

    let result = send_email(&mut transport, &config, &simple_email());

    match result {
        Err(SmtpError::NoAuthMethod { available }) => {
            assert_eq!(available, ["CRAM-MD5", "XOAUTH2"]);
        }
        other => panic!("expected NoAuthMethod, got {other:?}"),
    }
}

// --- STARTTLS ---

const STARTTLS_CA_PEM: &[u8] = b"-----BEGIN CERTIFICATE-----\nTEST-CA\n-----END CERTIFICATE-----\n";

fn starttls_transport() -> ScriptedTransport {
    ScriptedTransport::new(&[
        GREETING,
        // LOGIN is advertised only before the upgrade; a client reusing these capabilities
        // would send AUTH LOGIN instead of the AUTH PLAIN the second EHLO offers.
        "250-smtp.example.com\r\n250-AUTH LOGIN\r\n250 STARTTLS\r\n",
        "220 Ready to start TLS\r\n",
        "250-smtp.example.com\r\n250 AUTH PLAIN\r\n",
        "235 OK\r\n",
        OK,
        OK,
        "354 Start mail input\r\n",
        "250 OK: queued\r\n",
        BYE,
    ])
}

fn starttls_config() -> SmtpConfig {
    SmtpConfig::new("smtp.example.com", 587)
        .tls_mode(TlsMode::StartTls)
        .credentials("user", "pass")
}

#[test]
fn starttls_upgrades_then_repeats_ehlo_and_uses_new_capabilities() {
    let mut transport = starttls_transport();
    let config = starttls_config().ca_cert_pem(STARTTLS_CA_PEM);

    send_email(&mut transport, &config, &simple_email()).unwrap();

    assert_eq!(
        transport.written,
        expect(
            &[
                "EHLO localhost\r\n",
                "STARTTLS\r\n",
                "EHLO localhost\r\n",
                "AUTH PLAIN AHVzZXIAcGFzcw==\r\n"
            ],
            envelope_and_data()
        )
    );
    // The handshake gets the configured host (SNI) and the configured custom CA bytes.
    assert_eq!(transport.tls_upgrades.len(), 1);
    assert_eq!(transport.tls_upgrades[0].0, "smtp.example.com");
    match &transport.tls_upgrades[0].1 {
        TlsVerify::CustomCa(pem) => assert_eq!(pem.as_slice(), STARTTLS_CA_PEM),
        other => panic!("expected CustomCa, got {other:?}"),
    }
}

#[test]
fn starttls_handshake_receives_each_verify_mode() {
    let mut skip = starttls_transport();
    send_email(
        &mut skip,
        &starttls_config().skip_cert_verification(),
        &simple_email(),
    )
    .unwrap();
    assert!(matches!(skip.tls_upgrades[0].1, TlsVerify::SkipVerify));

    let mut verify = starttls_transport();
    send_email(&mut verify, &starttls_config(), &simple_email()).unwrap();
    assert!(matches!(verify.tls_upgrades[0].1, TlsVerify::Verify));
}

#[test]
fn starttls_requires_server_support() {
    let mut transport = ScriptedTransport::new(&[GREETING, "250 smtp.example.com\r\n", BYE]);

    let result = send_email(&mut transport, &starttls_config(), &simple_email());

    assert!(matches!(result, Err(SmtpError::Tls { .. })));
    assert!(transport.tls_upgrades.is_empty());
    // Credentials are configured but never sent over the unencrypted link.
    assert!(!transport.wire().contains("AUTH"));
}

// --- Error paths: each stops the session and still sends QUIT (FR-024) ---

#[test]
fn failures_map_to_typed_errors_and_always_quit() {
    type Check = fn(&Result<(), SmtpError>) -> bool;
    let envelope = "250 smtp.example.com\r\n";
    let cases: Vec<(&str, Vec<&str>, Check)> = vec![
        ("bad greeting", vec!["554 Service unavailable\r\n"], |r| {
            matches!(r, Err(SmtpError::Protocol { expected: 220, .. }))
        }),
        (
            "EHLO refused",
            vec![GREETING, "421 Shutting down\r\n"],
            |r| matches!(r, Err(SmtpError::Protocol { expected: 250, .. })),
        ),
        (
            "sender rejected",
            vec![GREETING, envelope, "550 Sender rejected\r\n"],
            |r| matches!(r, Err(SmtpError::RejectedSender { code: 550, .. })),
        ),
        (
            "recipient rejected",
            vec![GREETING, envelope, OK, "550 User not found\r\n"],
            |r| matches!(r, Err(SmtpError::RejectedRecipient { code: 550, .. })),
        ),
        (
            "DATA refused",
            vec![GREETING, envelope, OK, OK, "554 Transaction failed\r\n"],
            |r| matches!(r, Err(SmtpError::DataRejected { code: 554, .. })),
        ),
        (
            "message refused after body",
            vec![GREETING, envelope, OK, OK, "354 go\r\n", "552 Too big\r\n"],
            |r| matches!(r, Err(SmtpError::DataRejected { code: 552, .. })),
        ),
        (
            "connection drops mid-session",
            vec![GREETING, envelope],
            |r| matches!(r, Err(SmtpError::Io(e)) if e.kind() == std::io::ErrorKind::UnexpectedEof),
        ),
    ];
    for (name, script, check) in cases {
        let mut transport = ScriptedTransport::new(&script);
        let result = send_email(
            &mut transport,
            &SmtpConfig::new("smtp.example.com", 465),
            &simple_email(),
        );
        assert!(check(&result), "{name}: got {result:?}");
        assert_eq!(
            transport.written.last().map(String::as_str),
            Some("QUIT\r\n"),
            "{name}: QUIT must be sent"
        );
    }
}

#[test]
fn auth_failures_report_server_code() {
    // (server script after EHLO, expected code)
    let cases: [(&str, &[&str], u16); 4] = [
        (
            "PLAIN rejected",
            &[
                "250-h\r\n250 AUTH PLAIN\r\n",
                "535 Authentication failed\r\n",
            ],
            535,
        ),
        (
            "LOGIN start refused",
            &["250-h\r\n250 AUTH LOGIN\r\n", "504 Unrecognized\r\n"],
            504,
        ),
        (
            "LOGIN username refused",
            &[
                "250-h\r\n250 AUTH LOGIN\r\n",
                "334 VXNlcm5hbWU6\r\n",
                "535 No\r\n",
            ],
            535,
        ),
        (
            "LOGIN password refused",
            &[
                "250-h\r\n250 AUTH LOGIN\r\n",
                "334 VXNlcm5hbWU6\r\n",
                "334 UGFzc3dvcmQ6\r\n",
                "535 No\r\n",
            ],
            535,
        ),
    ];
    for (name, script, code) in cases {
        let mut full = vec![GREETING];
        full.extend_from_slice(script);
        let mut transport = ScriptedTransport::new(&full);
        let config = SmtpConfig::new("smtp.example.com", 465).credentials("bad", "wrong");

        let result = send_email(&mut transport, &config, &simple_email());

        assert!(
            matches!(result, Err(SmtpError::Auth { code: c, .. }) if c == code),
            "{name}: got {result:?}"
        );
        assert!(!transport.wire().contains("MAIL FROM"), "{name}");
    }
}

#[test]
fn starttls_refusal_is_a_protocol_error() {
    let mut transport = ScriptedTransport::new(&[
        GREETING,
        "250-h\r\n250 STARTTLS\r\n",
        "454 TLS not available\r\n",
    ]);
    let config = SmtpConfig::new("smtp.example.com", 587).tls_mode(TlsMode::StartTls);

    let result = send_email(&mut transport, &config, &simple_email());

    assert!(matches!(
        result,
        Err(SmtpError::Protocol { expected: 220, .. })
    ));
    assert!(transport.tls_upgrades.is_empty());
}

#[test]
fn tls_handshake_failure_is_a_tls_error() {
    let mut transport =
        ScriptedTransport::new(&[GREETING, "250-h\r\n250 STARTTLS\r\n", "220 Ready\r\n"]);
    transport.fail_tls_upgrade = true;
    let config = SmtpConfig::new("smtp.example.com", 587).tls_mode(TlsMode::StartTls);

    let result = send_email(&mut transport, &config, &simple_email());

    assert!(
        matches!(result, Err(SmtpError::Tls { .. })),
        "got {result:?}"
    );
}

#[test]
fn read_failure_is_an_io_error() {
    let mut transport = ScriptedTransport::new(&[]);
    transport.fail_reads = true;

    let result = send_email(
        &mut transport,
        &SmtpConfig::new("smtp.example.com", 465),
        &simple_email(),
    );

    assert!(matches!(result, Err(SmtpError::Io(_))), "got {result:?}");
}

/// A body line of `.` must reach the server stuffed, or it would end the message.
#[test]
fn dot_only_body_line_is_stuffed_on_the_wire() {
    let mut transport = ScriptedTransport::new(&[
        GREETING,
        "250 smtp.example.com\r\n",
        OK,
        OK,
        "354 go\r\n",
        OK,
        BYE,
    ]);
    let email = Email::builder()
        .from("sender@example.com")
        .to("recipient@example.com")
        .subject("Test")
        .body("before\n.\nafter")
        .build()
        .unwrap();

    send_email(
        &mut transport,
        &SmtpConfig::new("smtp.example.com", 465),
        &email,
    )
    .unwrap();

    assert!(transport.wire().contains("before\r\n..\r\nafter\r\n.\r\n"));
}
