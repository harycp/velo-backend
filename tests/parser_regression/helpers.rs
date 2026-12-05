use std::{collections::BTreeMap, sync::Arc};

use lopdf::{
    content::{Content, Operation},
    dictionary,
    encryption::crypt_filters::{Aes128CryptFilter, CryptFilter},
    Document, EncryptionState, EncryptionVersion, Object, Permissions, Stream,
};
use time::{Date, Month};

pub fn date(year: i32, month: Month, day: u8) -> Date {
    Date::from_calendar_date(year, month, day).expect("valid test date")
}

/// Emit a positioned single-line text span `(x, y, text)` into a synthetic PDF content stream.
pub fn text_at(ops: &mut Vec<Operation>, x: f32, y: f32, text: &str) {
    ops.push(Operation::new("BT", vec![]));
    ops.push(Operation::new("Tf", vec!["F1".into(), 9.into()]));
    ops.push(Operation::new(
        "Tm",
        vec![
            1.into(),
            0.into(),
            0.into(),
            1.into(),
            Object::Real(f64::from(x)),
            Object::Real(f64::from(y)),
        ],
    ));
    ops.push(Operation::new("Tj", vec![Object::string_literal(text)]));
    ops.push(Operation::new("ET", vec![]));
}

fn build_doc_from_pages(pages_spans: Vec<Vec<(f32, f32, &str)>>) -> Document {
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

    let mut kids = Vec::with_capacity(pages_spans.len());
    for page in pages_spans {
        let mut ops = Vec::with_capacity(page.len() * 5);
        for (x, y, txt) in page {
            text_at(&mut ops, x, y, txt);
        }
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
    doc.trailer.set(
        "ID",
        vec![
            Object::string_literal("0123456789abcdef"),
            Object::string_literal("fedcba9876543210"),
        ],
    );
    doc.compress();
    doc
}

/// Serialize one or more pages of positioned text spans into an in-memory PDF byte vector.
pub fn build_pdf_from_pages(pages_spans: Vec<Vec<(f32, f32, &str)>>) -> Vec<u8> {
    let mut doc = build_doc_from_pages(pages_spans);
    let mut bytes = Vec::new();
    doc.save_to(&mut bytes).expect("save synthetic pdf");
    bytes
}

/// Serialize positioned text spans into an AES-128 password-protected PDF strictly in RAM.
pub fn build_encrypted_pdf_from_pages(
    pages_spans: Vec<Vec<(f32, f32, &str)>>,
    user_password: &str,
) -> Vec<u8> {
    let mut doc = build_doc_from_pages(pages_spans);
    let permissions = Permissions::PRINTABLE | Permissions::COPYABLE;
    let crypt_filter: Arc<dyn CryptFilter> = Arc::new(Aes128CryptFilter);
    let state = EncryptionState::try_from(EncryptionVersion::V4 {
        document: &doc,
        encrypt_metadata: true,
        crypt_filters: BTreeMap::from([(b"StdCF".to_vec(), crypt_filter)]),
        stream_filter: b"StdCF".to_vec(),
        string_filter: b"StdCF".to_vec(),
        owner_password: "mandiri-owner-secret",
        user_password,
        permissions,
    })
    .expect("build AES-128 encryption state");
    doc.encrypt(&state).expect("encrypt synthetic pdf");

    let mut bytes = Vec::new();
    doc.save_to(&mut bytes)
        .expect("save encrypted synthetic pdf");
    bytes
}
