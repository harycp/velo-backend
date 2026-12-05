use axum::{body::to_bytes, http::StatusCode, response::IntoResponse};
use rust_decimal::Decimal;
use secrecy::SecretString;
use time::Month;
use velo_backend::{
    domain::statement_import::{StatementDirection, StatementFileFormat},
    pkg::{
        error::{code::ResponseCode, reason::ErrorReason},
        parser::{
            mandiri_pdf::MandiriPdfParser, pdf_extractor::extract_statement, StatementParser,
            StatementParserRegistry,
        },
    },
};

use crate::helpers::{build_encrypted_pdf_from_pages, build_pdf_from_pages, date};

fn build_mandiri_spans(tamper_amount: Option<&str>) -> Vec<Vec<(f32, f32, &str)>> {
    // Saldo Awal: 2.000.000,00
    // +1.500.000,00 (Transfer Masuk BCA) -> 3.500.000,00
    // -150.000,00   (QRIS Kopi Kenangan) -> 3.350.000,00
    // -100.000,00   (Top-Up ShopeePay)   -> 3.250.000,00
    // -200.000,00   (Tarik Tunai ATM)    -> 3.050.000,00
    // -12.500,00    (Biaya Admin)        -> 3.037.500,00
    // +2.500,00     (Bunga Tabungan)     -> 3.040.000,00
    // Dana Masuk: 1.502.500,00 | Dana Keluar: 462.500,00 | Saldo Akhir: 3.040.000,00
    let page1 = vec![
        (40.0, 800.0, "Livin' by Mandiri - e-Statement"),
        (40.0, 770.0, "Nama Pemilik"),
        (160.0, 770.0, ":"),
        (180.0, 770.0, "BUDI SANTOSO"),
        (40.0, 752.0, "No. Rekening"),
        (160.0, 752.0, ":"),
        (180.0, 752.0, "133-00-1234567-8"),
        (40.0, 734.0, "Periode"),
        (160.0, 734.0, ":"),
        (180.0, 734.0, "01 Okt 2026 - 31 Okt 2026"),
        (360.0, 770.0, "Saldo Awal"),
        (470.0, 770.0, "2.000.000,00"),
        (360.0, 752.0, "Dana Masuk"),
        (470.0, 752.0, "1.502.500,00"),
        (360.0, 734.0, "Dana Keluar"),
        (470.0, 734.0, "462.500,00"),
        (360.0, 716.0, "Saldo Akhir"),
        (470.0, 716.0, "3.040.000,00"),
        // Table headers
        (40.0, 660.0, "Tanggal"),
        (140.0, 660.0, "Keterangan"),
        (350.0, 660.0, "Nominal"),
        (465.0, 660.0, "Saldo"),
        // Row 1: Transfer Masuk BCA (+1.500.000,00)
        (40.0, 620.0, "05 Okt 2026"),
        (40.0, 608.0, "09:15:30 WIB"),
        (140.0, 620.0, "Transfer BI-FAST dari BCA 5770001234"),
        (140.0, 608.0, "BUDI SANTOSO"),
        (350.0, 620.0, "+1.500.000,00"),
        (465.0, 620.0, "3.500.000,00"),
        // Row 2: QRIS Payment (-150.000,00) with inline WIB timestamp
        (40.0, 565.0, "10 Okt 2026 14:23:15 WIB"),
        (140.0, 565.0, "Pembayaran QRIS Kopi Kenangan"),
        (350.0, 565.0, tamper_amount.unwrap_or("-150.000,00")),
        (465.0, 565.0, "3.350.000,00"),
        // Row 3: Top-Up ShopeePay (-100.000,00)
        (40.0, 515.0, "15 Okt 2026"),
        (40.0, 503.0, "18:05:00 WIB"),
        (140.0, 515.0, "Top-Up ShopeePay 89308120009999"),
        (350.0, 515.0, "-100.000,00"),
        (465.0, 515.0, "3.250.000,00"),
        // Row 4: Tarik Tunai ATM (-200.000,00)
        (40.0, 465.0, "20 Okt 2026"),
        (40.0, 453.0, "11:40:10 WIB"),
        (140.0, 465.0, "Tarik Tunai ATM Mandiri"),
        (350.0, 465.0, "-200.000,00"),
        (465.0, 465.0, "3.050.000,00"),
        // Row 5: Biaya Admin (-12.500,00)
        (40.0, 415.0, "30 Okt 2026"),
        (140.0, 415.0, "Biaya Admin Bulanan"),
        (350.0, 415.0, "-12.500,00"),
        (465.0, 415.0, "3.037.500,00"),
        // Row 6: Bunga Tabungan (+2.500,00)
        (40.0, 370.0, "31 Okt 2026"),
        (140.0, 370.0, "Bunga Tabungan"),
        (350.0, 370.0, "+2.500,00"),
        (465.0, 370.0, "3.040.000,00"),
        // Footer
        (
            40.0,
            60.0,
            "PT Bank Mandiri (Persero) Tbk berizin dan diawasi OJK.",
        ),
    ];
    vec![page1]
}

#[tokio::test]
async fn mandiri_encrypted_pdf_enforces_422_password_required_invalid_and_full_parse() {
    let encrypted_pdf = build_encrypted_pdf_from_pages(build_mandiri_spans(None), "15081995");
    let registry = StatementParserRegistry::with_default_parsers();

    // 1. Encrypted PDF WITHOUT password -> HTTP 422 with JSON status `"PDF_PASSWORD_REQUIRED"`
    let err_missing = registry
        .parse_and_verify(&encrypted_pdf, "livin_mandiri_oct.pdf", None)
        .unwrap_err();
    assert_eq!(err_missing.code, ResponseCode::UnprocessableEntity);
    assert_eq!(err_missing.reason, ErrorReason::PdfPasswordRequired);

    let http_resp = err_missing.into_response();
    assert_eq!(http_resp.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let body_bytes = to_bytes(http_resp.into_body(), 1024 * 64)
        .await
        .expect("read envelope body");
    let json: serde_json::Value = serde_json::from_slice(&body_bytes).expect("valid json");
    assert_eq!(json["code"], 422);
    assert_eq!(json["status"], "PDF_PASSWORD_REQUIRED");

    // 2. Encrypted PDF with WRONG DDMMYYYY password -> HTTP 422 `INVALID_PDF_PASSWORD`
    let err_wrong = registry
        .parse_and_verify(
            &encrypted_pdf,
            "livin_mandiri_oct.pdf",
            Some(SecretString::from("01011990".to_string())),
        )
        .unwrap_err();
    assert_eq!(err_wrong.code, ResponseCode::UnprocessableEntity);
    assert_eq!(err_wrong.reason, ErrorReason::InvalidPdfPassword);

    // 3. Encrypted PDF with RIGHT DDMMYYYY password -> decrypts in RAM & passes 100% checksum!
    let verified = registry
        .parse_and_verify(
            &encrypted_pdf,
            "livin_mandiri_oct.pdf",
            Some(SecretString::from("15081995".to_string())),
        )
        .expect("mandiri encrypted pdf parses with exact checksum");

    let stmt = &verified.statement;
    assert_eq!(stmt.institution_code, "MANDIRI");
    assert_eq!(stmt.file_format, StatementFileFormat::Pdf);
    assert_eq!(stmt.account_number.as_deref(), Some("1330012345678"));
    assert_eq!(stmt.holder_name.as_deref(), Some("BUDI SANTOSO"));
    assert_eq!(stmt.period_start, date(2026, Month::October, 1));
    assert_eq!(stmt.period_end, date(2026, Month::October, 31));
    assert_eq!(stmt.starting_balance, Decimal::new(200_000_000, 2));
    assert_eq!(stmt.total_incoming, Decimal::new(150_250_000, 2));
    assert_eq!(stmt.total_outgoing, Decimal::new(46_250_000, 2));
    assert_eq!(stmt.ending_balance, Decimal::new(304_000_000, 2));
    assert_eq!(verified.rows.len(), 6);

    // Row 1: Transfer from BCA + WIB timestamp
    assert_eq!(
        verified.rows[0].row.transaction_date,
        date(2026, Month::October, 5)
    );
    assert_eq!(verified.rows[0].row.direction, StatementDirection::Incoming);
    assert_eq!(
        verified.rows[0].row.counterparty_bank.as_deref(),
        Some("BCA")
    );
    assert_eq!(
        verified.rows[0].row.counterparty_account.as_deref(),
        Some("5770001234")
    );
    assert_eq!(verified.rows[0].row.sub_type.as_deref(), Some("Transfer"));
    assert_eq!(verified.rows[0].row.notes.as_deref(), Some("09:15:30 WIB"));

    // Row 2: Inline WIB timestamp + QRIS `-150.000,00`
    assert_eq!(verified.rows[1].row.direction, StatementDirection::Outgoing);
    assert_eq!(verified.rows[1].row.amount, Decimal::new(15_000_000, 2));
    assert_eq!(verified.rows[1].row.notes.as_deref(), Some("14:23:15 WIB"));
    assert_eq!(verified.rows[1].row.sub_type.as_deref(), Some("Payment"));

    // Row 3..6 classifications
    assert_eq!(
        verified.rows[2].row.sub_type.as_deref(),
        Some("Top Up - eWallet")
    );
    assert_eq!(
        verified.rows[2].row.counterparty_bank.as_deref(),
        Some("SHOPEEPAY")
    );
    assert_eq!(
        verified.rows[3].row.sub_type.as_deref(),
        Some("Cash Withdrawal")
    );
    assert_eq!(verified.rows[4].row.sub_type.as_deref(), Some("Admin Fee"));
    assert!(verified.rows[5].row.is_micro_interest);
}

#[test]
fn mandiri_rejects_one_rupiah_tampering_and_wrong_format() {
    let tampered = build_pdf_from_pages(build_mandiri_spans(Some("-150.001,00")));
    let registry = StatementParserRegistry::with_default_parsers();

    let err = registry
        .parse_and_verify(&tampered, "mandiri_tampered.pdf", None)
        .unwrap_err();
    assert_eq!(err.code, ResponseCode::UnprocessableEntity);
    assert_eq!(err.reason, ErrorReason::StatementChecksumMismatch);
    assert_eq!(err.details.expect("details")[0].field, "rows[2]");

    let csv = extract_statement(b"a,b\n1,2\n", "test.csv", None).expect("extract csv");
    assert!(!MandiriPdfParser.can_parse(&csv));
}
