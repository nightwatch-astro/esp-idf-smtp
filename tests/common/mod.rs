// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Shared test double: a scripted server behind the `SmtpTransport` seam.
#![allow(dead_code)] // Each test crate uses a different subset.
#![allow(clippy::unwrap_used)]

use esp_idf_smtp::config::TlsVerify;
use esp_idf_smtp::{Email, SmtpTransport};
use proptest::prelude::ProptestConfig;
use proptest::test_runner::RngSeed;
use std::collections::VecDeque;

/// 256 cases from a fixed RNG seed: pull-request runs replay the same inputs every time.
/// Random exploration belongs to the fuzz tier (`PROPTEST_RNG_SEED`/`cargo bolero`).
pub fn pinned_proptest_config() -> ProptestConfig {
    ProptestConfig {
        cases: 256,
        rng_seed: RngSeed::Fixed(0x5EED_5317),
        ..ProptestConfig::default()
    }
}

/// Replays scripted server replies (one chunk per entry) and records every write.
pub struct ScriptedTransport {
    responses: VecDeque<Vec<u8>>,
    current: Vec<u8>,
    pos: usize,
    /// Every `write_all` call, in order.
    pub written: Vec<String>,
    /// Host and verify mode of each `upgrade_tls` call.
    pub tls_upgrades: Vec<(String, TlsVerify)>,
    pub fail_reads: bool,
    pub fail_tls_upgrade: bool,
}

impl ScriptedTransport {
    pub fn new(responses: &[&str]) -> Self {
        Self::from_bytes(responses.iter().map(|s| s.as_bytes().to_vec()).collect())
    }

    pub fn from_bytes(responses: Vec<Vec<u8>>) -> Self {
        Self {
            responses: responses.into(),
            current: Vec::new(),
            pos: 0,
            written: Vec::new(),
            tls_upgrades: Vec::new(),
            fail_reads: false,
            fail_tls_upgrade: false,
        }
    }

    /// Everything written, concatenated.
    pub fn wire(&self) -> String {
        self.written.join("")
    }
}

impl SmtpTransport for ScriptedTransport {
    type Error = std::io::Error;

    fn read(&mut self, buf: &mut [u8]) -> Result<usize, Self::Error> {
        if self.fail_reads {
            return Err(std::io::Error::new(
                std::io::ErrorKind::ConnectionReset,
                "scripted reset",
            ));
        }
        if self.pos >= self.current.len() {
            match self.responses.pop_front() {
                Some(next) => {
                    self.current = next;
                    self.pos = 0;
                }
                None => return Ok(0),
            }
        }
        let remaining = &self.current[self.pos..];
        let n = buf.len().min(remaining.len());
        buf[..n].copy_from_slice(&remaining[..n]);
        self.pos += n;
        Ok(n)
    }

    fn write_all(&mut self, data: &[u8]) -> Result<(), Self::Error> {
        self.written
            .push(String::from_utf8_lossy(data).into_owned());
        Ok(())
    }

    fn upgrade_tls(&mut self, host: &str, tls_verify: &TlsVerify) -> Result<(), Self::Error> {
        if self.fail_tls_upgrade {
            return Err(std::io::Error::other("scripted handshake failure"));
        }
        self.tls_upgrades
            .push((host.to_string(), tls_verify.clone()));
        Ok(())
    }
}

pub fn simple_email() -> Email {
    Email::builder()
        .from("sender@example.com")
        .to("recipient@example.com")
        .subject("Test")
        .body("Hello")
        .build()
        .unwrap()
}
