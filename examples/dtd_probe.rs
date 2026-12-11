//! Empirical probe: how libxml2 handles the BLFS entity machinery.
//!
//! Usage: cargo run --example dtd_probe -- <file.xml> [flag-name ...]
//!
//! Prints, per flag combination: parse result, count of remaining
//! `&name;` references in the serialized document, the resolved values of a
//! few probe entities, and the DTD entity table summary.

use std::ffi::CString;
use std::os::raw::c_char;

use libxml::bindings;
use libxml::parser::{Parser, ParserOptions};
use libxml::tree::document::{Document, SaveOptions};

fn cstr(s: &str) -> CString {
    CString::new(s).expect("no NUL in path")
}

fn flag_value(name: &str) -> i32 {
    match name {
        "recover" => bindings::xmlParserOption_XML_PARSE_RECOVER as i32,
        "noent" => bindings::xmlParserOption_XML_PARSE_NOENT as i32,
        "dtdload" => bindings::xmlParserOption_XML_PARSE_DTDLOAD as i32,
        "dtdattr" => bindings::xmlParserOption_XML_PARSE_DTDATTR as i32,
        "noerror" => bindings::xmlParserOption_XML_PARSE_NOERROR as i32,
        "nowarning" => bindings::xmlParserOption_XML_PARSE_NOWARNING as i32,
        "nonet" => bindings::xmlParserOption_XML_PARSE_NONET as i32,
        "huge" => bindings::xmlParserOption_XML_PARSE_HUGE as i32,
        "noblanks" => bindings::xmlParserOption_XML_PARSE_NOBLANKS as i32,
        "no_xxe" => bindings::xmlParserOption_XML_PARSE_NO_XXE as i32,
        other => panic!("unknown flag {other}"),
    }
}

fn main() {
    libxml::init_parser();
    let args: Vec<String> = std::env::args().skip(1).collect();
    let path = args
        .first()
        .expect("usage: dtd_probe <file.xml> [flags...]")
        .clone();
    let flags: i32 = args[1..].iter().map(|f| flag_value(f)).sum();
    println!("file: {path}");
    println!("flags: {flags:#x} ({:?})", &args[1..]);

    // Parse via raw xmlReadFile so the document URL is the file path (needed
    // for relative SYSTEM entity resolution).
    let doc_ptr = unsafe {
        let p = cstr(path.as_str());
        bindings::xmlReadFile(p.as_ptr(), std::ptr::null(), flags)
    };
    if doc_ptr.is_null() {
        println!("PARSE FAILED (null doc)");
        return;
    }
    let doc = unsafe { Document::from_raw_ptr(doc_ptr) };

    // Serialize without formatting; count leftover entity references.
    let save = SaveOptions {
        format: false,
        no_declaration: std::env::var("PROBE_NODECL")
            .map(|v| v == "1")
            .unwrap_or(false),
        no_empty_tags: false,
        no_xhtml: false,
        xhtml: false,
        as_xml: false,
        as_html: false,
        non_significant_whitespace: false,
    };
    let out = doc.to_string_with_options(save);
    if let Ok(p) = std::env::var("PROBE_OUT") {
        let _ = std::fs::write(&p, &out);
    }
    let leftover = count_entity_refs(&out);
    println!(
        "serialized bytes: {} — leftover &name; refs: {leftover}",
        out.len()
    );
    if leftover > 0 {
        let mut seen: Vec<String> = Vec::new();
        for m in entity_ref_names(&out) {
            if !seen.contains(&m) {
                seen.push(m);
            }
            if seen.len() >= 20 {
                break;
            }
        }
        println!("unresolved names (up to 20): {seen:?}");
    }

    // DTD entity table: probe well-known names through xmlGetDtdEntity.
    for name in [
        "icu-version",
        "yaml-version",
        "lfs-version",
        "blfs-version",
        "downloads-root",
        "build-wheel",
    ] {
        let val = unsafe {
            let cn = cstr(name);
            let e = bindings::xmlGetDtdEntity(doc.doc_ptr(), cn.as_ptr() as *const _);
            if e.is_null() {
                "<none>".to_string()
            } else {
                let content = (*e).content;
                if content.is_null() {
                    "<null-content>".to_string()
                } else {
                    let s = std::ffi::CStr::from_ptr(content as *const i8)
                        .to_string_lossy()
                        .into_owned();
                    // truncate long values
                    if s.len() > 120 {
                        format!("{}…", &s[..120])
                    } else {
                        s
                    }
                }
            }
        };
        println!("  entity {name}: {val}");
    }

    // Cross-check with the safe wrapper parser (default options).
    let parser = Parser::default();
    match parser.parse_file(path.as_str()) {
        Ok(d2) => {
            let out2 = d2.to_string_with_options(save);
            println!(
                "safe-wrapper default options: leftover refs: {}",
                count_entity_refs(&out2)
            );
        }
        Err(e) => println!("safe-wrapper parse error: {e:?}"),
    }
    let _ = ParserOptions::default();
}

fn count_entity_refs(s: &str) -> usize {
    entity_ref_names(s).count()
}

fn entity_ref_names(s: &str) -> impl Iterator<Item = String> + '_ {
    // &name; — conservative scan
    let mut out = Vec::new();
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'&'
            && let Some(semi) = bytes[i..].iter().position(|&b| b == b';')
            && semi >= 2
            && bytes[i + 1..i + semi]
                .iter()
                .all(|&b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-' || b == b'.')
        {
            out.push(s[i + 1..i + semi].to_string());
            i += semi + 1;
            continue;
        }
        i += 1;
    }
    out.into_iter()
}

// silence unused warnings for helpers kept for later experiments
#[allow(dead_code)]
fn _unused(_c: *const c_char) {}
