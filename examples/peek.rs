use quick_xml::Reader;
use quick_xml::events::Event;
use std::fs;

fn main() {
    let path = std::env::args().nth(1).expect("usage: peek <file.xml>");
    let data = fs::read_to_string(&path).unwrap();
    let mut reader = Reader::from_reader(data.as_bytes());
    let mut buf = Vec::new();
    let mut count = 0u64;
    let mut interesting: Vec<String> = Vec::new();
    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(e)) => {
                count += 1;
                let name = e.local_name().as_ref().to_string();
                if matches!(name.as_str(), "sect1" | "para" | "xref" | "title") {
                    let mut attrs = Vec::new();
                    for a in e.attributes().filter_map(|a| a.ok()) {
                        attrs.push(format!("{}={}", a.key.as_ref(), a.value.as_ref()));
                    }
                    interesting.push(format!("START <{}> [{}]", name, attrs.join(" ")));
                }
            }
            Ok(Event::Text(e)) => {
                let s = e.into_inner().trim().to_string();
                if s.contains("-version;") {
                    interesting.push(format!("TEXT {}", s));
                }
            }
            Ok(Event::Eof) => break,
            _ => {}
        }
        buf.clear();
    }
    println!("total start tags: {}", count);
    for line in interesting.iter().take(40) {
        println!("{}", line);
    }
}
