use std::{collections::BTreeMap, sync::Arc};

use finance_backend::{
    domain::{
        statement_import::{
            ImportBatchStatus, ParsedStatement, ParsedStatementRow, StagingMatchKind,
            StagingResolutionAction, StatementDirection, StatementFileFormat,
        },
        transaction::TransactionType,
    },
    pkg::{
        constants::{MAX_STATEMENT_PDF_PAGES, MAX_STATEMENT_UPLOAD_BYTES},
        error::{code::ResponseCode, payload::AppResult, reason::ErrorReason},
        parser::{
            checksum,
            fingerprint::{
                canonical_decimal_str, compute_dedup_fingerprint, normalize_description_for_hash,
                sha256_hex, FingerprintInput,
            },
            pdf_extractor::{extract_statement, ExtractedStatement},
            StatementParser, StatementParserRegistry,
        },
    },
};
use lopdf::{
    content::{Content, Operation},
    dictionary,
    encryption::crypt_filters::{Aes128CryptFilter, CryptFilter},
    Document, EncryptionState, EncryptionVersion, Object, Permissions, Stream,
};
use rust_decimal::Decimal;
use secrecy::SecretString;
use time::{Date, Month};

fn date(year: i32, month: Month, day: u8) -> Date {
    Date::from_calendar_date(year, month, day).expect("valid test date")
}

/// Build an in-memory multi-page PDF with Helvetica font and positioned text operations.
fn build_synthetic_pdf_doc(pages_ops: Vec<Vec<Operation>>) -> Document {
    let mut doc = Document::with_version("1.5");
    let pages_id = doc.new_object_id();
    let font_id = doc.add_object(dictionary! {
        "Type" => "Font",
        "Subtype" => "Type1",
        "BaseFont" => "Helvetica",
    });
    let resources_id = doc.add_object(dictionary! {
        "Font" => dictionary! {
            "F1" => font_id,
        },
    });

    let mut kids = Vec::with_capacity(pages_ops.len());
    for ops in pages_ops {
        let content = Content { operations: ops };
        let content_id = doc.add_object(Stream::new(dictionary! {}, content.encode().unwrap()));
        let page_id = doc.add_object(dictionary! {
            "Type" => "Page",
            "Parent" => pages_id,
            "Contents" => content_id,
            "Resources" => resources_id,
            "MediaBox" => vec![0.into(), 0.into(), 595.into(), 842.into()],
        });
        kids.push(page_id.into());
    }

    let count = i64::try_from(kids.len()).expect("page count fits i64");
    doc.objects.insert(
        pages_id,
        Object::Dictionary(dictionary! {
            "Type" => "Pages",
            "Kids" => kids,
            "Count" => count,
        }),
    );

    let catalog_id = doc.add_object(dictionary! {
        "Type" => "Catalog",
        "Pages" => pages_id,
    });
    doc.trailer.set("Root", catalog_id);
    // Required by PDF encryption dictionaries (/ID array).
    doc.trailer.set(
        "ID",
        vec![
            Object::string_literal("0123456789abcdef"),
            Object::string_literal("0123456789abcdef"),
        ],
    );
    doc.compress();
    doc
}

fn save_pdf_to_bytes(doc: &mut Document) -> Vec<u8> {
    let mut buf = Vec::new();
    doc.save_to(&mut buf).expect("serialize synthetic pdf");
    buf
}

fn build_encrypted_pdf_bytes(
    pages_ops: Vec<Vec<Operation>>,
    owner_password: &str,
    user_password: &str,
) -> Vec<u8> {
    let mut doc = build_synthetic_pdf_doc(pages_ops);
    let permissions = Permissions::PRINTABLE | Permissions::COPYABLE;
    let crypt_filter: Arc<dyn CryptFilter> = Arc::new(Aes128CryptFilter);
    let state = EncryptionState::try_from(EncryptionVersion::V4 {
        document: &doc,
        encrypt_metadata: true,
        crypt_filters: BTreeMap::from([(b"StdCF".to_vec(), crypt_filter)]),
        stream_filter: b"StdCF".to_vec(),
        string_filter: b"StdCF".to_vec(),
        owner_password,
        user_password,
        permissions,
    })
    .expect("valid encryption state");
    doc.encrypt(&state).expect("encrypt synthetic pdf");
    save_pdf_to_bytes(&mut doc)
}

fn sample_seabank_statement() -> ParsedStatement {
    ParsedStatement {
        institution_code: "SEABANK".to_string(),
        file_format: StatementFileFormat::Pdf,
        serial_number: Some("S01-202610-0001".to_string()),
        account_number: Some("9012-3456-7890".to_string()),
        holder_name: Some("Hary Test".to_string()),
        period_start: date(2026, Month::October, 1),
        period_end: date(2026, Month::October, 31),
        starting_balance: Decimal::from(100_000),
        total_incoming: Decimal::from(50_000),
        total_outgoing: Decimal::from(30_000),
        ending_balance: Decimal::from(120_000),
        expected_incoming_count: Some(1),
        expected_outgoing_count: Some(2),
        rows: vec![
            ParsedStatementRow {
                row_index: 1,
                transaction_date: date(2026, Month::October, 10),
                posted_date: None,
                direction: StatementDirection::Incoming,
                amount: Decimal::from(50_000),
                statement_end_balance: Some(Decimal::from(150_000)),
                raw_description: "Transfer Masuk Gaji".to_string(),
                cleaned_description: "Transfer Masuk Gaji".to_string(),
                counterparty_name: Some("PT Contoh".to_string()),
                counterparty_bank: Some("BCA".to_string()),
                counterparty_account: None,
                sub_type: Some("Transfer".to_string()),
                notes: None,
                is_micro_interest: false,
            },
            ParsedStatementRow {
                row_index: 2,
                transaction_date: date(2026, Month::October, 26),
                posted_date: None,
                direction: StatementDirection::Outgoing,
                amount: Decimal::from(15_000),
                statement_end_balance: Some(Decimal::from(135_000)),
                raw_description: "PT INDOSAT Tbk".to_string(),
                cleaned_description: "PT INDOSAT Tbk".to_string(),
                counterparty_name: Some("PT INDOSAT Tbk".to_string()),
                counterparty_bank: None,
                counterparty_account: None,
                sub_type: Some("Payment".to_string()),
                notes: None,
                is_micro_interest: false,
            },
            ParsedStatementRow {
                row_index: 3,
                transaction_date: date(2026, Month::October, 26),
                posted_date: None,
                direction: StatementDirection::Outgoing,
                amount: Decimal::from(15_000),
                statement_end_balance: Some(Decimal::from(120_000)),
                raw_description: "PT INDOSAT Tbk".to_string(),
                cleaned_description: "PT INDOSAT Tbk".to_string(),
                counterparty_name: Some("PT INDOSAT Tbk".to_string()),
                counterparty_bank: None,
                counterparty_account: None,
                sub_type: Some("Payment".to_string()),
                notes: None,
                is_micro_interest: false,
            },
        ],
    }
}

#[test]
fn domain_statement_import_enum_roundtrips() {
    assert_eq!(
        StatementFileFormat::parse("pdf"),
        Some(StatementFileFormat::Pdf)
    );
    assert_eq!(
        StatementFileFormat::parse("CSV"),
        Some(StatementFileFormat::Csv)
    );
    assert_eq!(StatementFileFormat::parse("xlsx"), None);
    assert_eq!(StatementFileFormat::Pdf.as_str(), "PDF");
    assert_eq!(StatementFileFormat::Csv.as_str(), "CSV");

    assert_eq!(
        StatementDirection::parse("incoming"),
        Some(StatementDirection::Incoming)
    );
    assert_eq!(
        StatementDirection::parse("OUTGOING"),
        Some(StatementDirection::Outgoing)
    );
    assert_eq!(StatementDirection::parse("sideways"), None);
    assert_eq!(StatementDirection::Incoming.as_str(), "INCOMING");
    assert_eq!(StatementDirection::Outgoing.as_str(), "OUTGOING");

    for (raw, expected) in [
        ("STAGED", ImportBatchStatus::Staged),
        ("COMMITTED", ImportBatchStatus::Committed),
        ("DISCARDED", ImportBatchStatus::Discarded),
    ] {
        assert_eq!(ImportBatchStatus::parse(raw), Some(expected));
        assert_eq!(expected.as_str(), raw);
    }
    assert_eq!(ImportBatchStatus::parse("UNKNOWN"), None);

    for (raw, expected) in [
        ("NEW_ENTRY", StagingMatchKind::NewEntry),
        ("EXACT_DUPLICATE", StagingMatchKind::ExactDuplicate),
        (
            "CROSS_BANK_SELF_TRANSFER",
            StagingMatchKind::CrossBankSelfTransfer,
        ),
        (
            "TRANSIT_BRIDGE_TRANSFER",
            StagingMatchKind::TransitBridgeTransfer,
        ),
        (
            "ADAPTIVE_CASH_OR_TOPUP",
            StagingMatchKind::AdaptiveCashOrTopup,
        ),
        ("REFUND_CANDIDATE", StagingMatchKind::RefundCandidate),
        ("FEE_ATTACHED", StagingMatchKind::FeeAttached),
    ] {
        assert_eq!(StagingMatchKind::parse(raw), Some(expected));
        assert_eq!(expected.as_str(), raw);
    }
    assert_eq!(StagingMatchKind::parse("NOPE"), None);

    for (raw, expected) in [
        ("IMPORT", StagingResolutionAction::Import),
        ("SKIP", StagingResolutionAction::Skip),
        ("MERGE_TRANSFER", StagingResolutionAction::MergeTransfer),
    ] {
        assert_eq!(StagingResolutionAction::parse(raw), Some(expected));
        assert_eq!(expected.as_str(), raw);
    }
    assert_eq!(StagingResolutionAction::parse("DELETE"), None);
}

#[test]
fn zero_retention_gate_rejects_empty_oversized_binary_and_corrupt_files() {
    // 1. Empty payload
    let err = extract_statement(b"", "empty.pdf", None).unwrap_err();
    assert_eq!(err.code, ResponseCode::UnprocessableEntity);
    assert_eq!(err.reason, ErrorReason::UnsupportedStatementFormat);

    // 2. Oversized payload (> 10 MiB)
    let too_big = vec![b'A'; MAX_STATEMENT_UPLOAD_BYTES + 1];
    let err = extract_statement(&too_big, "huge.pdf", None).unwrap_err();
    assert_eq!(err.code, ResponseCode::PayloadTooLarge);
    assert_eq!(err.reason, ErrorReason::PayloadTooLarge);

    // 3. Disguised binary magic bytes (PNG, ZIP/XLSX, NUL byte, control garbage)
    for bad in [
        &b"\x89PNG\r\n\x1a\nfake,csv,data"[..],
        &b"PK\x03\x04xlsx,content"[..],
        &b"a,b,c\x00d,e,f"[..],
        &b"plain text without delimiter"[..],
        &b"col1,col2\nval1,\x07bell"[..],
    ] {
        let err = extract_statement(bad, "spoofed.csv", None).unwrap_err();
        assert_eq!(err.reason, ErrorReason::UnsupportedStatementFormat);
    }

    // 4. Corrupt PDF header
    let err = extract_statement(b"%PDF-1.7\ncorrupted-body", "broken.pdf", None).unwrap_err();
    assert_eq!(err.reason, ErrorReason::UnsupportedStatementFormat);
}

#[test]
fn zero_retention_pdf_extracts_decimal_coordinates_and_enforces_page_limit() {
    let page1_ops = vec![
        Operation::new("q", vec![]),
        Operation::new(
            "cm",
            vec![1.into(), 0.into(), 0.into(), 1.into(), 10.into(), 20.into()],
        ),
        Operation::new("BT", vec![]),
        Operation::new("Tf", vec!["F1".into(), 10.into()]),
        Operation::new("TL", vec![14.into()]),
        Operation::new(
            "Tm",
            vec![
                1.into(),
                0.into(),
                0.into(),
                1.into(),
                50.into(),
                700.into(),
            ],
        ),
        Operation::new(
            "Tj",
            vec![Object::string_literal("SEABANK ACCOUNT SUMMARY")],
        ),
        Operation::new("TD", vec![0.into(), (-14).into()]),
        Operation::new(
            "TJ",
            vec![Object::Array(vec![
                Object::string_literal("26 OCT"),
                Object::Integer(-200),
                Object::string_literal("PT INDOSAT Tbk"),
            ])],
        ),
        Operation::new("T*", vec![]),
        Operation::new("'", vec![Object::string_literal("15.000")]),
        Operation::new(
            "\"",
            vec![0.into(), 0.into(), Object::string_literal("120.000")],
        ),
        Operation::new("ET", vec![]),
        Operation::new("Q", vec![]),
    ];

    let mut doc = build_synthetic_pdf_doc(vec![page1_ops]);
    let pdf_bytes = save_pdf_to_bytes(&mut doc);

    let extracted = extract_statement(&pdf_bytes, " seabank_oct.pdf ", None).expect("extract pdf");
    assert_eq!(extracted.original_filename, "seabank_oct.pdf");
    assert_eq!(extracted.file_format, StatementFileFormat::Pdf);
    assert_eq!(extracted.file_sha256, sha256_hex(&pdf_bytes));
    assert!(extracted.as_csv().is_none());

    let pdf = extracted.as_pdf().expect("pdf content");
    assert_eq!(pdf.page_count, 1);
    assert_eq!(pdf.pages[0].spans.len(), 4);
    // CTM translated by (+10, +20), Tm at (50, 700) -> effective (60, 720)
    assert_eq!(pdf.pages[0].spans[0].x, Decimal::from(60));
    assert_eq!(pdf.pages[0].spans[0].y, Decimal::from(720));
    assert_eq!(pdf.pages[0].spans[0].text, "SEABANK ACCOUNT SUMMARY");
    assert_eq!(pdf.pages[0].spans[1].text, "26 OCT PT INDOSAT Tbk");
    assert_eq!(pdf.pages[0].spans[2].text, "15.000");
    assert_eq!(pdf.pages[0].spans[3].text, "120.000");
    assert!(extracted.full_text().contains("PT INDOSAT Tbk"));

    // Exceeding 100 pages must be rejected with StatementPageLimitExceeded
    let too_many_pages: Vec<Vec<Operation>> =
        (0..=MAX_STATEMENT_PDF_PAGES).map(|_| vec![]).collect();
    let mut big_doc = build_synthetic_pdf_doc(too_many_pages);
    let big_bytes = save_pdf_to_bytes(&mut big_doc);
    let err = extract_statement(&big_bytes, "101_pages.pdf", None).unwrap_err();
    assert_eq!(err.code, ResponseCode::UnprocessableEntity);
    assert_eq!(err.reason, ErrorReason::StatementPageLimitExceeded);
}

#[test]
fn zero_retention_encrypted_pdf_handles_missing_wrong_correct_and_blank_passwords() {
    let page_ops = vec![
        Operation::new("BT", vec![]),
        Operation::new("Tf", vec!["F1".into(), 12.into()]),
        Operation::new("Td", vec![40.into(), 750.into()]),
        Operation::new(
            "Tj",
            vec![Object::string_literal("LIVIN MANDIRI E-STATEMENT")],
        ),
        Operation::new("ET", vec![]),
    ];

    // 1. User-password-protected PDF (DDMMYYYY format)
    let encrypted = build_encrypted_pdf_bytes(vec![page_ops.clone()], "owner-secret", "15081995");

    let err_missing = extract_statement(&encrypted, "mandiri.pdf", None).unwrap_err();
    assert_eq!(err_missing.code, ResponseCode::UnprocessableEntity);
    assert_eq!(err_missing.reason, ErrorReason::PdfPasswordRequired);

    let err_wrong = extract_statement(
        &encrypted,
        "mandiri.pdf",
        Some(SecretString::from("01011990".to_string())),
    )
    .unwrap_err();
    assert_eq!(err_wrong.code, ResponseCode::UnprocessableEntity);
    assert_eq!(err_wrong.reason, ErrorReason::InvalidPdfPassword);

    let ok = extract_statement(
        &encrypted,
        "mandiri.pdf",
        Some(SecretString::from("15081995".to_string())),
    )
    .expect("decrypt with correct password");
    assert!(ok.full_text().contains("LIVIN MANDIRI E-STATEMENT"));

    // 2. Owner-locked PDF with empty user password unlocks seamlessly without user input
    let owner_locked = build_encrypted_pdf_bytes(vec![page_ops], "bank-owner-only", "");
    let unlocked = extract_statement(&owner_locked, "bca_owner_locked.pdf", None)
        .expect("empty user password auto-unlock");
    assert!(unlocked.full_text().contains("LIVIN MANDIRI E-STATEMENT"));
}

#[test]
fn zero_retention_csv_supports_utf8_bom_and_windows_1252() {
    let utf8_bom =
        b"\xEF\xBB\xBFTanggal,Keterangan,Mutasi,Saldo\n17/10,PAYROLL,5000000.00 CR,10000000.00\n";
    let ext_utf8 = extract_statement(utf8_bom, "bca.csv", None).expect("extract utf8 csv");
    assert_eq!(ext_utf8.file_format, StatementFileFormat::Csv);
    assert!(ext_utf8.as_pdf().is_none());
    let csv = ext_utf8.as_csv().expect("csv content");
    assert_eq!(csv.lines.len(), 2);
    assert!(csv.lines[0].starts_with("Tanggal,"));

    // Windows-1252 bytes (`0x80` = €, `0x93`/`0x94` = smart quotes, `0xE9` = é)
    let win1252 = b"Tanggal;Keterangan;Jumlah\n17/10;\x93Caf\xe9 \x8010\x94;150000\n";
    let ext_w1252 = extract_statement(win1252, "legacy.csv", None).expect("extract win1252 csv");
    assert!(ext_w1252
        .full_text()
        .contains("\u{201C}Caf\u{00E9} \u{20AC}10\u{201D}"));
}

#[test]
fn checksum_gate_rejects_one_rupiah_tampering_with_offending_row_number() {
    // Valid baseline passes
    let valid = sample_seabank_statement();
    let verified = checksum::verify(valid.clone(), "a".repeat(64)).expect("valid checksum");
    assert_eq!(verified.rows.len(), 3);
    assert_eq!(
        verified.rows[0].computed_end_balance,
        Decimal::from(150_000)
    );
    assert_eq!(
        verified.rows[1].computed_end_balance,
        Decimal::from(135_000)
    );
    assert_eq!(
        verified.rows[2].computed_end_balance,
        Decimal::from(120_000)
    );

    // Tamper Rp 1 on row #2 amount -> must fail with StatementChecksumMismatch citing rows[2]
    let mut tampered_row = valid.clone();
    tampered_row.rows[1].amount = Decimal::from(15_001);
    let err = checksum::verify(tampered_row, "a".repeat(64)).unwrap_err();
    assert_eq!(err.code, ResponseCode::UnprocessableEntity);
    assert_eq!(err.reason, ErrorReason::StatementChecksumMismatch);
    let details = err.details.expect("field violation details");
    assert_eq!(details[0].field, "rows[2]");
    assert!(details[0].message.contains("#2"));

    // Tamper Rp 1 on ending_balance summary -> must fail with StatementChecksumMismatch
    let mut tampered_summary = valid.clone();
    tampered_summary.ending_balance = Decimal::from(120_001);
    let err = checksum::verify(tampered_summary, "a".repeat(64)).unwrap_err();
    assert_eq!(err.reason, ErrorReason::StatementChecksumMismatch);

    // Tamper Rp 1 on sparse statement (no printed per-row balance) -> caught at footer sums!
    let mut sparse = valid.clone();
    for row in &mut sparse.rows {
        row.statement_end_balance = None;
    }
    sparse.rows[2].amount = Decimal::from(14_999);
    let err = checksum::verify(sparse, "a".repeat(64)).unwrap_err();
    assert_eq!(err.reason, ErrorReason::StatementChecksumMismatch);
    assert_eq!(err.details.expect("details")[0].field, "rows[3]");

    // Sparse BCA-style statement: rows 1..2 have None, row 3 prints end-of-day balance -> passes!
    let mut sparse_valid = valid.clone();
    sparse_valid.rows[0].statement_end_balance = None;
    sparse_valid.rows[1].statement_end_balance = None;
    let verified_sparse =
        checksum::verify(sparse_valid, "b".repeat(64)).expect("sparse running balance passes");
    assert_eq!(
        verified_sparse.rows[1].computed_end_balance,
        Decimal::from(135_000)
    );
    assert_eq!(
        verified_sparse.rows[2].computed_end_balance,
        Decimal::from(120_000)
    );

    // Additional guardrails: period_end < period_start, negative summary, zero row amount, count mismatch
    let mut bad_period = valid.clone();
    bad_period.period_end = date(2026, Month::September, 30);
    assert_eq!(
        checksum::verify(bad_period, "a".repeat(64))
            .unwrap_err()
            .reason,
        ErrorReason::StatementChecksumMismatch
    );

    let mut neg_summary = valid.clone();
    neg_summary.total_incoming = Decimal::from(-1);
    assert_eq!(
        checksum::verify(neg_summary, "a".repeat(64))
            .unwrap_err()
            .reason,
        ErrorReason::StatementChecksumMismatch
    );

    let mut zero_amount = valid.clone();
    zero_amount.rows[0].amount = Decimal::ZERO;
    assert_eq!(
        checksum::verify(zero_amount, "a".repeat(64))
            .unwrap_err()
            .reason,
        ErrorReason::StatementChecksumMismatch
    );

    let mut bad_in_count = valid.clone();
    bad_in_count.expected_incoming_count = Some(2);
    assert_eq!(
        checksum::verify(bad_in_count, "a".repeat(64))
            .unwrap_err()
            .reason,
        ErrorReason::StatementChecksumMismatch
    );

    let mut bad_out_count = valid;
    bad_out_count.expected_outgoing_count = Some(9);
    assert_eq!(
        checksum::verify(bad_out_count, "a".repeat(64))
            .unwrap_err()
            .reason,
        ErrorReason::StatementChecksumMismatch
    );
}

#[test]
fn fingerprint_distinguishes_same_day_identical_transactions_and_stays_deterministic() {
    let verified_first =
        checksum::verify(sample_seabank_statement(), "c".repeat(64)).expect("first verification");
    let verified_reupload = checksum::verify(sample_seabank_statement(), "c".repeat(64))
        .expect("re-upload verification");

    let fp_indosat_1 = &verified_first.rows[1].dedup_fingerprint;
    let fp_indosat_2 = &verified_first.rows[2].dedup_fingerprint;

    // 2x PT INDOSAT Tbk Rp 15.000 on 26 OCT have different running balances -> 2 unique hashes!
    assert_eq!(fp_indosat_1.len(), 64);
    assert_eq!(fp_indosat_2.len(), 64);
    assert_ne!(
        fp_indosat_1, fp_indosat_2,
        "identical same-day rows with different running balances must produce unique fingerprints"
    );

    // Re-uploading the same file produces 100% identical fingerprints
    assert_eq!(fp_indosat_1, &verified_reupload.rows[1].dedup_fingerprint);
    assert_eq!(fp_indosat_2, &verified_reupload.rows[2].dedup_fingerprint);

    // Scale & whitespace normalization stability (`15000` == `15000.00`, extra spaces ignored)
    let fp_norm_a = compute_dedup_fingerprint(&FingerprintInput {
        institution_code: "seabank",
        account_number: Some("9012-3456-7890"),
        transaction_date: date(2026, Month::October, 26),
        direction: StatementDirection::Outgoing,
        amount: Decimal::new(1_500_000, 2),
        computed_end_balance: Decimal::new(13_500_000, 2),
        raw_description: "  pt   indosat  tbk ",
    });
    assert_eq!(&fp_norm_a, fp_indosat_1);
    assert_eq!(canonical_decimal_str(Decimal::new(0, 4)), "0");
    assert_eq!(normalize_description_for_hash("  a \t b\nc "), "A B C");
}

struct MockCsvParser;

impl StatementParser for MockCsvParser {
    fn institution_code(&self) -> &'static str {
        "BCA"
    }

    fn file_format(&self) -> StatementFileFormat {
        StatementFileFormat::Csv
    }

    fn can_parse(&self, extracted: &ExtractedStatement) -> bool {
        extracted.full_text().contains("MOCK_BCA_CSV")
    }

    fn parse(&self, _extracted: &ExtractedStatement) -> AppResult<ParsedStatement> {
        let mut stmt = sample_seabank_statement();
        stmt.institution_code = self.institution_code().to_string();
        stmt.file_format = StatementFileFormat::Csv;
        Ok(stmt)
    }
}

#[test]
fn statement_parser_registry_dispatches_and_verifies_end_to_end() {
    let mut registry = StatementParserRegistry::default();
    assert!(registry.is_empty());
    registry.register(Box::new(MockCsvParser));
    assert_eq!(registry.len(), 1);

    let csv_bytes = b"HEADER,MOCK_BCA_CSV\n17/10,PAYROLL,50000\n";
    let verified = registry
        .parse_and_verify(csv_bytes, "bca.csv", None)
        .expect("registry parse_and_verify");
    assert_eq!(verified.statement.institution_code, "BCA");
    assert_eq!(verified.file_sha256, sha256_hex(csv_bytes));
    assert_eq!(verified.rows.len(), 3);

    // Unrecognized CSV format returns UnsupportedStatementFormat
    let unknown_csv = b"COL_A,COL_B\n1,2\n";
    let err = registry
        .parse_and_verify(unknown_csv, "unknown.csv", None)
        .unwrap_err();
    assert_eq!(err.code, ResponseCode::UnprocessableEntity);
    assert_eq!(err.reason, ErrorReason::UnsupportedStatementFormat);

    // Direct `new()` constructor works identically
    let reg2 = StatementParserRegistry::new(vec![Box::new(MockCsvParser)]);
    assert_eq!(reg2.len(), 1);
}

#[tokio::test]
async fn live_postgres_migration_0008_statement_imports_invariants() {
    let Ok(database_url) = std::env::var("TEST_DATABASE_URL") else {
        return;
    };

    let db_cfg = finance_backend::config::DatabaseConfig {
        url: SecretString::from(database_url.clone()),
        direct_url: Some(SecretString::from(database_url)),
        max_connections: 5,
        acquire_timeout_secs: 5,
        auto_migrate: false,
    };
    finance_backend::pkg::database::postgres::run_migrations(&db_cfg.url)
        .await
        .expect("run migrations including 0008_statement_imports");
    let pool = finance_backend::pkg::database::postgres::connect_pool(&db_cfg)
        .await
        .expect("connect test postgres");

    let user_id = uuid::Uuid::now_v7();
    let ws_id = uuid::Uuid::now_v7();
    let email = format!("fin301_{user_id}@example.com");

    sqlx::query(
        "INSERT INTO users (id, email, password_hash, full_name, email_verified_at) \
         VALUES ($1, $2, 'hash', 'FIN 301 Tester', NOW())",
    )
    .bind(user_id)
    .bind(&email)
    .execute(&pool)
    .await
    .expect("insert user");

    sqlx::query(
        "INSERT INTO workspaces (id, name, base_currency, timezone, created_by) \
         VALUES ($1, 'FIN301 WS', 'IDR', 'Asia/Jakarta', $2)",
    )
    .bind(ws_id)
    .bind(user_id)
    .execute(&pool)
    .await
    .expect("insert workspace");

    let batch_id = uuid::Uuid::now_v7();
    let sha = sha256_hex(batch_id.as_bytes());
    let serial = format!("S01-TEST-{batch_id}");

    sqlx::query(
        r#"
        INSERT INTO import_batches (
            id, workspace_id, uploaded_by, institution_code, file_format, original_filename,
            file_sha256, statement_serial_number, period_start, period_end,
            statement_starting_balance, statement_total_incoming, statement_total_outgoing,
            statement_ending_balance, total_rows, status, expires_at
        )
        VALUES (
            $1, $2, $3, 'SEABANK', 'PDF', 'oct.pdf',
            $4, $5, DATE '2026-10-01', DATE '2026-10-31',
            100000, 50000, 30000, 120000, 1, 'STAGED', NOW() + INTERVAL '48 hours'
        )
        "#,
    )
    .bind(batch_id)
    .bind(ws_id)
    .bind(user_id)
    .bind(&sha)
    .bind(&serial)
    .execute(&pool)
    .await
    .expect("insert staged import_batch");

    // Duplicate SHA-256 within same workspace while STAGED must violate uq_import_batches_ws_sha256
    let dup_res = sqlx::query(
        r#"
        INSERT INTO import_batches (
            id, workspace_id, uploaded_by, institution_code, file_format, original_filename,
            file_sha256, period_start, period_end,
            statement_starting_balance, statement_total_incoming, statement_total_outgoing,
            statement_ending_balance, total_rows, status, expires_at
        )
        VALUES (
            $1, $2, $3, 'SEABANK', 'PDF', 'oct_copy.pdf',
            $4, DATE '2026-10-01', DATE '2026-10-31',
            100000, 50000, 30000, 120000, 1, 'STAGED', NOW() + INTERVAL '48 hours'
        )
        "#,
    )
    .bind(uuid::Uuid::now_v7())
    .bind(ws_id)
    .bind(user_id)
    .bind(&sha)
    .execute(&pool)
    .await;
    assert!(
        dup_res.is_err(),
        "duplicate active file_sha256 must fail unique index"
    );

    // Insert a staging row and verify constraints
    let row_id = uuid::Uuid::now_v7();
    let fp = sha256_hex(row_id.as_bytes());
    sqlx::query(
        r#"
        INSERT INTO import_staging_rows (
            id, workspace_id, batch_id, row_index, transaction_date, direction,
            amount, statement_end_balance, computed_end_balance,
            raw_description, cleaned_description, dedup_fingerprint,
            match_kind, proposed_tx_type, resolution_action
        )
        VALUES (
            $1, $2, $3, 1, DATE '2026-10-26', 'OUTGOING',
            15000, 135000, 135000,
            'PT INDOSAT Tbk', 'PT INDOSAT Tbk', $4,
            'NEW_ENTRY', $5, 'IMPORT'
        )
        "#,
    )
    .bind(row_id)
    .bind(ws_id)
    .bind(batch_id)
    .bind(&fp)
    .bind(TransactionType::Expense.as_str())
    .execute(&pool)
    .await
    .expect("insert import_staging_row");

    // Cleanup cascades cleanly
    sqlx::query("DELETE FROM workspaces WHERE id = $1")
        .bind(ws_id)
        .execute(&pool)
        .await
        .expect("cleanup workspace");
    sqlx::query("DELETE FROM users WHERE id = $1")
        .bind(user_id)
        .execute(&pool)
        .await
        .expect("cleanup user");
}
