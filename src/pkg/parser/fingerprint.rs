//! Cryptographic hashing (`SHA-256`) and deterministic transaction deduplication fingerprints
//! for bank statement ingestion.
//!
//! Including `computed_end_balance` in every row's fingerprint guarantees that legitimate
//! same-day identical transactions (e.g. `2x PT INDOSAT Tbk Rp 15.000` on `26 OCT`) produce
//! distinct fingerprints while re-uploading the exact same statement produces 100% identical
//! fingerprints for safe idempotent skipping.

use rust_decimal::Decimal;
use sha2::{Digest, Sha256};
use time::{format_description::FormatItem, macros::format_description, Date};

use crate::domain::{account::normalize_account_number, statement_import::StatementDirection};

const ISO_DATE_FMT: &[FormatItem<'_>] = format_description!("[year]-[month]-[day]");

/// Compute lowercase 64-character hexadecimal SHA-256 digest of arbitrary bytes.
#[must_use]
pub fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hex::encode(hasher.finalize())
}

/// Normalize free-text description for stable hashing: trim, collapse internal whitespace runs
/// into a single ASCII space, and convert ASCII letters to uppercase.
#[must_use]
pub fn normalize_description_for_hash(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for word in raw.split_whitespace() {
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(&word.to_ascii_uppercase());
    }
    out
}

/// Normalize a `Decimal` into a canonical scale-independent string (`15000.00` -> `"15000"`).
#[must_use]
pub fn canonical_decimal_str(value: Decimal) -> String {
    let normalized = value.normalize();
    if normalized.is_zero() {
        "0".to_string()
    } else {
        normalized.to_string()
    }
}

/// Parameters required to compute a deterministic 64-character hex deduplication fingerprint.
pub struct FingerprintInput<'a> {
    pub institution_code: &'a str,
    pub account_number: Option<&'a str>,
    pub transaction_date: Date,
    pub direction: StatementDirection,
    pub amount: Decimal,
    pub computed_end_balance: Decimal,
    pub raw_description: &'a str,
}

/// Generate a deterministic 64-character SHA-256 fingerprint for a single statement row.
#[must_use]
pub fn compute_dedup_fingerprint(input: &FingerprintInput<'_>) -> String {
    let inst = input.institution_code.trim().to_ascii_uppercase();
    let acct = input
        .account_number
        .and_then(normalize_account_number)
        .unwrap_or_default();
    let date_str = input
        .transaction_date
        .format(ISO_DATE_FMT)
        .unwrap_or_else(|_| input.transaction_date.to_string());
    let amount_str = canonical_decimal_str(input.amount);
    let balance_str = canonical_decimal_str(input.computed_end_balance);
    let desc = normalize_description_for_hash(input.raw_description);

    // Length-delimited/pipe-separated canonical preimage prevents field-boundary collisions.
    let preimage = format!(
        "v1|{inst}|{acct}|{date_str}|{}|{amount_str}|{balance_str}|{desc}",
        input.direction.as_str()
    );
    sha256_hex(preimage.as_bytes())
}
