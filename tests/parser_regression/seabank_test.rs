use rust_decimal::Decimal;
use time::Month;
use velo_backend::{
    domain::statement_import::{StatementDirection, StatementFileFormat},
    pkg::{
        error::{code::ResponseCode, reason::ErrorReason},
        parser::{
            pdf_extractor::extract_statement, seabank_pdf::SeaBankPdfParser, StatementParser,
            StatementParserRegistry,
        },
    },
};

use crate::helpers::{build_pdf_from_pages, date};

fn push_seabank_page_header(spans: &mut Vec<(f32, f32, &str)>, header_y: f32) {
    spans.push((455.9, 801.6, "BANK STATEMENT"));
    spans.push((413.55, 787.6, "S/N S01-261031SANITZ01"));
    spans.push((488.52, 773.6, "01 NOV 2026"));
    spans.push((48.5, header_y, "DATE"));
    spans.push((147.95, header_y, "TRANSACTION"));
    spans.push((285.52, header_y, "OUTGOING"));
    spans.push((327.23, header_y, "(IDR)"));
    spans.push((388.83, header_y, "INCOMING"));
    spans.push((429.67, header_y, "(IDR)"));
    spans.push((474.55, header_y, "END BALANCE"));
    spans.push((529.15, header_y, "(IDR)"));
}

/// Build a sanitized 2-page SeaBank PDF exercising EVERY forensic row pattern:
/// daily interest, wrapped QRIS merchant, cash withdrawal, outgoing/incoming bank transfers,
/// Refund - Shopee, twin same-day PT INDOSAT Tbk, Others (no sub-type), ShopeePay + Spotify note,
/// Top Up - eWallet + Fee, plus trailing General/Terms disclaimer footer.
fn build_full_seabank_fixture(tamper_row_amount: Option<&str>, swap_x_direction: bool) -> Vec<u8> {
    // Starting: 6.925.828
    // Incoming: 474 + 100.000 + 52.515 = 152.989
    // Outgoing: 15.000 + 100.000 + 1.370.000 + 15.000 + 15.000 + 15.000 + 29.900 + 20.000 + 1.000 = 1.580.900
    // Ending:   6.925.828 + 152.989 - 1.580.900 = 5.497.917
    let mut p1: Vec<(f32, f32, &str)> = Vec::new();
    push_seabank_page_header(&mut p1, 402.43);

    // Header metadata + ACCOUNT SUMMARY
    p1.push((40.0, 723.78, "BUDI SANTOSO"));
    p1.push((40.0, 704.75, "SEABANK ACCOUNT: 901234567890"));
    p1.push((397.77, 650.0, "cs@seabank.co.id"));
    p1.push((229.75, 590.7, "ACCOUNT SUMMARY"));
    p1.push((232.75, 574.25, "01 OCT 2026 to 31 OCT 2026"));
    p1.push((48.5, 543.83, "ACCOUNT"));
    p1.push((147.93, 544.03, "STARTING BALANCE"));
    p1.push((259.0, 544.03, "TOTAL OUTGOING"));
    p1.push((362.3, 544.03, "TOTAL INCOMING"));
    p1.push((461.25, 544.03, "ENDING BALANCE"));
    p1.push((48.5, 512.75, "SAVINGS"));
    p1.push((200.3, 512.75, "6.925.828"));
    p1.push((302.75, 512.75, "1.580.900"));
    p1.push((405.2, 512.75, "152.989"));
    p1.push((504.67, 512.75, "5.497.917"));
    p1.push((187.27, 433.3, "SAVINGS - TRANSACTION DETAILS"));

    // Row 1: Daily Savings Interest (+474 -> 6.926.302)
    p1.push((48.5, 368.85, "01 OCT"));
    p1.push((147.95, 375.35, "Savings Interest"));
    p1.push((147.95, 361.73, "Interest"));
    p1.push((430.15, 368.85, "474"));
    p1.push((504.67, 368.85, "6.926.302"));

    // Row 2: Multi-line QRIS merchant (-15.000 -> 6.911.302)
    let row2_amt = tamper_row_amount.unwrap_or("15.000");
    let row2_x = if swap_x_direction { 417.67 } else { 315.23 };
    p1.push((48.5, 318.85, "02 OCT"));
    p1.push((147.95, 330.85, "Bubur Ayam Cirebon"));
    p1.push((147.95, 319.85, "Pak He"));
    p1.push((147.95, 306.23, "Payment"));
    p1.push((row2_x, 318.85, row2_amt));
    p1.push((504.67, 318.85, "6.911.302"));

    // Row 3: Indomaret Cash Withdrawal (-100.000 -> 6.811.302)
    p1.push((48.5, 268.85, "02 OCT"));
    p1.push((147.95, 275.35, "Indomaret"));
    p1.push((147.95, 261.73, "Cash Withdrawal"));
    p1.push((310.17, 268.85, "100.000"));
    p1.push((504.67, 268.85, "6.811.302"));

    // Row 4: Outgoing Transfer to JAGO (-1.370.000 -> 5.441.302)
    p1.push((48.5, 215.85, "04 OCT"));
    p1.push((147.95, 228.85, "Budi Santoso"));
    p1.push((147.95, 215.23, "JAGO 108700001111"));
    p1.push((147.95, 202.23, "Transfer"));
    p1.push((302.75, 215.85, "1.370.000"));
    p1.push((504.67, 215.85, "5.441.302"));

    // Row 5: Incoming Transfer from BCA (+100.000 -> 5.541.302)
    p1.push((48.5, 160.85, "07 OCT"));
    p1.push((147.95, 173.85, "BUDI SANTOSO"));
    p1.push((147.95, 160.23, "BCA 5770001234"));
    p1.push((147.95, 147.23, "Transfer"));
    p1.push((412.63, 160.85, "100.000"));
    p1.push((504.67, 160.85, "5.541.302"));

    // Row 6: Incoming Refund - Shopee (+52.515 -> 5.593.817)
    p1.push((48.5, 110.85, "22 OCT"));
    p1.push((147.95, 117.35, "Refund - Shopee"));
    p1.push((147.95, 103.73, "Payment"));
    p1.push((417.67, 110.85, "52.515"));
    p1.push((504.67, 110.85, "5.593.817"));

    // Page 2
    let mut p2: Vec<(f32, f32, &str)> = Vec::new();
    push_seabank_page_header(&mut p2, 726.33);

    // Row 7: Others (no sub-type, -15.000 -> 5.578.817)
    p2.push((48.5, 687.25, "26 OCT"));
    p2.push((147.95, 689.25, "Others"));
    p2.push((315.23, 687.25, "15.000"));
    p2.push((504.67, 687.25, "5.578.817"));

    // Row 8: Twin same-day #1 PT INDOSAT Tbk (-15.000 -> 5.563.817)
    p2.push((48.5, 641.25, "26 OCT"));
    p2.push((147.95, 647.75, "PT INDOSAT Tbk"));
    p2.push((147.95, 634.13, "Payment"));
    p2.push((315.23, 641.25, "15.000"));
    p2.push((504.67, 641.25, "5.563.817"));

    // Row 9: Twin same-day #2 PT INDOSAT Tbk (-15.000 -> 5.548.817)
    p2.push((48.5, 595.25, "26 OCT"));
    p2.push((147.95, 601.75, "PT INDOSAT Tbk"));
    p2.push((147.95, 588.13, "Payment"));
    p2.push((315.23, 595.25, "15.000"));
    p2.push((504.67, 595.25, "5.548.817"));

    // Row 10: ShopeePay + Payment + Spotify 3rd-line note (-29.900 -> 5.518.917)
    p2.push((48.5, 542.25, "28 OCT"));
    p2.push((147.95, 555.25, "ShopeePay"));
    p2.push((147.95, 541.63, "Payment"));
    p2.push((147.95, 528.63, "Spotify"));
    p2.push((315.23, 542.25, "29.900"));
    p2.push((504.67, 542.25, "5.518.917"));

    // Row 11: Top Up - eWallet GoPay (-20.000 -> 5.498.917)
    p2.push((48.5, 488.25, "29 OCT"));
    p2.push((147.95, 501.25, "GOPAY Bxxx Sxxxxxx"));
    p2.push((147.95, 487.63, "GoPay 081200009999"));
    p2.push((147.95, 474.63, "Top Up - eWallet"));
    p2.push((315.23, 488.25, "20.000"));
    p2.push((504.67, 488.25, "5.498.917"));

    // Row 12: Top Up Fee (-1.000 -> 5.497.917)
    p2.push((48.5, 438.25, "29 OCT"));
    p2.push((147.95, 444.75, "Fee"));
    p2.push((147.95, 431.13, "Top Up - eWallet"));
    p2.push((320.27, 438.25, "1.000"));
    p2.push((504.67, 438.25, "5.497.917"));

    // Trailing legal disclaimer footer (must NEVER bleed into row 12)
    p2.push((48.5, 360.0, "General"));
    p2.push((48.5, 345.0, "This is a system-generated e-Statement."));
    p2.push((48.5, 320.0, "Terms of Service"));
    p2.push((
        48.5,
        305.0,
        "PT Bank Seabank Indonesia is registered by OJK.",
    ));

    build_pdf_from_pages(vec![p1, p2])
}

#[test]
fn seabank_full_regression_all_row_variations_and_exact_checksum() {
    let pdf_bytes = build_full_seabank_fixture(None, false);
    let registry = StatementParserRegistry::with_default_parsers();

    let verified = registry
        .parse_and_verify(&pdf_bytes, "seabank_oct_2026.pdf", None)
        .expect("seabank full regression passes 100% checksum");

    let stmt = &verified.statement;
    assert_eq!(stmt.institution_code, "SEABANK");
    assert_eq!(stmt.file_format, StatementFileFormat::Pdf);
    assert_eq!(stmt.serial_number.as_deref(), Some("S01-261031SANITZ01"));
    assert_eq!(stmt.account_number.as_deref(), Some("901234567890"));
    assert_eq!(stmt.holder_name.as_deref(), Some("BUDI SANTOSO"));
    assert_eq!(stmt.period_start, date(2026, Month::October, 1));
    assert_eq!(stmt.period_end, date(2026, Month::October, 31));
    assert_eq!(stmt.starting_balance, Decimal::from(6_925_828));
    assert_eq!(stmt.total_incoming, Decimal::from(152_989));
    assert_eq!(stmt.total_outgoing, Decimal::from(1_580_900));
    assert_eq!(stmt.ending_balance, Decimal::from(5_497_917));
    assert_eq!(verified.rows.len(), 12);

    // Row 1: Savings Interest
    let r1 = &verified.rows[0].row;
    assert_eq!(r1.transaction_date, date(2026, Month::October, 1));
    assert_eq!(r1.direction, StatementDirection::Incoming);
    assert_eq!(r1.amount, Decimal::from(474));
    assert_eq!(r1.sub_type.as_deref(), Some("Interest"));
    assert!(r1.is_micro_interest);

    // Row 2: Multi-line wrapped QRIS merchant
    let r2 = &verified.rows[1].row;
    assert_eq!(r2.cleaned_description, "Bubur Ayam Cirebon Pak He");
    assert_eq!(
        r2.counterparty_name.as_deref(),
        Some("Bubur Ayam Cirebon Pak He")
    );
    assert_eq!(r2.sub_type.as_deref(), Some("Payment"));
    assert_eq!(r2.counterparty_bank, None);

    // Row 3: Indomaret Cash Withdrawal
    let r3 = &verified.rows[2].row;
    assert_eq!(r3.cleaned_description, "Indomaret");
    assert_eq!(r3.sub_type.as_deref(), Some("Cash Withdrawal"));

    // Row 4: Transfer to JAGO pocket
    let r4 = &verified.rows[3].row;
    assert_eq!(r4.direction, StatementDirection::Outgoing);
    assert_eq!(r4.counterparty_name.as_deref(), Some("Budi Santoso"));
    assert_eq!(r4.counterparty_bank.as_deref(), Some("JAGO"));
    assert_eq!(r4.counterparty_account.as_deref(), Some("108700001111"));
    assert_eq!(r4.sub_type.as_deref(), Some("Transfer"));

    // Row 5: Incoming transfer from BCA
    let r5 = &verified.rows[4].row;
    assert_eq!(r5.direction, StatementDirection::Incoming);
    assert_eq!(r5.counterparty_bank.as_deref(), Some("BCA"));
    assert_eq!(r5.counterparty_account.as_deref(), Some("5770001234"));

    // Row 6: Refund - Shopee
    let r6 = &verified.rows[5].row;
    assert_eq!(r6.direction, StatementDirection::Incoming);
    assert_eq!(r6.cleaned_description, "Refund - Shopee");
    assert_eq!(r6.amount, Decimal::from(52_515));

    // Row 7: Sub-type-less `Others`
    let r7 = &verified.rows[6].row;
    assert_eq!(r7.cleaned_description, "Others");
    assert_eq!(r7.sub_type, None);

    // Rows 8 & 9: Twin same-day PT INDOSAT Tbk Rp 15.000 -> distinct fingerprints!
    assert_eq!(verified.rows[7].row.cleaned_description, "PT INDOSAT Tbk");
    assert_eq!(verified.rows[8].row.cleaned_description, "PT INDOSAT Tbk");
    assert_eq!(
        verified.rows[7].row.transaction_date,
        verified.rows[8].row.transaction_date
    );
    assert_ne!(
        verified.rows[7].dedup_fingerprint,
        verified.rows[8].dedup_fingerprint
    );

    // Row 10: ShopeePay / Payment / Spotify 3rd-line note
    let r10 = &verified.rows[9].row;
    assert_eq!(r10.counterparty_name.as_deref(), Some("ShopeePay"));
    assert_eq!(r10.sub_type.as_deref(), Some("Payment"));
    assert_eq!(r10.notes.as_deref(), Some("Spotify"));
    assert_eq!(r10.cleaned_description, "ShopeePay - Spotify");

    // Row 11 & 12: Top Up GoPay + paired Fee
    let r11 = &verified.rows[10].row;
    assert_eq!(r11.counterparty_bank.as_deref(), Some("GoPay"));
    assert_eq!(r11.counterparty_account.as_deref(), Some("081200009999"));
    assert_eq!(r11.sub_type.as_deref(), Some("Top Up - eWallet"));

    let r12 = &verified.rows[11].row;
    assert_eq!(r12.cleaned_description, "Fee");
    assert_eq!(r12.sub_type.as_deref(), Some("Top Up - eWallet"));
    assert_eq!(r12.amount, Decimal::from(1_000));
    assert_eq!(
        verified.rows[11].computed_end_balance,
        Decimal::from(5_497_917)
    );

    // Re-uploading the exact same PDF yields 100% identical fingerprints
    let reupload = registry
        .parse_and_verify(&pdf_bytes, "seabank_oct_2026_copy.pdf", None)
        .expect("reupload passes");
    assert_eq!(
        verified.rows[7].dedup_fingerprint,
        reupload.rows[7].dedup_fingerprint
    );
}

#[test]
fn seabank_rejects_one_rupiah_tampering_and_x_column_delta_contradiction() {
    let registry = StatementParserRegistry::with_default_parsers();

    // 1. Tamper Rp 1 on row #2 amount (`15.001` instead of `15.000`)
    let tampered = build_full_seabank_fixture(Some("15.001"), false);
    let err = registry
        .parse_and_verify(&tampered, "tampered.pdf", None)
        .unwrap_err();
    assert_eq!(err.code, ResponseCode::UnprocessableEntity);
    assert_eq!(err.reason, ErrorReason::StatementChecksumMismatch);
    assert_eq!(err.details.expect("details")[0].field, "rows[2]");

    // 2. Put outgoing amount in INCOMING X-column while balance decreased -> caught by dual delta proof
    let swapped = build_full_seabank_fixture(None, true);
    let err = registry
        .parse_and_verify(&swapped, "swapped_col.pdf", None)
        .unwrap_err();
    assert_eq!(err.code, ResponseCode::UnprocessableEntity);
    assert_eq!(err.reason, ErrorReason::StatementChecksumMismatch);
    assert_eq!(err.details.expect("details")[0].field, "rows[2]");
}

#[test]
fn seabank_handles_cross_year_period_and_rejects_invalid_inputs() {
    let mut p1: Vec<(f32, f32, &str)> = Vec::new();
    push_seabank_page_header(&mut p1, 402.43);
    p1.push((40.0, 723.78, "BUDI SANTOSO"));
    p1.push((40.0, 704.75, "SEABANK ACCOUNT: 901234567890"));
    p1.push((229.75, 590.7, "ACCOUNT SUMMARY"));
    p1.push((232.75, 574.25, "25 DEC 2026 to 05 JAN 2027"));
    p1.push((48.5, 512.75, "SAVINGS"));
    p1.push((200.3, 512.75, "100.000"));
    p1.push((302.75, 512.75, "10.000"));
    p1.push((405.2, 512.75, "500"));
    p1.push((504.67, 512.75, "90.500"));

    p1.push((48.5, 368.85, "31 DEC"));
    p1.push((147.95, 375.35, "Kopi Akhir Tahun"));
    p1.push((147.95, 361.73, "Payment"));
    p1.push((315.23, 368.85, "10.000"));
    p1.push((504.67, 368.85, "90.000"));

    p1.push((48.5, 320.85, "01 JAN"));
    p1.push((147.95, 327.35, "Savings Interest"));
    p1.push((147.95, 313.73, "Interest"));
    p1.push((430.15, 320.85, "500"));
    p1.push((504.67, 320.85, "90.500"));

    let pdf_bytes = build_pdf_from_pages(vec![p1]);
    let registry = StatementParserRegistry::with_default_parsers();
    let verified = registry
        .parse_and_verify(&pdf_bytes, "cross_year.pdf", None)
        .expect("cross-year seabank statement passes");

    assert_eq!(
        verified.rows[0].row.transaction_date,
        date(2026, Month::December, 31)
    );
    assert_eq!(
        verified.rows[1].row.transaction_date,
        date(2027, Month::January, 1)
    );

    // SeaBankPdfParser rejects CSV inputs in `can_parse` and malformed PDFs in `parse`
    let csv = extract_statement(b"a,b,c\n1,2,3\n", "test.csv", None).expect("extract csv");
    assert!(!SeaBankPdfParser.can_parse(&csv));
    assert_eq!(
        SeaBankPdfParser.parse(&csv).unwrap_err().reason,
        ErrorReason::UnsupportedStatementFormat
    );

    let incomplete_pdf = build_pdf_from_pages(vec![vec![
        (40.0, 704.75, "SEABANK ACCOUNT: 901234567890"),
        (229.75, 590.7, "ACCOUNT SUMMARY"),
    ]]);
    let ext = extract_statement(&incomplete_pdf, "bad.pdf", None).expect("extract pdf");
    assert!(SeaBankPdfParser.can_parse(&ext));
    assert_eq!(
        SeaBankPdfParser.parse(&ext).unwrap_err().reason,
        ErrorReason::UnsupportedStatementFormat
    );
}
