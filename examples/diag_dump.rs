//! Dump every libxml2 diagnostic for one file (debugging aid).
//! Usage: cargo run --example diag_dump -- <file.xml> [flags...]

use std::ffi::CString;

use libxml::bindings;
use libxml::parser::{Parser, ParserOptions};

fn main() {
    libxml::init_parser();
    let args: Vec<String> = std::env::args().skip(1).collect();
    let path = args.first().expect("usage: diag_dump <file.xml>").clone();

    // Capture via the structured error handler.
    static CAPTURED: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());
    unsafe extern "C" fn capture(_ud: *mut std::os::raw::c_void, err: *const bindings::xmlError) {
        if err.is_null() {
            return;
        }
        let e = unsafe { &*err };
        let msg = if e.message.is_null() {
            String::new()
        } else {
            unsafe { std::ffi::CStr::from_ptr(e.message) }
                .to_string_lossy()
                .into_owned()
        };
        let s1 = if e.str1.is_null() {
            String::new()
        } else {
            unsafe { std::ffi::CStr::from_ptr(e.str1) }
                .to_string_lossy()
                .into_owned()
        };
        if let Ok(mut v) = CAPTURED.lock() {
            v.push(format!(
                "domain={} code={} level={} msg={} str1={}",
                e.domain, e.code, e.level, msg, s1
            ));
        }
    }
    unsafe { bindings::xmlSetStructuredErrorFunc(std::ptr::null_mut(), Some(capture)) };

    let flags = bindings::xmlParserOption_XML_PARSE_NOENT as i32
        | bindings::xmlParserOption_XML_PARSE_RECOVER as i32
        | bindings::xmlParserOption_XML_PARSE_NONET as i32;
    let doc_ptr = unsafe {
        let c = CString::new(path.as_str()).unwrap();
        bindings::xmlReadFile(c.as_ptr(), std::ptr::null(), flags)
    };
    println!("doc null: {}", doc_ptr.is_null());
    let captured = CAPTURED.lock().unwrap().clone();
    println!("diagnostics: {}", captured.len());
    for d in &captured {
        println!("  {d}");
    }

    // Cross-check with the safe wrapper (default options) diagnostics.
    let parser = Parser::default();
    let opts = ParserOptions::default();
    let _ = opts;
    match parser.parse_file_with_options(&path, opts) {
        Ok(_) => println!("safe wrapper: parse ok"),
        Err(e) => println!("safe wrapper error: {e:?}"),
    }
}
