//! Pure domain entities and 22-Check Data Quality & Reconciliation Integrity evaluator (`FIN-502`).
//! Strictly uses `rust_decimal::Decimal` (never `f32`/`f64`) and `#[serde(rename_all = "camelCase")]`.

use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use time::Date;
use uuid::Uuid;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum CheckSeverity {
    Error,
    Warning,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum CheckItemStatus {
    Ok,
    ActionNeeded,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum DiagnosticOverallStatus {
    AllOk,
    HasWarnings,
    HasErrors,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiagnosticCheckItem {
    pub code: String,
    pub title: String,
    pub severity: CheckSeverity,
    pub status: CheckItemStatus,
    pub issue_count: usize,
    pub summary: String,
    pub remediation_hint: String,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub sample_ids: Vec<Uuid>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiagnosticsReportResponse {
    #[serde(with = "crate::domain::common::iso_date")]
    pub checked_date: Date,
    pub overall_status: DiagnosticOverallStatus,
    pub total_checks: usize,
    pub error_checks_triggered: usize,
    pub warning_checks_triggered: usize,
    pub total_issue_items: usize,
    pub checks: Vec<DiagnosticCheckItem>,
}

#[derive(Debug, Clone, Default)]
pub struct CheckFinding {
    pub count: usize,
    pub sample_ids: Vec<Uuid>,
    pub detail_note: Option<String>,
}

impl CheckFinding {
    #[must_use]
    pub fn clean() -> Self {
        Self::default()
    }

    #[must_use]
    pub fn from_ids(mut ids: Vec<Uuid>, detail_note: Option<String>) -> Self {
        let count = ids.len();
        ids.truncate(5);
        Self {
            count,
            sample_ids: ids,
            detail_note,
        }
    }
}

/// Consolidated metrics gathered from workspace tables to evaluate all 22 health checks (`CHK_01`..`CHK_22`).
#[derive(Debug, Clone, Default)]
pub struct DiagnosticRawFindings {
    pub chk01_balance_drift: CheckFinding,
    pub chk02_split_sum_mismatch: CheckFinding,
    pub chk03_invalid_transfers: CheckFinding,
    pub chk04_reimbursement_overpay: CheckFinding,
    pub chk05_overallocated_envelopes: CheckFinding,
    pub chk06_expired_staged_batches: CheckFinding,
    pub chk07_uncategorized_inbox: CheckFinding,
    pub chk08_unmatched_reconciliations: CheckFinding,
    pub chk09_negative_liquid_accounts: CheckFinding,
    pub chk10_credit_limit_exceeded: CheckFinding,
    pub chk11_unbudgeted_spending: CheckFinding,
    pub chk12_budget_exceeds_income: Option<(Decimal, Decimal)>,
    pub chk13_exceeded_budget_categories: CheckFinding,
    pub chk14_pending_transactions: CheckFinding,
    pub chk15_future_dated_transactions: CheckFinding,
    pub chk16_overdue_recurring_bills: CheckFinding,
    pub chk17_unsettled_reimbursements: CheckFinding,
    pub chk18_stale_or_errored_tickers: CheckFinding,
    pub chk19_behind_savings_goals: CheckFinding,
    pub chk20_missing_emergency_fund: bool,
    pub chk21_never_reconciled_accounts: CheckFinding,
    pub chk22_uncommitted_staged_batches: CheckFinding,
}

/// Evaluates all 22 Sheet-11 Data Quality & Reconciliation Integrity checks (`CHK_01`..`CHK_22`).
#[must_use]
pub fn compile_diagnostics_report(
    checked_date: Date,
    raw: DiagnosticRawFindings,
) -> DiagnosticsReportResponse {
    let chk12_finding = match raw.chk12_budget_exceeds_income {
        Some((planned, income)) if income > Decimal::ZERO && planned > income => CheckFinding {
            count: 1,
            sample_ids: Vec::new(),
            detail_note: Some(format!(
                "Total anggaran Rp {} melampaui pemasukan bulan ini Rp {}",
                planned.round_dp(0),
                income.round_dp(0)
            )),
        },
        _ => CheckFinding::clean(),
    };

    let chk20_finding = if raw.chk20_missing_emergency_fund {
        CheckFinding {
            count: 1,
            sample_ids: Vec::new(),
            detail_note: Some("Belum ada target tabungan aktif bertanda Dana Darurat".to_string()),
        }
    } else {
        CheckFinding::clean()
    };

    let checks = vec![
        // ERROR-level structural & ledger reconciliation checks (CHK_01..CHK_06)
        build_check(
            "CHK_01",
            "Kecocokan Cached Balance vs Kalkulasi Ulang Buku Besar",
            CheckSeverity::Error,
            raw.chk01_balance_drift,
            "Seluruh cached_balance rekening cocok Rp 0 terhadap opening_balance + mutasi buku besar",
            "Jalankan rekonsiliasi saldo atau audit mutasi pada rekening yang berselisih",
        ),
        build_check(
            "CHK_02",
            "Integritas Nominal Transaksi Split vs Rincian Anak",
            CheckSeverity::Error,
            raw.chk02_split_sum_mismatch,
            "Seluruh transaksi split memiliki jumlah rincian yang sama persis dengan nominal induk",
            "Perbaiki rincian split agar total nominal anak sama persis dengan transaksi induk",
        ),
        build_check(
            "CHK_03",
            "Validitas Rekening Tujuan pada Transaksi Transfer",
            CheckSeverity::Error,
            raw.chk03_invalid_transfers,
            "Seluruh transaksi TRANSFER memiliki rekening sumber dan tujuan aktif yang berbeda",
            "Periksa transaksi transfer yang kehilangan rekening tujuan atau menunjuk rekening yang sama",
        ),
        build_check(
            "CHK_04",
            "Batas Pelunasan Piutang Talangan (Reimbursement)",
            CheckSeverity::Error,
            raw.chk04_reimbursement_overpay,
            "Tidak ada transaksi talangan yang nilai pelunasannya melebihi pengeluaran asli",
            "Koreksi nominal pelunasan talangan agar tidak melampaui nilai transaksi asli",
        ),
        build_check(
            "CHK_05",
            "Kapasitas Amplop Tabungan Virtual vs Saldo Kas Aktual",
            CheckSeverity::Error,
            raw.chk05_overallocated_envelopes,
            "Total alokasi amplop virtual pada setiap rekening berada dalam batas saldo aktual",
            "Kurangi alokasi amplop virtual pada rekening yang saldonya turun di bawah total alokasi",
        ),
        build_check(
            "CHK_06",
            "Batch Staging Mutasi Bank Kadaluarsa yang Tertinggal",
            CheckSeverity::Error,
            raw.chk06_expired_staged_batches,
            "Tidak ada batch staging mutasi kadaluarsa yang tertahan di database",
            "Hapus atau unggah ulang batch mutasi yang telah melewati masa tunggu 48 jam",
        ),
        // WARNING-level financial hygiene & operational checks (CHK_07..CHK_22)
        build_check(
            "CHK_07",
            "Inbox Transaksi Belum Dikategorikan (Needs Review)",
            CheckSeverity::Warning,
            raw.chk07_uncategorized_inbox,
            "Inbox bersih — seluruh transaksi sudah memiliki kategori yang terverifikasi",
            "Buka Inbox Uncategorized dan gunakan Bulk Categorize (+ simpan aturan otomatis)",
        ),
        build_check(
            "CHK_08",
            "Selisih Saldo Buku Besar vs Saldo Akhir Mutasi Bank Terakhir",
            CheckSeverity::Warning,
            raw.chk08_unmatched_reconciliations,
            "Titik rekonsiliasi terakhir pada seluruh rekening cocok dengan saldo mutasi bank",
            "Unggah mutasi PDF terbaru atau catat penyesuaian saldo pada rekening terkait",
        ),
        build_check(
            "CHK_09",
            "Rekening Kas / Bank Non-Kredit Bersaldo Negatif",
            CheckSeverity::Warning,
            raw.chk09_negative_liquid_accounts,
            "Seluruh rekening kas, bank, dan e-wallet memiliki saldo >= Rp 0",
            "Periksa apakah opening_balance belum diisi atau ada pemasukan/top-up yang belum tercatat",
        ),
        build_check(
            "CHK_10",
            "Pemakaian Kartu Kredit / Paylater Melampaui Limit",
            CheckSeverity::Warning,
            raw.chk10_credit_limit_exceeded,
            "Seluruh akun kartu kredit & paylater berada di dalam batas credit_limit",
            "Segera lunasi sebagian tagihan kartu kredit atau perbarui batas limit kartu",
        ),
        build_check(
            "CHK_11",
            "Pengeluaran Bulan Berjalan di Luar Anggaran (Unbudgeted)",
            CheckSeverity::Warning,
            raw.chk11_unbudgeted_spending,
            "Seluruh kategori pengeluaran bulan ini telah memiliki plafon anggaran",
            "Tambahkan plafon anggaran bulanan untuk kategori pengeluaran yang belum dianggarkan",
        ),
        build_check(
            "CHK_12",
            "Total Plafon Anggaran Melebihi Pemasukan Bulan Ini",
            CheckSeverity::Warning,
            chk12_finding,
            "Total plafon anggaran bulanan berada dalam kapasitas pemasukan bulan berjalan",
            "Pangkas plafon kategori keinginan (Wants) agar total anggaran tidak melampaui pemasukan",
        ),
        build_check(
            "CHK_13",
            "Kategori Anggaran yang Jebol (> 100%) Bulan Ini",
            CheckSeverity::Warning,
            raw.chk13_exceeded_budget_categories,
            "Tidak ada kategori anggaran yang melampaui plafon 100% bulan ini",
            "Tahan pengeluaran pada kategori terkait atau realokasi plafon dari kategori lain",
        ),
        build_check(
            "CHK_14",
            "Transaksi Menggantung Berstatus PENDING",
            CheckSeverity::Warning,
            raw.chk14_pending_transactions,
            "Tidak ada transaksi berstatus PENDING yang belum diselesaikan",
            "Tinjau transaksi PENDING dan ubah ke COMPLETED atau VOIDED setelah mutasi kliring",
        ),
        build_check(
            "CHK_15",
            "Transaksi Bertanggal Masa Depan (Future-Dated)",
            CheckSeverity::Warning,
            raw.chk15_future_dated_transactions,
            "Tidak ditemukan transaksi bertanggal melampaui hari ini (WIB)",
            "Periksa kemungkinan salah ketik tahun/bulan pada tanggal transaksi",
        ),
        build_check(
            "CHK_16",
            "Tagihan Rutin Lewat Jatuh Tempo (Overdue Bills)",
            CheckSeverity::Warning,
            raw.chk16_overdue_recurring_bills,
            "Seluruh tagihan rutin yang jatuh tempo hingga hari ini sudah terbayar",
            "Lunasi tagihan terkait dan catat transaksinya atau perbarui match_pattern tagihan",
        ),
        build_check(
            "CHK_17",
            "Piutang Uang Talangan Teman Belum Lunas",
            CheckSeverity::Warning,
            raw.chk17_unsettled_reimbursements,
            "Seluruh transaksi talangan (isReimbursable) telah dilunasi penuh",
            "Tagih sisa piutang talangan dan catat pelunasannya lewat endpoint settle-reimbursement",
        ),
        build_check(
            "CHK_18",
            "Ticker Harga Pasar Investasi Gagal Sinkron / Kosong",
            CheckSeverity::Warning,
            raw.chk18_stale_or_errored_tickers,
            "Seluruh ticker investasi otomatis memiliki harga pasar IDR yang valid",
            "Periksa simbol ticker aset atau isi manualMarketPrice sebagai harga cadangan",
        ),
        build_check(
            "CHK_19",
            "Target Tabungan Tertinggal dari Jadwal (Behind Schedule)",
            CheckSeverity::Warning,
            raw.chk19_behind_savings_goals,
            "Seluruh target tabungan aktif berada pada jalur ON_TRACK atau COMPLETED",
            "Tingkatkan rencana setoran bulanan atau sesuaikan target_date tujuan tabungan",
        ),
        build_check(
            "CHK_20",
            "Keberadaan Target Dana Darurat Aktif",
            CheckSeverity::Warning,
            chk20_finding,
            "Workspace telah memiliki target Dana Darurat aktif sebagai jaring pengaman",
            "Buat 1 Savings Goal dengan penanda isEmergencyFund = true (ideal 6x pengeluaran bulanan)",
        ),
        build_check(
            "CHK_21",
            "Rekening Aktif yang Belum Pernah Direkonsiliasi",
            CheckSeverity::Warning,
            raw.chk21_never_reconciled_accounts,
            "Seluruh rekening aktif memiliki riwayat rekonsiliasi saldo",
            "Lakukan rekonsiliasi saldo manual atau unggah mutasi PDF perdana pada rekening tersebut",
        ),
        build_check(
            "CHK_22",
            "Meja Staging Mutasi Bank yang Belum Di-Commit",
            CheckSeverity::Warning,
            raw.chk22_uncommitted_staged_batches,
            "Tidak ada pratinjau mutasi bank yang menunggu konfirmasi commit",
            "Selesaikan peninjauan batch staging lalu klik Commit atau Discard sebelum kadaluarsa",
        ),
    ];

    let mut error_checks_triggered: usize = 0;
    let mut warning_checks_triggered: usize = 0;
    let mut total_issue_items: usize = 0;

    for item in &checks {
        if item.status == CheckItemStatus::ActionNeeded {
            total_issue_items = total_issue_items.saturating_add(item.issue_count);
            match item.severity {
                CheckSeverity::Error => {
                    error_checks_triggered = error_checks_triggered.saturating_add(1);
                }
                CheckSeverity::Warning => {
                    warning_checks_triggered = warning_checks_triggered.saturating_add(1);
                }
            }
        }
    }

    let overall_status = if error_checks_triggered > 0 {
        DiagnosticOverallStatus::HasErrors
    } else if warning_checks_triggered > 0 {
        DiagnosticOverallStatus::HasWarnings
    } else {
        DiagnosticOverallStatus::AllOk
    };

    DiagnosticsReportResponse {
        checked_date,
        overall_status,
        total_checks: checks.len(),
        error_checks_triggered,
        warning_checks_triggered,
        total_issue_items,
        checks,
    }
}

fn build_check(
    code: &str,
    title: &str,
    severity: CheckSeverity,
    finding: CheckFinding,
    ok_summary: &str,
    remediation_hint: &str,
) -> DiagnosticCheckItem {
    if finding.count == 0 {
        DiagnosticCheckItem {
            code: code.to_string(),
            title: title.to_string(),
            severity,
            status: CheckItemStatus::Ok,
            issue_count: 0,
            summary: ok_summary.to_string(),
            remediation_hint: remediation_hint.to_string(),
            sample_ids: Vec::new(),
        }
    } else {
        let summary = finding.detail_note.unwrap_or_else(|| {
            format!("Ditemukan {} item yang memerlukan perhatian", finding.count)
        });
        DiagnosticCheckItem {
            code: code.to_string(),
            title: title.to_string(),
            severity,
            status: CheckItemStatus::ActionNeeded,
            issue_count: finding.count,
            summary,
            remediation_hint: remediation_hint.to_string(),
            sample_ids: finding.sample_ids,
        }
    }
}
