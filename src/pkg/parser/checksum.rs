//! Mathematical Checksum Gate for bank statement ingestion.
//!
//! Enforces strict zero-discrepancy accounting invariants before any parsed statement is allowed
//! into staging or the financial ledger:
//! 1. Header identity: `starting_balance + total_incoming - total_outgoing == ending_balance`
//! 2. Per-row running balance walk: reconstructs `computed_end_balance` (supporting sparse
//!    end-of-day balances such as BCA) and rejects even a Rp 1 discrepancy with the offending
//!    row number.
//! 3. Footer aggregate verification: sum of incoming/outgoing rows and optional CR/DB row counts
//!    must match the statement summary 100%.

use rust_decimal::Decimal;

use crate::{
    domain::statement_import::{
        ParsedStatement, StatementDirection, VerifiedStatement, VerifiedStatementRow,
    },
    pkg::{
        error::{
            payload::{AppError, AppResult, FieldViolation},
            reason::ErrorReason,
        },
        parser::fingerprint::{compute_dedup_fingerprint, FingerprintInput},
    },
};

fn checksum_error(
    message: impl Into<String>,
    field: impl Into<String>,
    detail: impl Into<String>,
) -> AppError {
    AppError::unprocessable(
        ErrorReason::StatementChecksumMismatch,
        message,
        Some(vec![FieldViolation::new(field, detail)]),
    )
}

/// Verify mathematical integrity of a `ParsedStatement`, compute running balances for every row
/// (including sparse mid-day rows), and attach deterministic SHA-256 deduplication fingerprints.
pub fn verify(statement: ParsedStatement, file_sha256: String) -> AppResult<VerifiedStatement> {
    // 1. Validate statement period bounds and non-negative summary aggregates.
    if statement.period_end < statement.period_start {
        return Err(checksum_error(
            "Periode tanggal akhir mutasi lebih awal dari tanggal mulai",
            "periodEnd",
            format!(
                "period_end ({}) < period_start ({})",
                statement.period_end, statement.period_start
            ),
        ));
    }

    if statement.total_incoming < Decimal::ZERO || statement.total_outgoing < Decimal::ZERO {
        return Err(checksum_error(
            "Total mutasi masuk/keluar pada ringkasan tidak boleh bernilai negatif",
            "summary",
            format!(
                "total_incoming={}, total_outgoing={}",
                statement.total_incoming, statement.total_outgoing
            ),
        ));
    }

    // 2. Verify statement summary equation: starting + incoming - outgoing == ending.
    let expected_summary_ending =
        statement.starting_balance + statement.total_incoming - statement.total_outgoing;
    if expected_summary_ending != statement.ending_balance {
        let diff = expected_summary_ending - statement.ending_balance;
        return Err(checksum_error(
            format!(
                "Ringkasan saldo mutasi tidak seimbang (selisih {diff}): awal {} + masuk {} - keluar {} != akhir {}",
                statement.starting_balance,
                statement.total_incoming,
                statement.total_outgoing,
                statement.ending_balance
            ),
            "endingBalance",
            format!(
                "Saldo akhir terhitung {expected_summary_ending}, tercetak {} (selisih {diff})",
                statement.ending_balance
            ),
        ));
    }

    // 3. Walk rows chronologically, tracking running balance and per-row discrepancies.
    let mut running = statement.starting_balance;
    let mut sum_incoming = Decimal::ZERO;
    let mut sum_outgoing = Decimal::ZERO;
    let mut count_incoming: usize = 0;
    let mut count_outgoing: usize = 0;
    let mut verified_rows = Vec::with_capacity(statement.rows.len());

    for (idx, row) in statement.rows.iter().enumerate() {
        let fallback_idx = u32::try_from(idx + 1).unwrap_or(u32::MAX);
        let row_num = if row.row_index == 0 {
            fallback_idx
        } else {
            row.row_index
        };

        if row.amount <= Decimal::ZERO {
            return Err(checksum_error(
                format!("Nominal transaksi tidak valid pada baris #{row_num}"),
                format!("rows[{row_num}]"),
                format!("Baris #{row_num} memiliki nominal <= 0 ({})", row.amount),
            ));
        }

        match row.direction {
            StatementDirection::Incoming => {
                running += row.amount;
                sum_incoming += row.amount;
                count_incoming += 1;
            }
            StatementDirection::Outgoing => {
                running -= row.amount;
                sum_outgoing += row.amount;
                count_outgoing += 1;
            }
        }

        if let Some(printed_balance) = row.statement_end_balance {
            if running != printed_balance {
                let diff = running - printed_balance;
                return Err(checksum_error(
                    format!(
                        "Ketidakcocokan saldo berjalan pada baris #{row_num}: terhitung {running}, tercetak {printed_balance} (selisih {diff})"
                    ),
                    format!("rows[{row_num}]"),
                    format!(
                        "Baris #{row_num} ({}): saldo berjalan terhitung {running} != saldo mutasi {printed_balance} (selisih {diff})",
                        row.cleaned_description
                    ),
                ));
            }
        }

        let dedup_fingerprint = compute_dedup_fingerprint(&FingerprintInput {
            institution_code: &statement.institution_code,
            account_number: statement.account_number.as_deref(),
            transaction_date: row.transaction_date,
            direction: row.direction,
            amount: row.amount,
            computed_end_balance: running,
            raw_description: &row.raw_description,
        });

        verified_rows.push(VerifiedStatementRow {
            row: row.clone(),
            computed_end_balance: running,
            dedup_fingerprint,
        });
    }

    // 4. Verify aggregate row sums and optional CR/DB row counts against statement footer.
    let last_row_num = statement.rows.last().map_or(0, |r| r.row_index);

    if sum_incoming != statement.total_incoming {
        let diff = sum_incoming - statement.total_incoming;
        return Err(checksum_error(
            format!(
                "Total mutasi masuk baris ({sum_incoming}) tidak cocok dengan ringkasan ({}) hingga baris #{last_row_num}",
                statement.total_incoming
            ),
            format!("rows[{last_row_num}]"),
            format!(
                "Selisih total masuk {diff}: hasil jumlah baris {sum_incoming} != ringkasan {}",
                statement.total_incoming
            ),
        ));
    }

    if sum_outgoing != statement.total_outgoing {
        let diff = sum_outgoing - statement.total_outgoing;
        return Err(checksum_error(
            format!(
                "Total mutasi keluar baris ({sum_outgoing}) tidak cocok dengan ringkasan ({}) hingga baris #{last_row_num}",
                statement.total_outgoing
            ),
            format!("rows[{last_row_num}]"),
            format!(
                "Selisih total keluar {diff}: hasil jumlah baris {sum_outgoing} != ringkasan {}",
                statement.total_outgoing
            ),
        ));
    }

    if running != statement.ending_balance {
        let diff = running - statement.ending_balance;
        return Err(checksum_error(
            format!(
                "Saldo akhir terhitung ({running}) tidak cocok dengan saldo akhir mutasi ({}) pada baris #{last_row_num}",
                statement.ending_balance
            ),
            format!("rows[{last_row_num}]"),
            format!(
                "Saldo akhir setelah baris #{last_row_num} adalah {running}, seharusnya {} (selisih {diff})",
                statement.ending_balance
            ),
        ));
    }

    if let Some(expected_in) = statement.expected_incoming_count {
        if count_incoming != expected_in {
            return Err(checksum_error(
                format!(
                    "Jumlah transaksi masuk ({count_incoming}) tidak cocok dengan footer mutasi ({expected_in})"
                ),
                "expectedIncomingCount",
                format!("Terbaca {count_incoming} transaksi masuk, tertulis {expected_in}"),
            ));
        }
    }

    if let Some(expected_out) = statement.expected_outgoing_count {
        if count_outgoing != expected_out {
            return Err(checksum_error(
                format!(
                    "Jumlah transaksi keluar ({count_outgoing}) tidak cocok dengan footer mutasi ({expected_out})"
                ),
                "expectedOutgoingCount",
                format!("Terbaca {count_outgoing} transaksi keluar, tertulis {expected_out}"),
            ));
        }
    }

    Ok(VerifiedStatement {
        statement,
        file_sha256,
        rows: verified_rows,
    })
}
