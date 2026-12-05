use rust_decimal::Decimal;
use time::Month;
use velo_backend::{
    domain::statement_import::{StatementDirection, StatementFileFormat},
    pkg::{
        error::{code::ResponseCode, reason::ErrorReason},
        parser::{
            jago_pdf::JagoPdfParser, pdf_extractor::extract_statement, StatementParser,
            StatementParserRegistry,
        },
    },
};

use crate::helpers::{build_pdf_from_pages, date};

fn build_jago_pocket_pdf(tamper_amount: Option<&str>) -> Vec<u8> {
    // Saldo Awal: 4.000.000
    // +1.370.000 (Transfer Masuk dari SeaBank 901234567890) -> 5.370.000
    // -100.000   (Transfer Keluar ke SeaBank 901234567890)  -> 5.270.000
    // -45.000    (QRIS Kopi Kenangan)                       -> 5.225.000
    // -100.000   (Tarik Tunai ATM)                          -> 5.125.000
    // +1.250     (Bunga Kantong)                            -> 5.126.250
    // Uang Masuk: 1.371.250 | Uang Keluar: 245.000 | Saldo Akhir: 5.126.250
    let page1 = vec![
        (40.0, 800.0, "PT Bank Jago Tbk - Riwayat Transaksi Kantong"),
        (40.0, 772.0, "No. Referensi: JG-202610-POCKET01"),
        (40.0, 754.0, "Nama Pemilik: BUDI SANTOSO"),
        (40.0, 736.0, "Nomor Kantong: 108700001111"),
        (40.0, 718.0, "Periode: 01 Okt 2026 - 31 Okt 2026"),
        (360.0, 772.0, "Saldo Awal"),
        (475.0, 772.0, "Rp 4.000.000"),
        (360.0, 754.0, "Total Uang Masuk"),
        (475.0, 754.0, "+Rp 1.371.250"),
        (360.0, 736.0, "Total Uang Keluar"),
        (475.0, 736.0, "-Rp 245.000"),
        (360.0, 718.0, "Saldo Akhir"),
        (475.0, 718.0, "Rp 5.126.250"),
        // Table headers
        (40.0, 660.0, "Tanggal & Waktu"),
        (135.0, 660.0, "Sumber/Tujuan"),
        (270.0, 660.0, "Rincian Transaksi"),
        (395.0, 660.0, "Jumlah"),
        (485.0, 660.0, "Saldo"),
        // Row 1: Incoming transfer from SeaBank
        (40.0, 620.0, "04 Okt 2026"),
        (40.0, 608.0, "10:12 WIB"),
        (135.0, 620.0, "SEABANK 901234567890"),
        (135.0, 608.0, "Budi Santoso"),
        (270.0, 620.0, "Transfer Masuk"),
        (395.0, 620.0, "+1.370.000"),
        (485.0, 620.0, "5.370.000"),
        // Row 2: Outgoing transfer back to SeaBank
        (40.0, 565.0, "07 Okt 2026"),
        (40.0, 553.0, "15:40 WIB"),
        (135.0, 565.0, "SEABANK 901234567890"),
        (270.0, 565.0, "Transfer Keluar"),
        (395.0, 565.0, tamper_amount.unwrap_or("-100.000")),
        (485.0, 565.0, "5.270.000"),
        // Row 3: QRIS Payment
        (40.0, 515.0, "12 Okt 2026"),
        (135.0, 515.0, "Kopi Kenangan"),
        (270.0, 515.0, "Pembayaran QRIS"),
        (395.0, 515.0, "-45.000"),
        (485.0, 515.0, "5.225.000"),
        // Row 4: Tarik Tunai ATM
        (40.0, 465.0, "18 Okt 2026"),
        (135.0, 465.0, "ATM Bersama"),
        (270.0, 465.0, "Tarik Tunai ATM"),
        (395.0, 465.0, "-100.000"),
        (485.0, 465.0, "5.125.000"),
        // Row 5: Bunga Kantong
        (40.0, 415.0, "31 Okt 2026"),
        (135.0, 415.0, "Bunga Kantong"),
        (270.0, 415.0, "Bunga Tabungan"),
        (395.0, 415.0, "+1.250"),
        (485.0, 415.0, "5.126.250"),
        // Footer
        (40.0, 55.0, "PT Bank Jago Tbk berizin dan diawasi oleh OJK."),
    ];
    build_pdf_from_pages(vec![page1])
}

#[test]
fn jago_pocket_pdf_full_regression_and_checksum_verification() {
    let pdf_bytes = build_jago_pocket_pdf(None);
    let registry = StatementParserRegistry::with_default_parsers();

    let verified = registry
        .parse_and_verify(&pdf_bytes, "jago_pocket_oct.pdf", None)
        .expect("jago pocket pdf passes 100% checksum");

    let stmt = &verified.statement;
    assert_eq!(stmt.institution_code, "JAGO");
    assert_eq!(stmt.file_format, StatementFileFormat::Pdf);
    assert_eq!(stmt.serial_number.as_deref(), Some("JG-202610-POCKET01"));
    assert_eq!(stmt.account_number.as_deref(), Some("108700001111"));
    assert_eq!(stmt.holder_name.as_deref(), Some("BUDI SANTOSO"));
    assert_eq!(stmt.period_start, date(2026, Month::October, 1));
    assert_eq!(stmt.period_end, date(2026, Month::October, 31));
    assert_eq!(stmt.starting_balance, Decimal::from(4_000_000));
    assert_eq!(stmt.total_incoming, Decimal::from(1_371_250));
    assert_eq!(stmt.total_outgoing, Decimal::from(245_000));
    assert_eq!(stmt.ending_balance, Decimal::from(5_126_250));
    assert_eq!(verified.rows.len(), 5);

    // Row 1: Incoming transfer from SeaBank pocket/account
    assert_eq!(
        verified.rows[0].row.transaction_date,
        date(2026, Month::October, 4)
    );
    assert_eq!(verified.rows[0].row.direction, StatementDirection::Incoming);
    assert_eq!(
        verified.rows[0].row.counterparty_bank.as_deref(),
        Some("SEABANK")
    );
    assert_eq!(
        verified.rows[0].row.counterparty_account.as_deref(),
        Some("901234567890")
    );
    assert_eq!(verified.rows[0].row.sub_type.as_deref(), Some("Transfer"));
    assert_eq!(verified.rows[0].row.notes.as_deref(), Some("10:12 WIB"));

    // Row 3: QRIS Kopi Kenangan
    assert_eq!(verified.rows[2].row.cleaned_description, "Kopi Kenangan");
    assert_eq!(verified.rows[2].row.sub_type.as_deref(), Some("Payment"));

    // Row 4: Cash Withdrawal
    assert_eq!(
        verified.rows[3].row.sub_type.as_deref(),
        Some("Cash Withdrawal")
    );

    // Row 5: Bunga Kantong (micro-interest)
    assert!(verified.rows[4].row.is_micro_interest);
    assert_eq!(
        verified.rows[4].computed_end_balance,
        Decimal::from(5_126_250)
    );
}

#[test]
fn jago_pocket_pdf_rejects_one_rupiah_tampering_and_wrong_format() {
    let tampered = build_jago_pocket_pdf(Some("-100.001"));
    let registry = StatementParserRegistry::with_default_parsers();

    let err = registry
        .parse_and_verify(&tampered, "jago_tampered.pdf", None)
        .unwrap_err();
    assert_eq!(err.code, ResponseCode::UnprocessableEntity);
    assert_eq!(err.reason, ErrorReason::StatementChecksumMismatch);
    assert_eq!(err.details.expect("details")[0].field, "rows[2]");

    let csv = extract_statement(b"a,b\n1,2\n", "test.csv", None).expect("extract csv");
    assert!(!JagoPdfParser.can_parse(&csv));
}
