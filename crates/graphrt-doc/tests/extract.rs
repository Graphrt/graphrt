//! Format extraction tests with fixtures generated in-test.
//! Requires every format feature (the default feature set).

#![cfg(all(feature = "pdf", feature = "office", feature = "spreadsheet", feature = "epub", feature = "email"))]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

mod support;

use std::io::{Cursor, Write};

use graphrt_doc::{DocError, Format, Options, OutputFormat, extract, extract_detailed};
use support::{pdf_with_content, pdf_with_forms, pdf_with_pages, zip_of};

fn md() -> Options {
    Options::default().with_format(OutputFormat::Markdown)
}

const W: &str = r#"xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main""#;

fn docx() -> Vec<u8> {
    let doc = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?><w:document {W}><w:body>
<w:p><w:r><w:t>Quarterly</w:t></w:r><w:r><w:t xml:space="preserve"> report &amp; notes</w:t></w:r></w:p>
<w:p><w:r><w:t>Line one</w:t><w:br/><w:t>Line two</w:t></w:r></w:p>
<w:tbl>
 <w:tr><w:tc><w:p><w:r><w:t>Item</w:t></w:r></w:p></w:tc><w:tc><w:p><w:r><w:t>Qty</w:t></w:r></w:p></w:tc></w:tr>
 <w:tr><w:tc><w:p><w:r><w:t>Apple</w:t></w:r></w:p></w:tc><w:tc><w:p><w:r><w:t>3</w:t></w:r></w:p></w:tc></w:tr>
</w:tbl>
<w:p><w:r><w:t>After table</w:t></w:r></w:p>
</w:body></w:document>"#
    );
    zip_of(&[("[Content_Types].xml", "<Types/>"), ("word/document.xml", &doc)])
}

#[test]
fn docx_paragraphs_breaks_and_tables() {
    let bytes = docx();
    let text = extract(&bytes, None, Some("r.docx"), &Options::default()).unwrap();
    assert_eq!(text, "Quarterly report & notes\nLine one\nLine two\nItem\tQty\nApple\t3\nAfter table");
    let markdown = extract(&bytes, None, Some("r.docx"), &md()).unwrap();
    assert!(markdown.contains("| Item | Qty |\n| --- | --- |\n| Apple | 3 |"), "{markdown}");
    // Detected from content alone (zip container inspection).
    let detailed = extract_detailed(&bytes, None, None, &Options::default()).unwrap();
    assert_eq!(detailed.format, Format::Docx);
}

#[test]
fn pptx_slides_in_numeric_order() {
    let slide = |text: &str| {
        format!(
            r#"<p:sld xmlns:p="p" xmlns:a="a"><p:cSld><p:spTree><p:sp><p:txBody>
<a:p><a:r><a:t>{text}</a:t></a:r></a:p><a:p><a:r><a:t>bullet</a:t></a:r></a:p>
</p:txBody></p:sp></p:spTree></p:cSld></p:sld>"#
        )
    };
    let bytes = zip_of(&[
        ("ppt/presentation.xml", "<p:presentation/>"),
        ("ppt/slides/slide10.xml", &slide("Ten")),
        ("ppt/slides/slide2.xml", &slide("Two")),
    ]);
    let text = extract(&bytes, None, Some("deck.pptx"), &Options::default()).unwrap();
    assert_eq!(text, "Slide 2\nTwo\nbullet\n\nSlide 10\nTen\nbullet");
    let markdown = extract(&bytes, None, Some("deck.pptx"), &md()).unwrap();
    assert!(markdown.starts_with("## Slide 2\n"));
}

#[test]
fn epub_follows_spine_order() {
    let bytes = zip_of(&[
        ("mimetype", "application/epub+zip"),
        (
            "META-INF/container.xml",
            r#"<container><rootfiles><rootfile full-path="OEBPS/content.opf"/></rootfiles></container>"#,
        ),
        (
            "OEBPS/content.opf",
            r#"<package><manifest>
<item id="c1" href="ch%201.xhtml"/><item id="c2" href="ch2.xhtml"/></manifest>
<spine><itemref idref="c2"/><itemref idref="c1"/></spine></package>"#,
        ),
        ("OEBPS/ch 1.xhtml", "<html><body><h1>One</h1><p>first</p></body></html>"),
        ("OEBPS/ch2.xhtml", "<html><body><h1>Two</h1><p>second</p></body></html>"),
    ]);
    let text = extract(&bytes, None, None, &Options::default()).unwrap();
    assert_eq!(text, "Two\n\nsecond\n\nOne\n\nfirst");
}

fn xlsx() -> Vec<u8> {
    zip_of(&[
        (
            "[Content_Types].xml",
            r#"<?xml version="1.0" encoding="UTF-8"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
<Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
<Default Extension="xml" ContentType="application/xml"/>
<Override PartName="/xl/workbook.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"/>
<Override PartName="/xl/worksheets/sheet1.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml"/>
</Types>"#,
        ),
        (
            "_rels/.rels",
            r#"<?xml version="1.0" encoding="UTF-8"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
<Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="xl/workbook.xml"/>
</Relationships>"#,
        ),
        (
            "xl/workbook.xml",
            r#"<?xml version="1.0" encoding="UTF-8"?><workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
<sheets><sheet name="Stock" sheetId="1" r:id="rId1"/></sheets></workbook>"#,
        ),
        (
            "xl/_rels/workbook.xml.rels",
            r#"<?xml version="1.0" encoding="UTF-8"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
<Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/>
</Relationships>"#,
        ),
        (
            "xl/worksheets/sheet1.xml",
            r#"<?xml version="1.0" encoding="UTF-8"?><worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData>
<row r="1"><c r="A1" t="inlineStr"><is><t>Item</t></is></c><c r="B1" t="inlineStr"><is><t>Qty</t></is></c></row>
<row r="2"><c r="A2" t="inlineStr"><is><t>Pear</t></is></c><c r="B2"><v>7</v></c></row>
</sheetData></worksheet>"#,
        ),
    ])
}

#[test]
fn xlsx_sheets_as_tables() {
    let bytes = xlsx();
    let markdown = extract(&bytes, None, Some("stock.xlsx"), &md()).unwrap();
    assert_eq!(markdown, "## Stock\n| Item | Qty |\n| --- | --- |\n| Pear | 7 |");
    let text = extract(&bytes, None, None, &Options::default()).unwrap();
    assert_eq!(text, "Stock\nItem\tQty\nPear\t7");
}

/// A one-page PDF showing `text`.
fn pdf(text: &str) -> Vec<u8> {
    pdf_with_content(format!("BT /F1 24 Tf 72 720 Td ({text}) Tj ET").as_bytes())
}

#[test]
fn pdf_text() {
    let text = extract(&pdf("Hello PDF world"), None, None, &Options::default()).unwrap();
    assert_eq!(text.trim(), "Hello PDF world");
}

#[test]
fn pdf_next_line_show_operators_keep_every_line() {
    // What Ghostscript's ps2pdf writes: the first line with Tj, the rest with `'`.
    let content = b"BT /F1 12 Tf 1 0 0 1 72 720 Tm (Kebijakan Cuti) Tj 20 TL \
        (Setiap karyawan berhak atas 14 hari cuti.) ' 16 TL (Sisa cuti maksimal 3 hari.) ' ET";
    let text = extract(&pdf_with_content(content), None, None, &Options::default()).unwrap();
    let lines: Vec<&str> = text.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
    assert_eq!(
        lines,
        ["Kebijakan Cuti", "Setiap karyawan berhak atas 14 hari cuti.", "Sisa cuti maksimal 3 hari."],
        "{text:?}"
    );
}

#[test]
fn pdf_double_quote_operator_shows_text_on_the_next_line() {
    let content = b"BT /F1 12 Tf 1 0 0 1 72 720 Tm 14 TL (Judul) Tj 0 0 (Baris kedua) \" ET";
    let text = extract(&pdf_with_content(content), None, None, &Options::default()).unwrap();
    let lines: Vec<&str> = text.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
    assert_eq!(lines, ["Judul", "Baris kedua"], "{text:?}");
}

#[test]
fn pdf_double_quote_character_inside_a_string_is_not_an_operator() {
    let content = b"BT /F1 12 Tf 1 0 0 1 72 720 Tm (a \"quote\" and a tick-mark day) Tj ET";
    let text = extract(&pdf_with_content(content), None, None, &Options::default()).unwrap();
    assert_eq!(text.trim(), "a \"quote\" and a tick-mark day");
}

fn lines(text: &str) -> Vec<&str> {
    text.lines().map(str::trim).filter(|l| !l.is_empty()).collect()
}

#[test]
fn pdf_next_line_show_operators_inside_a_form_xobject_keep_every_line() {
    let page = b"q /X1 Do Q";
    let form =
        b"BT /F1 12 Tf 1 0 0 1 72 720 Tm (Judul form) Tj 20 TL (Baris dengan tick) ' 0 0 (Baris dengan kutip) \" ET";
    let text = extract(&pdf_with_forms(page, &[("", form)]), None, None, &Options::default()).unwrap();
    assert_eq!(lines(&text), ["Judul form", "Baris dengan tick", "Baris dengan kutip"], "{text:?}");
}

#[test]
fn pdf_quote_operators_in_nested_form_xobjects_are_expanded() {
    let page = b"/X1 Do";
    let outer = b"BT /F1 12 Tf 1 0 0 1 72 720 Tm 14 TL (Luar) Tj (Luar dua) ' ET /X2 Do";
    let inner = b"BT /F1 12 Tf 1 0 0 1 72 600 Tm 14 TL (Dalam) Tj (Dalam dua) ' ET";
    let bytes = pdf_with_forms(page, &[("/X2 7 0 R", outer), ("", inner)]);
    let text = extract(&bytes, None, None, &Options::default()).unwrap();
    assert_eq!(lines(&text), ["Luar", "Luar dua", "Dalam", "Dalam dua"], "{text:?}");
}

#[test]
fn pdf_form_xobject_cycles_terminate() {
    // /X1 draws /X2, which draws /X1 again, and /X1 also draws itself.
    let page = b"/X1 Do";
    let first = b"BT /F1 12 Tf 1 0 0 1 72 720 Tm 14 TL (Satu) Tj (Satu dua) ' ET /X2 Do /X1 Do";
    let second = b"BT /F1 12 Tf 1 0 0 1 72 600 Tm 14 TL (Dua) Tj (Dua dua) ' ET /X1 Do";
    let bytes = pdf_with_forms(page, &[("/X1 6 0 R /X2 7 0 R", first), ("/X1 6 0 R /X2 7 0 R", second)]);
    let text = extract(&bytes, None, None, &Options::default()).unwrap();
    assert_eq!(lines(&text), ["Satu", "Satu dua", "Dua", "Dua dua"], "{text:?}");
}

#[test]
fn pdf_form_xobject_chains_past_the_depth_limit_terminate() {
    // 200 forms, each drawing the next: the extractor would recurse 200 deep
    // (a hostile chain would be far longer). The first forms still extract.
    let contents: Vec<Vec<u8>> = (1..=200)
        .map(|i| {
            format!("BT /F1 12 Tf 1 0 0 1 72 720 Tm 14 TL (Form {i}) Tj (Form {i} dua) ' ET /X{} Do", i + 1)
                .into_bytes()
        })
        .collect();
    let xobjects: Vec<String> = (1..=200).map(|i| format!("/X{} {} 0 R", i + 1, 6 + i)).collect();
    let forms: Vec<(&str, &[u8])> = xobjects.iter().zip(&contents).map(|(x, c)| (x.as_str(), c.as_slice())).collect();
    let text = extract(&pdf_with_forms(b"/X1 Do", &forms), None, None, &Options::default()).unwrap();
    let shown = lines(&text);
    assert_eq!(&shown[..4], ["Form 1", "Form 1 dua", "Form 2", "Form 2 dua"], "{text:?}");
    assert!(!shown.contains(&"Form 200"), "{text:?}");
}

/// `levels` forms, each drawing the next `fan_out` times, the last one showing "Daun".
/// Every level also shows its own number, so what survives is visible in the text.
fn pdf_with_form_tree(levels: usize, fan_out: usize) -> Vec<u8> {
    let contents: Vec<Vec<u8>> = (1..=levels)
        .map(|i| {
            let show = format!("BT /F1 12 Tf 1 0 0 1 72 720 Tm (Tingkat {i}) Tj ET ");
            if i < levels { format!("{show}{}", format!("/X{} Do ", i + 1).repeat(fan_out)) } else { show }.into_bytes()
        })
        .collect();
    let xobjects: Vec<String> =
        (1..=levels).map(|i| if i < levels { format!("/X{} {} 0 R", i + 1, 6 + i) } else { String::new() }).collect();
    let forms: Vec<(&str, &[u8])> = xobjects.iter().zip(&contents).map(|(x, c)| (x.as_str(), c.as_slice())).collect();
    pdf_with_forms(b"/X1 Do", &forms)
}

#[test]
fn pdf_form_xobject_dag_with_exponential_fan_out_finishes_quickly() {
    // 15 levels (within the depth limit), each drawing the next 5 times: 5^14
    // (6 billion) runs of the last form without a limit, hours of CPU.
    let bytes = pdf_with_form_tree(15, 5);
    let started = std::time::Instant::now();
    let text = extract(&bytes, None, None, &Options::default()).unwrap();
    assert!(started.elapsed() < std::time::Duration::from_secs(20), "took {:?}", started.elapsed());
    // Past the work budget every form runs once, where it is first drawn.
    let expected: String = (1..=15).map(|i| format!("Tingkat {i}")).collect();
    assert_eq!(lines(&text), [expected], "{text:?}");
}

#[test]
fn pdf_form_xobject_repeats_within_the_work_budget_all_show() {
    // A small form drawn 3 times on one page, and by two forms: ordinary
    // documents do this and every drawing still shows its text.
    let page = b"/X1 Do /X1 Do";
    let first = b"BT /F1 12 Tf 1 0 0 1 72 720 Tm (Kop) Tj ET /X2 Do /X2 Do";
    let second = b"BT /F1 12 Tf 1 0 0 1 72 600 Tm (Logo) Tj ET";
    let bytes = pdf_with_forms(page, &[("/X2 7 0 R", first), ("", second)]);
    let text = extract(&bytes, None, None, &Options::default()).unwrap();
    // Each "Kop" form shows its logo twice (same spot, so the text joins).
    assert_eq!(lines(&text), ["Kop", "LogoLogo", "Kop", "LogoLogo"], "{text:?}");
}

#[test]
fn pdf_form_xobject_without_quote_operators_extracts_as_before() {
    let page = b"/X1 Do";
    let form = b"BT /F1 12 Tf 1 0 0 1 72 720 Tm (Hanya Tj) Tj ET";
    let text = extract(&pdf_with_forms(page, &[("", form)]), None, None, &Options::default()).unwrap();
    assert_eq!(lines(&text), ["Hanya Tj"], "{text:?}");
}

#[test]
fn pdf_page_markers_number_every_page() {
    let bytes = pdf_with_pages(&["Opening hours", "", "Delivery fees"]);
    let plain = extract(&bytes, None, None, &Options::default()).unwrap();
    assert!(!plain.contains(graphrt_doc::PAGE_MARKER_START), "markers are off by default: {plain:?}");
    let marked = extract(&bytes, None, None, &Options::default().with_page_markers(true)).unwrap();
    let first = marked.find(&graphrt_doc::page_marker(1)).expect("page 1 marker");
    let third = marked.find(&graphrt_doc::page_marker(3)).expect("page 3 marker, counted past the empty page");
    assert!(first < marked.find("Opening hours").unwrap());
    assert!(third < marked.find("Delivery fees").unwrap());
    assert!(!marked.contains(&graphrt_doc::page_marker(2)), "a page without text has no marker: {marked:?}");
    let stripped: String = marked
        .split(graphrt_doc::PAGE_MARKER_START)
        .map(|part| part.split_once(graphrt_doc::PAGE_MARKER_END).map_or(part, |(_, rest)| rest))
        .collect();
    assert_eq!(stripped, plain, "without its markers the text is unchanged");
}

#[test]
fn pdf_page_limit_and_garbage() {
    let opts = Options { max_pages: 0, ..Options::default() };
    let err = extract(&pdf("x"), Some("application/pdf"), None, &opts).unwrap_err();
    assert!(matches!(err, DocError::LimitExceeded(_)), "{err:?}");
    let err = extract(b"%PDF-1.4\ngarbage that is not a pdf", None, None, &Options::default()).unwrap_err();
    assert_eq!(err.kind(), "malformed_document", "{err:?}");
}

#[test]
fn email_headers_and_body() {
    let eml = "From: Ann <ann@example.com>\r\nTo: bob@example.com\r\nSubject: Lunch?\r\n\
               Date: Tue, 1 Jul 2025 10:00:00 +0000\r\nContent-Type: text/plain\r\n\r\nNoon at the cafe.\r\n";
    let text = extract(eml.as_bytes(), None, Some("m.eml"), &Options::default()).unwrap();
    assert!(
        text.starts_with(
            "From: Ann <ann@example.com>\nTo: bob@example.com\nDate: 2025-07-01T10:00:00Z\nSubject: Lunch?"
        ),
        "{text}"
    );
    assert!(text.ends_with("\n\nNoon at the cafe."), "{text}");
}

#[test]
fn html_and_plain_formats() {
    let html = "<html><body><script>x()</script><p>Hi &lt;there&gt;</p></body></html>";
    assert_eq!(extract(html.as_bytes(), Some("text/html"), None, &Options::default()).unwrap(), "Hi <there>");
    assert_eq!(extract(b"{\"a\":1}\n", None, Some("a.json"), &Options::default()).unwrap(), "{\"a\":1}");
    let srt = "1\n00:00:01,000 --> 00:00:02,000\nHello\n";
    assert_eq!(extract(srt.as_bytes(), None, Some("s.srt"), &Options::default()).unwrap(), "Hello");
}

#[test]
fn zip_bomb_is_rejected() {
    let zeros = "0".repeat(4 * 1024 * 1024);
    let mut w = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let opts = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
    w.start_file("word/document.xml", opts).unwrap();
    w.write_all(zeros.as_bytes()).unwrap();
    let bytes = w.finish().unwrap().into_inner();
    assert!(bytes.len() < 100 * 1024, "fixture should compress well");
    let opts = Options { max_decompressed_bytes: 1024 * 1024, ..Options::default() };
    let err = extract(&bytes, None, Some("bomb.docx"), &opts).unwrap_err();
    assert!(matches!(err, DocError::LimitExceeded(_)), "{err:?}");
}

#[test]
fn too_many_zip_entries() {
    let names: Vec<String> = (0..20).map(|i| format!("f{i}.txt")).collect();
    let entries: Vec<(&str, &str)> = names.iter().map(|n| (n.as_str(), "x")).collect();
    let bytes = zip_of(&entries);
    let opts = Options { max_zip_entries: 10, ..Options::default() };
    let err = extract(&bytes, None, Some("a.docx"), &opts).unwrap_err();
    assert!(matches!(err, DocError::LimitExceeded(_)), "{err:?}");
}

#[test]
fn malformed_zip_formats_do_not_panic() {
    for name in ["a.docx", "a.pptx", "a.xlsx", "a.epub"] {
        let err = extract(b"PK\x03\x04 broken", None, Some(name), &Options::default()).unwrap_err();
        assert_eq!(err.kind(), "malformed_document", "{name}: {err:?}");
    }
    let err = extract(&zip_of(&[("x.txt", "hi")]), None, None, &Options::default()).unwrap_err();
    assert_eq!(err.kind(), "unsupported_format");
}

#[test]
fn output_is_truncated_to_limit() {
    let opts = Options::default().with_max_output_chars(5);
    let out = extract_detailed(b"hello world", None, Some("a.txt"), &opts).unwrap();
    assert_eq!(out.text, "hello");
    assert!(out.truncated);
}
