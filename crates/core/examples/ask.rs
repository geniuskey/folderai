//! Checks a real local model against a real folder.
//! Usage: cargo run --release -p folderai-core --example ask -- <endpoint> <model> <folder> <question>...

use folderai_core::ai::{self, Part, Request};
use folderai_core::scan::{Scan, ROOT};
use folderai_core::settings::AiSettings;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [endpoint, model, folder, questions @ ..] = args.as_slice() else {
        eprintln!("usage: ask <endpoint> <model> <folder> <question>...");
        std::process::exit(2);
    };
    let settings = AiSettings { enabled: true, endpoint: endpoint.clone(), model: model.clone(), ..AiSettings::default() };
    let scan = Scan::create(1, folder.into()).expect("folder");
    scan.run(&|_| {});
    let now_ms = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_millis() as i64;
    for question in questions {
        println!("\nQ: {question}");
        let started = Instant::now();
        let request = Request { settings: &settings, question, korean: true, now_ms };
        match ai::ask(&scan, ROOT, &request) {
            Err(e) => println!("ERROR {e}"),
            Ok(a) => {
                println!("time: {:.1}s, candidates: {}", started.elapsed().as_secs_f32(), a.candidates.len());
                match &a.text {
                    None => println!("text: (withheld)"),
                    Some(parts) => {
                        let name = |id| a.candidates.iter().find(|c| c.item.view.id == id).map(|c| &c.relative);
                        let text: String = parts
                            .iter()
                            .map(|p| match p {
                                Part::Text { text } => text.clone(),
                                Part::Item { id } => format!("<{}>", name(*id).expect("unverified link")),
                            })
                            .collect();
                        println!("text: {text}");
                    }
                }
                for p in &a.picks {
                    assert!(p.item.path.0.exists(), "a pick does not exist on disk");
                    println!("- {} {} ({:?})", p.relative, ai::format_bytes(p.item.view.size), p.reason);
                }
                println!("picked: {}, rejected: {}", ai::format_bytes(a.picked_bytes), a.rejected);
            }
        }
    }
}
