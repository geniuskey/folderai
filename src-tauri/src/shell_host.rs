//! Runs shell extensions in a process of their own. They are code from other
//! programs, and some of them crash. Here, that can neither close the window
//! nor interrupt a copy. The helper is this same program, started with `FLAG`.
//! It reads a request per line, and ends when the app does.

use folderai_core::shell_menu::{self, Target};
use folderai_core::{lock, Code, Error, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{channel, Sender};
use std::sync::{Arc, Mutex};

pub const FLAG: &str = "--shell-host";

#[derive(Serialize, Deserialize)]
pub struct At {
    pub x: i32,
    pub y: i32,
    pub extended: bool,
}

#[derive(Serialize, Deserialize)]
struct Request {
    id: u64,
    window: isize,
    target: Target,
    /// Where to show the menu. Without it, the Properties window opens.
    menu: Option<At>,
}

/// What the page gets, either way. Only the helper looks inside.
type Answer = std::result::Result<Value, Value>;

#[derive(Serialize, Deserialize)]
struct Reply {
    id: u64,
    answer: Answer,
}

fn json(value: impl Serialize) -> Value {
    serde_json::to_value(value).unwrap_or_default()
}

/// The helper's side.
pub fn serve() {
    for line in std::io::stdin().lines() {
        let Some(request) = line.ok().and_then(|l| serde_json::from_str::<Request>(&l).ok()) else { return };
        // A new request closes the menu of an earlier one, so none may wait.
        std::thread::spawn(move || {
            let Request { id, window, target, menu } = request;
            let answer = match menu {
                Some(At { x, y, extended }) => shell_menu::show(window, target, x, y, extended).map(json),
                None => shell_menu::properties(window, &target).map(json),
            };
            // Extensions may print something too, so this starts a new line.
            let reply = json(Reply { id, answer: answer.map_err(json) });
            let _ = writeln!(std::io::stdout().lock(), "\n{reply}");
        });
    }
}

/// Requests that wait for an answer. `None` once the helper has ended.
type Waiting = Arc<Mutex<Option<HashMap<u64, Sender<Answer>>>>>;

struct Helper {
    process: Child,
    input: ChildStdin,
    waiting: Waiting,
}

impl Helper {
    fn start() -> Result<Self> {
        let mut process = Command::new(std::env::current_exe()?)
            .arg(FLAG)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        let (Some(input), Some(output)) = (process.stdin.take(), process.stdout.take()) else {
            return Err(Code::OpenFailed.into());
        };
        let waiting: Waiting = Arc::new(Mutex::new(Some(HashMap::new())));
        let answered = Arc::clone(&waiting);
        std::thread::spawn(move || {
            for line in BufReader::new(output).split(b'\n') {
                let Ok(line) = line else { break };
                let Ok(Reply { id, answer }) = serde_json::from_slice(&line) else { continue };
                if let Some(waiting) = lock(&answered).as_mut().and_then(|w| w.remove(&id)) {
                    let _ = waiting.send(answer);
                }
            }
            // Dropping the senders wakes up everyone who still waits.
            lock(&answered).take();
        });
        Ok(Self { process, input, waiting })
    }

    /// Returns false if the helper has ended.
    fn send(&mut self, request: &Request, answer: Sender<Answer>) -> bool {
        match &mut *lock(&self.waiting) {
            Some(waiting) => waiting.insert(request.id, answer),
            None => return false,
        };
        // Only the program in front can let another one take the focus.
        shell_menu::allow_focus(self.process.id());
        writeln!(self.input, "{}", json(request)).is_ok()
    }
}

#[derive(Default)]
pub struct ShellHost(Mutex<Option<Helper>>);

impl ShellHost {
    /// Waits until the menu closes, or the Properties window is on its way.
    pub fn ask(&self, id: u64, window: isize, target: Target, menu: Option<At>) -> Answer {
        let request = Request { id, window, target, menu };
        let answer = {
            let mut helper = lock(&self.0);
            let mut send = || -> Result<_> {
                let (sender, answer) = channel();
                if helper.as_mut().is_some_and(|h| h.send(&request, sender.clone())) {
                    return Ok(answer);
                }
                let sent = helper.insert(Helper::start()?).send(&request, sender);
                if sent { Ok(answer) } else { Err(Code::ExtensionStopped.into()) }
            };
            send().map_err(json)?
        };
        answer.recv().unwrap_or_else(|_| Err(json(Error::from(Code::ExtensionStopped))))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn requests_and_replies_survive_the_trip() {
        let path = if cfg!(windows) { r"C:\한글 📁\a" } else { "/한글 📁/a" };
        for sent in [json!({ "items": [path] }), json!({ "background": path }), json!("computer")] {
            let target: Target = serde_json::from_value(sent.clone()).unwrap();
            let request = Request { id: 7, window: -1, target, menu: Some(At { x: -5, y: 9, extended: true }) };
            assert_eq!(json(&request)["target"], sent);
            let line = json(&request).to_string();
            assert!(!line.contains('\n'));
            let back: Request = serde_json::from_str(&line).unwrap();
            assert_eq!(json(back), json(request));
        }
        for answer in [Ok(json("done")), Ok(Value::Null), Err(json(Error::from(Code::NotFound)))] {
            let line = json(Reply { id: 1, answer: answer.clone() }).to_string();
            assert_eq!(serde_json::from_str::<Reply>(&line).unwrap().answer, answer);
        }
    }
}
