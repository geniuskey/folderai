//! Runs the assistant with a real local model on a real folder, and prints
//! what it suggests. Changes nothing.
//! Usage: cargo run --release -p folderai-core --example assistant -- <endpoint> <model> <folder> <request>
//! `VISION_MODEL` names another model for pictures. `IMAGES=0` keeps them unseen.
//! `CONTENTS=1` lets it read parts of file contents.

use folderai_core::agent::{self, Op, Request};
use folderai_core::listing::Shown;
use folderai_core::progress::Progress;
use folderai_core::settings::AiSettings;
use std::path::Path;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [endpoint, model, folder, words @ ..] = args.as_slice() else {
        eprintln!("usage: assistant <endpoint> <model> <folder> <request>");
        std::process::exit(2);
    };
    let settings = AiSettings {
        enabled: true,
        endpoint: endpoint.clone(),
        model: model.clone(),
        send_images: std::env::var("IMAGES").as_deref() != Ok("0"),
        send_contents: std::env::var("CONTENTS").as_deref() == Ok("1"),
        vision_model: std::env::var("VISION_MODEL").unwrap_or_default(),
        ..AiSettings::default()
    };
    let text = words.join(" ");
    let now_ms = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_millis() as i64;
    let request = Request {
        settings: &settings,
        root: Path::new(folder),
        scope: &[],
        text: &text,
        history: &[],
        summary: "",
        shown: Shown { hidden: false, system: false },
        korean: true,
        now_ms,
        trend: None,
        semantic: None,
        memos: None,
        gate: None,
    };
    let started = Instant::now();
    let reply = agent::ask(&request, &Progress::default()).unwrap_or_else(|e| panic!("{e}"));
    println!("time: {:.1}s", started.elapsed().as_secs_f32());
    for event in &reply.trail {
        println!("{event:?}");
    }
    println!("say: {}", reply.text);
    for step in &reply.plan {
        println!("plan: [{}] {}", if step.done { "x" } else { " " }, step.step);
    }
    for failure in &reply.rejected {
        println!("rejected: {} {:?}", failure.path, failure.error.code);
    }
    for step in reply.draft.iter().flat_map(|d| &d.steps) {
        let to = if step.folder.is_empty() { step.name.clone() } else { format!("{}/{}", step.folder, step.name) };
        match step.op {
            Op::Create => println!("+ {to}"),
            Op::Move => println!("{} > {to}", step.from),
            Op::Trash => println!("- {}", step.from),
            Op::Write => println!("= {to}"),
        }
    }
    println!("next: {:?}", reply.next);
}
