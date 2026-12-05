use rust_decimal::Decimal;
use time::Month;
use velo_backend::{
    domain::statement_import::{StatementDirection, StatementFileFormat},
    pkg::{
        error::{code::ResponseCode, reason::ErrorReason},
        parser::{
            bca_csv::BcaCsvParser,
            bca_pdf::BcaPdfParser,
            common::{
                parse_en_us_amount, parse_id_amount, parse_month_name, resolve_date_in_period,
            },
            pdf_extractor::extract_statement,
            StatementParser, StatementParserRegistry,
        },
    },
};

use crate::helpers::{build_pdf_from_pages, date};

fn push_bca_page_header(spans: &mut Vec<(f32, f32, &str)>) {
    spans.push((202.48, 795.79, "REKENING TAHAPAN"));
    spans.push((30.0, 774.07, "KCP CONTOH"));
    spans.push((31.0, 754.43, "BUDI SANTOSO"));
    spans.push((324.38, 755.43, "NO. REKENING"));
    spans.push((416.83, 755.43, ":"));
    spans.push((435.32, 755.43, "5770001234"));
    spans.push((324.38, 723.18, "PERIODE"));
    spans.push((416.83, 723.18, ":"));
    spans.push((435.32, 723.18, "OKTOBER 2026"));
    spans.push((324.38, 707.06, "MATA UANG"));
    spans.push((416.83, 707.06, ":"));
    spans.push((435.32, 707.06, "IDR"));
    spans.push((33.09, 596.72, "TANGGAL"));
    spans.push((163.88, 596.72, "KETERANGAN"));
    spans.push((308.0, 596.72, "CBG"));
    spans.push((380.28, 596.72, "MUTASI"));
    spans.push((500.54, 596.72, "SALDO"));
}

/// Build a sanitized 2-page BCA Tahapan PDF reproducing EVERY forensic quirk:
/// - `SALDO AWAL` opening row skipped
/// - 4 transactions on `17/10` where the first 3 omit `SALDO` (sparse!) and 3 embed `TANGGAL :16/10`
/// - `SWITCHING CR DR 535`, `12208/SHOPEEPAY`, `22222/TRAVELOKA`, `BI-FAST CR 002`, `PAYROLL`
/// - 2 split refund rows on `21/10` (`215,480.00` RFNDVA + `1,500.00` RFNDVA/ADMIN)
/// - 4-point footer with CR count (`6`) and DB count (`7`)
fn build_full_bca_pdf_fixture(tamper_sparse_amt: Option<&str>, footer_cr_count: &str) -> Vec<u8> {
    let mut p1: Vec<(f32, f32, &str)> = Vec::new();
    push_bca_page_header(&mut p1);

    // Opening row (must be skipped, not counted as transaction)
    p1.push((44.44, 575.99, "01/10"));
    p1.push((88.74, 575.99, "SALDO AWAL"));
    p1.push((534.67, 575.99, "32,551.00"));

    // Row 1: 04/10 BIAYA ADM -14,000.00 -> 18,551.00
    p1.push((43.55, 561.87, "04/10"));
    p1.push((88.74, 561.87, "BIAYA ADM"));
    p1.push((308.07, 561.87, "0998"));
    p1.push((400.37, 561.87, "14,000.00"));
    p1.push((441.96, 561.87, "DB"));
    p1.push((536.2, 561.87, "18,551.00"));

    // Row 2 (17/10 #1 of 4, NO SALDO): SWITCHING CR DR 535 +208,000.00 -> computed 226,551.00
    p1.push((45.01, 547.74, "17/10"));
    p1.push((88.74, 547.74, "SWITCHING CR"));
    p1.push((194.26, 547.74, "DR 535"));
    p1.push((194.26, 535.62, "BUDI SANTOSO"));
    p1.push((194.26, 523.49, "/MBKBKE DIGI"));
    p1.push((394.25, 547.74, "208,000.00"));

    // Row 3 (17/10 #2 of 4, NO SALDO): TANGGAL :16/10 VA 12208/SHOPEEPAY -216,551.00 -> 10,000.00
    p1.push((45.01, 509.37, "17/10"));
    p1.push((88.74, 509.37, "TRSF E-BANKING DB"));
    p1.push((88.74, 497.24, "TANGGAL :16/10"));
    p1.push((194.26, 509.37, "1610/FTFVA/WS95271"));
    p1.push((194.26, 497.24, "12208/SHOPEEPAY"));
    p1.push((194.26, 485.12, "-"));
    p1.push((194.26, 460.87, "8120009999"));
    p1.push((399.49, 509.37, tamper_sparse_amt.unwrap_or("216,551.00")));
    p1.push((441.96, 509.37, "DB"));

    // Row 4 (17/10 #3 of 4, NO SALDO): TANGGAL :16/10 CR AIRPAY +218,364.00 -> 228,364.00
    p1.push((45.01, 446.75, "17/10"));
    p1.push((88.74, 446.75, "TRSF E-BANKING CR"));
    p1.push((88.74, 434.62, "TANGGAL :16/10"));
    p1.push((194.26, 446.75, "1610/FTSCY/WS95051"));
    p1.push((194.26, 398.25, "AIRPAY INTERNATION"));
    p1.push((397.65, 446.75, "218,364.00"));

    // Row 5 (17/10 #4 of 4, PRINTED SALDO): TANGGAL :16/10 VA 22222/TRAVELOKA -216,980.00 -> 11,384.00
    p1.push((45.01, 384.13, "17/10"));
    p1.push((88.74, 384.13, "TRSF E-BANKING DB"));
    p1.push((88.74, 372.0, "TANGGAL :16/10"));
    p1.push((194.26, 384.13, "1610/FTFVA/WS95271"));
    p1.push((194.26, 372.0, "22222/TRAVELOKA"));
    p1.push((194.26, 335.63, "776000432"));
    p1.push((397.43, 384.13, "216,980.00"));
    p1.push((441.96, 384.13, "DB"));
    p1.push((535.85, 384.13, "11,384.00"));

    // Row 6 (21/10 #1, NO SALDO): RFNDVA Traveloka +215,480.00 -> 226,864.00
    p1.push((44.73, 321.5, "21/10"));
    p1.push((88.74, 321.5, "KR OTOMATIS"));
    p1.push((194.26, 321.5, "2110/RFNDVA"));
    p1.push((194.26, 309.38, "22222/TRAVELOKA"));
    p1.push((194.26, 273.01, "06341500001"));
    p1.push((397.15, 321.5, "215,480.00"));

    // Row 7 (21/10 #2, NO SALDO): RFNDVA/ADMIN Traveloka +1,500.00 -> 228,364.00
    p1.push((44.73, 258.88, "21/10"));
    p1.push((88.74, 258.88, "KR OTOMATIS"));
    p1.push((194.26, 258.88, "RFNDVA/ADMIN"));
    p1.push((194.26, 246.76, "22222/TRAVELOKA"));
    p1.push((194.26, 210.38, "01959600002"));
    p1.push((405.61, 258.88, "1,500.00"));

    // Row 8 (21/10 #3, PRINTED SALDO): VA 12208/SHOPEEPAY -218,000.00 -> 10,364.00
    p1.push((44.73, 196.26, "21/10"));
    p1.push((88.74, 196.26, "TRSF E-BANKING DB"));
    p1.push((194.26, 196.26, "2110/FTFVA/WS95271"));
    p1.push((194.26, 184.14, "12208/SHOPEEPAY"));
    p1.push((194.26, 147.76, "8120009999"));
    p1.push((396.31, 196.26, "218,000.00"));
    p1.push((441.96, 196.26, "DB"));
    p1.push((533.78, 196.26, "10,364.00"));

    // Row 9 (22/10, PRINTED SALDO): BI-FAST CR 002 +600,000.00 -> 610,364.00
    p1.push((44.0, 133.64, "22/10"));
    p1.push((88.74, 133.64, "BI-FAST CR"));
    p1.push((194.26, 133.64, "BIF TRANSFER DR"));
    p1.push((194.26, 121.51, "002"));
    p1.push((194.26, 109.39, "ANDI PRATAMA"));
    p1.push((393.66, 133.64, "600,000.00"));
    p1.push((529.4, 133.64, "610,364.00"));
    p1.push((400.0, 35.0, "Bersambung ke halaman berikut"));

    // Page 2
    let mut p2: Vec<(f32, f32, &str)> = Vec::new();
    push_bca_page_header(&mut p2);

    // Row 10 (22/10): VA 12208/SHOPEEPAY -600,000.00 -> 10,364.00
    p2.push((44.0, 575.99, "22/10"));
    p2.push((88.74, 575.99, "TRSF E-BANKING DB"));
    p2.push((194.26, 575.99, "2210/FTFVA/WS95271"));
    p2.push((194.26, 563.87, "12208/SHOPEEPAY"));
    p2.push((194.26, 527.49, "8120009999"));
    p2.push((393.66, 575.99, "600,000.00"));
    p2.push((441.96, 575.99, "DB"));
    p2.push((533.78, 575.99, "10,364.00"));

    // Row 11 (28/10 #1, NO SALDO): PAYROLL LLG-MANDIRI +7,840,800.00 -> 7,851,164.00
    p2.push((43.99, 513.37, "28/10"));
    p2.push((88.74, 513.37, "KR OTOMATIS"));
    p2.push((194.26, 513.37, "LLG-MANDIRI"));
    p2.push((194.26, 501.24, "PT CONTOH MAJU"));
    p2.push((194.26, 489.12, "PAYROLL"));
    p2.push((308.04, 513.37, "0938"));
    p2.push((388.7, 513.37, "7,840,800.00"));

    // Row 12 (28/10 #2, NO SALDO): VA 12208/SHOPEEPAY -5,820,000.00 -> 2,031,164.00
    p2.push((43.99, 475.0, "28/10"));
    p2.push((88.74, 475.0, "TRSF E-BANKING DB"));
    p2.push((194.26, 475.0, "2810/FTFVA/WS95271"));
    p2.push((194.26, 462.87, "12208/SHOPEEPAY"));
    p2.push((194.26, 426.5, "8120009999"));
    p2.push((387.87, 475.0, "5,820,000.00"));
    p2.push((441.96, 475.0, "DB"));

    // Row 13 (28/10 #3, PRINTED SALDO): TARIKAN ATM -2,000,000.00 -> 31,164.00
    p2.push((43.99, 412.37, "28/10"));
    p2.push((88.74, 412.37, "TARIKAN ATM"));
    p2.push((194.26, 412.37, "28/10"));
    p2.push((386.73, 412.37, "2,000,000.00"));
    p2.push((441.96, 412.37, "DB"));
    p2.push((535.84, 412.37, "31,164.00"));

    // 4-point footer summary with CR count (6) and DB count (7)
    p2.push((208.5, 356.13, "SALDO AWAL"));
    p2.push((265.2, 356.13, ":"));
    p2.push((333.87, 356.13, "32,551.00"));
    p2.push((208.5, 344.0, "MUTASI CR"));
    p2.push((265.2, 344.0, ":"));
    p2.push((321.7, 344.0, "9,084,144.00"));
    p2.push((412.12, 344.0, footer_cr_count));
    p2.push((208.5, 331.88, "MUTASI DB"));
    p2.push((265.2, 331.88, ":"));
    p2.push((322.52, 331.88, "9,085,531.00"));
    p2.push((412.71, 331.88, "7"));
    p2.push((208.5, 319.75, "SALDO AKHIR"));
    p2.push((265.2, 319.75, ":"));
    p2.push((335.04, 319.75, "31,164.00"));

    build_pdf_from_pages(vec![p1, p2])
}

#[test]
fn bca_pdf_full_regression_sparse_saldo_4_rows_same_day_refunds_and_cr_db_counts() {
    let pdf_bytes = build_full_bca_pdf_fixture(None, "6");
    let registry = StatementParserRegistry::with_default_parsers();

    let verified = registry
        .parse_and_verify(&pdf_bytes, "bca_oct_2026.pdf", None)
        .expect("bca pdf full regression passes 4-point checksum + CR/DB counts");

    let stmt = &verified.statement;
    assert_eq!(stmt.institution_code, "BCA");
    assert_eq!(stmt.file_format, StatementFileFormat::Pdf);
    assert_eq!(stmt.account_number.as_deref(), Some("5770001234"));
    assert_eq!(stmt.holder_name.as_deref(), Some("BUDI SANTOSO"));
    assert_eq!(stmt.period_start, date(2026, Month::October, 1));
    assert_eq!(stmt.period_end, date(2026, Month::October, 31));
    assert_eq!(stmt.starting_balance, Decimal::new(3_255_100, 2));
    assert_eq!(stmt.total_incoming, Decimal::new(908_414_400, 2));
    assert_eq!(stmt.total_outgoing, Decimal::new(908_553_100, 2));
    assert_eq!(stmt.ending_balance, Decimal::new(3_116_400, 2));
    assert_eq!(stmt.expected_incoming_count, Some(6));
    assert_eq!(stmt.expected_outgoing_count, Some(7));
    assert_eq!(verified.rows.len(), 13);

    // 4 transactions on 17/10: first 3 have sparse `None` printed saldo, all reconstructed accurately!
    assert_eq!(verified.rows[1].row.statement_end_balance, None);
    assert_eq!(
        verified.rows[1].computed_end_balance,
        Decimal::new(22_655_100, 2)
    );
    assert_eq!(
        verified.rows[1].row.counterparty_bank.as_deref(),
        Some("535")
    );
    assert_eq!(
        verified.rows[1].row.counterparty_name.as_deref(),
        Some("BUDI SANTOSO")
    );

    assert_eq!(verified.rows[2].row.statement_end_balance, None);
    assert_eq!(
        verified.rows[2].computed_end_balance,
        Decimal::new(1_000_000, 2)
    );
    assert_eq!(
        verified.rows[2].row.transaction_date,
        date(2026, Month::October, 16)
    );
    assert_eq!(
        verified.rows[2].row.posted_date,
        Some(date(2026, Month::October, 17))
    );
    assert_eq!(
        verified.rows[2].row.counterparty_bank.as_deref(),
        Some("12208")
    );
    assert_eq!(
        verified.rows[2].row.counterparty_name.as_deref(),
        Some("SHOPEEPAY")
    );
    assert_eq!(
        verified.rows[2].row.counterparty_account.as_deref(),
        Some("8120009999")
    );

    assert_eq!(verified.rows[3].row.statement_end_balance, None);
    assert_eq!(
        verified.rows[3].computed_end_balance,
        Decimal::new(22_836_400, 2)
    );
    assert_eq!(
        verified.rows[3].row.transaction_date,
        date(2026, Month::October, 16)
    );
    assert_eq!(
        verified.rows[3].row.posted_date,
        Some(date(2026, Month::October, 17))
    );

    assert_eq!(
        verified.rows[4].row.statement_end_balance,
        Some(Decimal::new(1_138_400, 2))
    );
    assert_eq!(
        verified.rows[4].computed_end_balance,
        Decimal::new(1_138_400, 2)
    );
    assert_eq!(
        verified.rows[4].row.counterparty_bank.as_deref(),
        Some("22222")
    );
    assert_eq!(
        verified.rows[4].row.counterparty_name.as_deref(),
        Some("TRAVELOKA")
    );

    // Two separate Traveloka refund rows on 21/10 (215,480.00 + 1,500.00)
    assert_eq!(verified.rows[5].row.sub_type.as_deref(), Some("RFNDVA"));
    assert_eq!(verified.rows[5].row.amount, Decimal::new(21_548_000, 2));
    assert_eq!(
        verified.rows[6].row.sub_type.as_deref(),
        Some("RFNDVA/ADMIN")
    );
    assert_eq!(verified.rows[6].row.amount, Decimal::new(150_000, 2));

    // BI-FAST CR DR 002
    assert_eq!(
        verified.rows[8].row.counterparty_bank.as_deref(),
        Some("002")
    );
    assert_eq!(
        verified.rows[8].row.counterparty_name.as_deref(),
        Some("ANDI PRATAMA")
    );

    // PAYROLL via LLG-MANDIRI
    assert_eq!(verified.rows[10].row.sub_type.as_deref(), Some("PAYROLL"));
    assert_eq!(
        verified.rows[10].row.counterparty_bank.as_deref(),
        Some("MANDIRI")
    );
    assert_eq!(
        verified.rows[10].row.counterparty_name.as_deref(),
        Some("PT CONTOH MAJU")
    );
    assert_eq!(
        verified.rows[10].row.direction,
        StatementDirection::Incoming
    );
    assert_eq!(verified.rows[10].row.amount, Decimal::new(784_080_000, 2));
}

#[test]
fn bca_pdf_rejects_cr_db_count_mismatch_and_sparse_balance_tampering() {
    let registry = StatementParserRegistry::with_default_parsers();

    // 1. Tamper sparse mid-day row #3 by Rp 1 -> caught at end-of-day SALDO checkpoint row #5!
    let tampered = build_full_bca_pdf_fixture(Some("216,552.00"), "6");
    let err = registry
        .parse_and_verify(&tampered, "bca_tampered.pdf", None)
        .unwrap_err();
    assert_eq!(err.code, ResponseCode::UnprocessableEntity);
    assert_eq!(err.reason, ErrorReason::StatementChecksumMismatch);
    assert_eq!(err.details.expect("details")[0].field, "rows[5]");

    // 2. Wrong footer CR transaction count (`5` instead of `6`) -> rejected!
    let bad_count = build_full_bca_pdf_fixture(None, "5");
    let err = registry
        .parse_and_verify(&bad_count, "bca_bad_cr_count.pdf", None)
        .unwrap_err();
    assert_eq!(err.reason, ErrorReason::StatementChecksumMismatch);
    assert_eq!(
        err.details.expect("details")[0].field,
        "expectedIncomingCount"
    );
}

#[test]
fn bca_csv_supports_utf8_bom_windows_1252_semicolon_6col_and_sparse_saldo() {
    let registry = StatementParserRegistry::with_default_parsers();

    // 1. UTF-8 with BOM, standard KlikBCA/myBCA 5-column CSV, quoted commas, sparse Saldo, PEND skipped
    let utf8_csv = concat!(
        "\u{FEFF}Informasi Rekening\r\n",
        "No. rekening,'5770001234\r\n",
        "Nama,BUDI SANTOSO\r\n",
        "Periode,01/10/2026 - 31/10/2026\r\n",
        "Kode Mata Uang,IDR\r\n\r\n",
        "Tanggal Transaksi,Keterangan,Cabang,Jumlah,Saldo\r\n",
        "'04/10/2026,BIAYA ADM,0998,\"14,000.00 DB\",\"18,551.00\"\r\n",
        "'17/10/2026,\"SWITCHING CR DR 535 BUDI SANTOSO /MBKBKE DIGI\",0000,\"208,000.00 CR\",\r\n",
        "'17/10/2026,\"TRSF E-BANKING DB TANGGAL :16/10 1610/FTFVA/WS95271 12208/SHOPEEPAY, REF 8120009999\",0000,\"216,551.00 DB\",\"10,000.00\"\r\n",
        "'28/10/2026,\"KR OTOMATIS LLG-MANDIRI PT CONTOH MAJU PAYROLL\",0938,\"7,840,800.00 CR\",\"7,850,800.00\"\r\n",
        "PEND,\"UNSETTLED CARD AUTH\",0000,\"50,000.00 DB\",\r\n",
        "Saldo Awal,=,32551.00\r\n",
        "Mutasi Kredit,=,8048800.00\r\n",
        "Mutasi Debet,=,230551.00\r\n",
        "Saldo Akhir,=,7850800.00\r\n"
    );

    let verified = registry
        .parse_and_verify(utf8_csv.as_bytes(), "klikbca_utf8.csv", None)
        .expect("utf8 klikbca csv passes");
    assert_eq!(verified.statement.institution_code, "BCA");
    assert_eq!(verified.statement.file_format, StatementFileFormat::Csv);
    assert_eq!(
        verified.statement.account_number.as_deref(),
        Some("5770001234")
    );
    assert_eq!(
        verified.statement.holder_name.as_deref(),
        Some("BUDI SANTOSO")
    );
    assert_eq!(verified.rows.len(), 4);
    assert_eq!(verified.rows[1].row.statement_end_balance, None);
    assert_eq!(
        verified.rows[1].computed_end_balance,
        Decimal::new(22_655_100, 2)
    );
    assert_eq!(
        verified.rows[1].row.counterparty_bank.as_deref(),
        Some("535")
    );
    assert_eq!(
        verified.rows[2].row.transaction_date,
        date(2026, Month::October, 16)
    );
    assert_eq!(
        verified.rows[2].row.posted_date,
        Some(date(2026, Month::October, 17))
    );
    assert_eq!(
        verified.rows[2].row.counterparty_name.as_deref(),
        Some("SHOPEEPAY")
    );
    assert_eq!(verified.rows[3].row.sub_type.as_deref(), Some("PAYROLL"));
    assert_eq!(
        verified.rows[3].row.counterparty_bank.as_deref(),
        Some("MANDIRI")
    );
    assert_eq!(
        verified.rows[3].row.counterparty_name.as_deref(),
        Some("PT CONTOH MAJU")
    );

    // 2. Windows-1252 encoded, semicolon-delimited, 6-column CSV with short `DD/MM` dates & inferred opening balance
    let win1252_csv: Vec<u8> = [
        b"No. rekening;5770001234\n".as_slice(),
        b"Periode;OKTOBER 2026\n",
        b"Tanggal;Keterangan;Cabang;Jumlah;Tipe;Saldo\n",
        b"'10/10;\"TRSF \x93Caf\xe9 \x805\x94\";0000;50,000.00;DB;150,000.00\n",
        b"'11/10;BUNGA;0000;500.00;CR;150,500.00\n",
    ]
    .concat();

    let verified_w1252 = registry
        .parse_and_verify(&win1252_csv, "mybca_win1252.csv", None)
        .expect("windows-1252 6-col semicolon csv passes");
    assert_eq!(
        verified_w1252.statement.starting_balance,
        Decimal::new(20_000_000, 2)
    );
    assert_eq!(
        verified_w1252.statement.ending_balance,
        Decimal::new(15_050_000, 2)
    );
    assert!(verified_w1252.rows[0]
        .row
        .raw_description
        .contains("Caf\u{00E9}"));
    assert!(verified_w1252.rows[1].row.is_micro_interest);

    // 3. Tampering Rp 1 in CSV triggers StatementChecksumMismatch
    let tampered_csv = utf8_csv.replace("7850800.00", "7850801.00");
    let err = registry
        .parse_and_verify(tampered_csv.as_bytes(), "tampered.csv", None)
        .unwrap_err();
    assert_eq!(err.reason, ErrorReason::StatementChecksumMismatch);

    // 4. Cross-format `can_parse` isolation
    let ext_csv = extract_statement(utf8_csv.as_bytes(), "a.csv", None).expect("extract");
    assert!(!BcaPdfParser.can_parse(&ext_csv));
    assert!(BcaCsvParser.can_parse(&ext_csv));
    let pdf = build_full_bca_pdf_fixture(None, "6");
    let ext_pdf = extract_statement(&pdf, "a.pdf", None).expect("extract");
    assert!(!BcaCsvParser.can_parse(&ext_pdf));
    assert!(BcaPdfParser.can_parse(&ext_pdf));
}

#[test]
fn parser_common_helpers_cover_all_months_amounts_and_jan_dec_boundary() {
    let pairs = [
        ("JAN", Month::January),
        ("FEBRUARI", Month::February),
        ("MARET", Month::March),
        ("APR", Month::April),
        ("MEI", Month::May),
        ("JUNI", Month::June),
        ("JUL", Month::July),
        ("AGUSTUS", Month::August),
        ("SEPT", Month::September),
        ("OKTOBER", Month::October),
        ("NOPEMBER", Month::November),
        ("DESEMBER", Month::December),
    ];
    for (raw, expected) in pairs {
        assert_eq!(parse_month_name(raw), Some(expected));
    }
    assert_eq!(parse_month_name("XYZ"), None);

    assert_eq!(parse_id_amount("6.925.828"), Some(Decimal::from(6_925_828)));
    assert_eq!(
        parse_id_amount("150.000,50"),
        Some(Decimal::new(15_000_050, 2))
    );
    assert_eq!(parse_id_amount("1.23"), None);
    assert_eq!(parse_id_amount("abc"), None);

    assert_eq!(
        parse_en_us_amount("7,840,800.00"),
        Some(Decimal::new(784_080_000, 2))
    );
    assert_eq!(parse_en_us_amount("6.925.828"), None);
    assert_eq!(parse_en_us_amount("1,23.00"), None);

    // Late-December event date posted on Jan 1 resolves to prior year
    assert_eq!(
        resolve_date_in_period(
            31,
            Month::December,
            date(2027, Month::January, 1),
            date(2027, Month::January, 31)
        ),
        Some(date(2026, Month::December, 31))
    );
}
