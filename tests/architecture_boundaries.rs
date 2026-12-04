//! Automated Clean Architecture Boundary Gate.
//! Fails CI immediately if any module imports forbidden cross-layer crates or uses floating-point types in financial layers.

use std::{
    fmt, fs,
    path::{Path, PathBuf},
};

#[derive(Debug)]
struct BoundaryViolation {
    file: PathBuf,
    line_no: usize,
    rule: &'static str,
    line: String,
}

impl fmt::Display for BoundaryViolation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{}:{}: {} => `{}`",
            self.file.display(),
            self.line_no,
            self.rule,
            self.line
        )
    }
}

fn collect_rs_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_rs_files(&path, out);
        } else if path.extension().and_then(|e| e.to_str()) == Some("rs") {
            // Skip dedicated *_test.rs files inside modules from handler/test-harness checks if needed
            let file_name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
            if !file_name.ends_with("_test.rs") {
                out.push(path);
            }
        }
    }
}

fn strip_line_comment(line: &str) -> &str {
    match line.find("//") {
        Some(idx) => &line[..idx],
        None => line,
    }
}

fn contains_token(code_line: &str, needle: &str) -> bool {
    if needle.contains("::") {
        return code_line.contains(needle);
    }

    code_line.contains(&format!("{needle}::"))
        || code_line.contains(&format!("use {needle};"))
        || code_line.contains(&format!("use {needle} "))
        || code_line.contains(&format!("use {needle}{{"))
        || code_line.contains(&format!("extern crate {needle}"))
}

fn contains_float_primitive(code_line: &str) -> bool {
    // Tokenize on non-identifier characters so identifiers like `pdf64` do not false-positive,
    // while real `f32` or `f64` type usages are strictly caught.
    code_line
        .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
        .any(|tok| tok == "f32" || tok == "f64")
}

fn check_source_against_rules(
    file: &Path,
    source: &str,
    forbidden_tokens: &[(&'static str, &'static str)],
    forbid_floats: bool,
) -> Vec<BoundaryViolation> {
    let mut violations = Vec::new();
    let mut in_cfg_test = false;

    for (idx, raw_line) in source.lines().enumerate() {
        let trimmed = raw_line.trim();
        if trimmed.starts_with("#[cfg(test)]") {
            in_cfg_test = true;
        }
        if in_cfg_test {
            continue;
        }

        let code = strip_line_comment(trimmed);
        if code.is_empty() {
            continue;
        }

        for &(needle, rule_desc) in forbidden_tokens {
            if contains_token(code, needle) {
                violations.push(BoundaryViolation {
                    file: file.to_path_buf(),
                    line_no: idx + 1,
                    rule: rule_desc,
                    line: code.to_string(),
                });
            }
        }

        if forbid_floats && contains_float_primitive(code) {
            violations.push(BoundaryViolation {
                file: file.to_path_buf(),
                line_no: idx + 1,
                rule: "Floating-point primitives (f32/f64) are strictly banned; use rust_decimal::Decimal",
                line: code.to_string(),
            });
        }
    }

    violations
}

#[test]
fn enforce_clean_architecture_layer_boundaries() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut all_violations = Vec::new();

    // 1. Domain Layer: Pure structs/enums/DTOs only. Zero HTTP, DB, Cache, or Module coupling.
    let domain_rules: &[(&str, &str)] = &[
        ("axum", "domain/ must never import axum"),
        ("tower", "domain/ must never import tower"),
        ("hyper", "domain/ must never import hyper"),
        ("http::", "domain/ must never import http crate"),
        ("sqlx", "domain/ must never import sqlx"),
        ("redis", "domain/ must never import redis"),
        ("reqwest", "domain/ must never import reqwest"),
        ("lopdf", "domain/ must never import PDF parsers"),
        ("crate::modules", "domain/ must never depend on modules/"),
    ];
    let mut domain_files = Vec::new();
    collect_rs_files(&root.join("domain"), &mut domain_files);
    for file in domain_files {
        let src = fs::read_to_string(&file).expect("read domain file");
        all_violations.extend(check_source_against_rules(&file, &src, domain_rules, true));
    }

    // 2. Shared Error Contract (`pkg/error`): Must remain HTTP-framework & DB agnostic.
    let error_rules: &[(&str, &str)] = &[
        (
            "axum",
            "pkg/error/ must stay independent of axum (IntoResponse belongs in pkg/response/)",
        ),
        ("sqlx", "pkg/error/ must not couple directly to sqlx"),
        ("redis", "pkg/error/ must not couple directly to redis"),
    ];
    let mut error_files = Vec::new();
    collect_rs_files(&root.join("pkg").join("error"), &mut error_files);
    for file in error_files {
        let src = fs::read_to_string(&file).expect("read pkg/error file");
        all_violations.extend(check_source_against_rules(&file, &src, error_rules, true));
    }

    // 3. Feature Modules (`src/modules/<feature>/{handler, usecase, repository}`)
    let modules_dir = root.join("modules");
    if let Ok(features) = fs::read_dir(&modules_dir) {
        for feature in features.flatten() {
            let feature_path = feature.path();
            if !feature_path.is_dir() {
                continue;
            }

            // 3a. Usecase Layer: Pure business flow only. Zero HTTP transport, raw SQL, or Redis driver!
            let usecase_rules: &[(&str, &str)] = &[
                ("axum", "usecase/ must never import axum HTTP types"),
                ("tower", "usecase/ must never import tower"),
                ("hyper", "usecase/ must never import hyper"),
                ("http::", "usecase/ must never import http transport types"),
                (
                    "sqlx",
                    "usecase/ must never import sqlx directly; use repository/ or TxManager",
                ),
                (
                    "redis",
                    "usecase/ must never import redis directly; use cache/ or repository/",
                ),
                ("::handler", "usecase/ must never depend on handler/"),
            ];
            let mut uc_files = Vec::new();
            collect_rs_files(&feature_path.join("usecase"), &mut uc_files);
            for file in uc_files {
                let src = fs::read_to_string(&file).expect("read usecase file");
                all_violations.extend(check_source_against_rules(&file, &src, usecase_rules, true));
            }

            // 3b. Handler Layer: Thin HTTP adapter only. Zero direct DB/Redis/Repository access!
            let handler_rules: &[(&str, &str)] = &[
                ("sqlx", "handler/ must never import sqlx"),
                ("redis", "handler/ must never import redis"),
                (
                    "::repository",
                    "handler/ must never bypass usecase/ to call repository/",
                ),
            ];
            let mut hd_files = Vec::new();
            collect_rs_files(&feature_path.join("handler"), &mut hd_files);
            for file in hd_files {
                let src = fs::read_to_string(&file).expect("read handler file");
                all_violations.extend(check_source_against_rules(&file, &src, handler_rules, true));
            }

            // 3c. Repository Layer: Pure persistence only. Zero HTTP or Usecase coupling!
            let repo_rules: &[(&str, &str)] = &[
                ("axum", "repository/ must never import axum"),
                ("tower", "repository/ must never import tower"),
                ("hyper", "repository/ must never import hyper"),
                ("::handler", "repository/ must never depend on handler/"),
                ("::usecase", "repository/ must never depend on usecase/"),
            ];
            let mut rp_files = Vec::new();
            collect_rs_files(&feature_path.join("repository"), &mut rp_files);
            for file in rp_files {
                let src = fs::read_to_string(&file).expect("read repository file");
                all_violations.extend(check_source_against_rules(&file, &src, repo_rules, true));
            }
        }
    }

    let formatted = all_violations
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join("\n");

    assert!(
        all_violations.is_empty(),
        "Clean Architecture boundary violations detected:\n{formatted}"
    );
}

#[test]
fn boundary_scanner_catches_simulated_violations() {
    let fake_usecase = r#"
        // use axum::Router; -> comments should be ignored!
        use sqlx::PgPool;
        pub struct SafeReadinessDto {
            pub redis: bool,
        }
        pub struct BadMoney {
            pub amount: f64,
        }
    "#;
    let rules: &[(&str, &str)] = &[
        ("axum", "no axum"),
        ("sqlx", "no sqlx"),
        ("redis", "no redis"),
    ];
    let found = check_source_against_rules(Path::new("fake_usecase.rs"), fake_usecase, rules, true);
    assert_eq!(
        found.len(),
        2,
        "Expected sqlx import and f64 usage to be caught without false-positive on field `redis`"
    );
}
