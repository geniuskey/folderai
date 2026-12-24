//! FolderAI as a Model Context Protocol server, for agents outside the app
//! such as Claude Code. `folderai.exe --mcp` speaks JSON-RPC 2.0 over stdio
//! and hands each tool call to the running app, which answers from its live
//! index and caches. Here is what both ends share: the protocol, the tools,
//! how their arguments are checked, and which paths an agent may reach.

use crate::autostart::Autostart;
use crate::index::Exclude;
use crate::nlsearch::Day;
use crate::paths;
use crate::query::Query;
use crate::search::Options;
use crate::settings::Settings;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::path::{Component, Path, PathBuf};
use std::time::Duration;

/// The newest revision spoken. A client that asks for an older one listed
/// here gets that one, as nothing used here differs between them.
pub const PROTOCOL: &str = "2025-11-25";
const PROTOCOLS: [&str; 4] = [PROTOCOL, "2025-06-18", "2025-03-26", "2024-11-05"];

const PARSE_ERROR: i64 = -32700;
const INVALID_REQUEST: i64 = -32600;
const METHOD_NOT_FOUND: i64 = -32601;
const INVALID_PARAMS: i64 = -32602;

/// Items that one change may name.
const MAX_PATHS: usize = 100;
const MAX_PATH: usize = 32_767;
const MAX_QUERY: usize = 1000;
const MAX_NAME: usize = 255;
/// Characters of an argument kept in the activity the user sees.
const MAX_BRIEF: usize = 160;

const INSTRUCTIONS: &str = "Finds, measures and describes files on this Windows PC through the running FolderAI app, \
from its live index of the fixed local drives. Paths are full Windows paths such as C:\\Users\\me\\Documents. Drives and \
folders that the user left out of FolderAI's index are refused. File contents are only shared if the user allows it in \
FolderAI's settings. Lists are short: pass nextCursor back as cursor for more. Changes, when the user allows them, never \
replace anything, show in the app and can be undone there with Ctrl+Z. They never make a file a program, script or \
shortcut, put anything where it runs at sign-in, or move folders that hold FolderAI's own data.";

/// What the stdio end asks the app over the pipe, one JSON line each.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Ask {
    /// The names of the tools that the settings offer now.
    Tools,
    Call { name: String, arguments: Value },
}

/// A tool's result, or what went wrong, in words for the agent.
pub type Answer = std::result::Result<Value, String>;

#[derive(Clone, Copy)]
enum Type {
    Text(usize),
    /// A whole number in a range, and the one taken when it is left out.
    Number(u64, u64, u64),
    Flag,
    Paths,
    Choice(&'static [&'static str]),
    /// Where a list goes on, as an earlier answer gave it.
    Cursor,
}

struct Arg {
    name: &'static str,
    kind: Type,
    required: bool,
    about: &'static str,
}

const fn arg(name: &'static str, kind: Type, required: bool, about: &'static str) -> Arg {
    Arg { name, kind, required, about }
}

const CURSOR: Arg = arg("cursor", Type::Cursor, false, "nextCursor from an earlier answer, to go on with the list.");

pub struct Tool {
    pub name: &'static str,
    title: &'static str,
    about: &'static str,
    /// Changes files or tags, so only offered when the user allows it.
    pub changes: bool,
    args: &'static [Arg],
}

pub const TOOLS: &[Tool] = &[
    Tool {
        name: "search",
        title: "Search files by name",
        about: "Finds files and folders by name with FolderAI's live index, in its Everything-style syntax: words must all \
                be in the name; \"a phrase\"; *.pdf and ? wildcards; a|b either; !a not; ext:pdf;jpg; size:>100mb; \
                dm:today, dm:lastweek, dm:2024; path:word; file: or folder:; tag:name; memo:text (in the user's note on it); recent:; about:subject (by meaning, \
                if that is on); git:changed; content:word (in the text of text, PDF, Office, HWP and HWPX files, only if the user lets agents read contents). Returns path, size, modified time and kind.",
        changes: false,
        args: &[
            arg("query", Type::Text(MAX_QUERY), true, "Search terms in FolderAI's syntax."),
            arg("scope", Type::Text(MAX_PATH), false, "Folder to search in. Every indexed fixed drive when left out."),
            arg("sort", Type::Choice(&["name", "modified", "size"]), false, "name (A to Z), modified (newest first) or size (largest first). name when left out."),
            arg("limit", Type::Number(1, 200, 50), false, "Items to return."),
            CURSOR,
        ],
    },
    Tool {
        name: "search_by_meaning",
        title: "Search documents by meaning",
        about: "Finds documents by what they are about, closest first, with FolderAI's search by meaning. Only works if the \
                user turned it on; it covers the folders they picked for it. Returns path, score, and the passage that \
                matched only if the user lets agents read contents.",
        changes: false,
        args: &[
            arg("query", Type::Text(MAX_QUERY), true, "What the documents are about, in any language."),
            arg("scope", Type::Text(MAX_PATH), false, "Folder to search in. Every folder searched by meaning when left out."),
            arg("limit", Type::Number(1, 50, 20), false, "Documents to return."),
        ],
    },
    Tool {
        name: "folder_size",
        title: "Measure a folder",
        about: "Total size and file count of a folder and its largest items, largest first. Uses FolderAI's saved analysis \
                when there is one and reads the disk again; a large folder can take a while, so it waits at most \
                wait_seconds and says whether the totals are complete. Ask again later for complete totals.",
        changes: false,
        args: &[
            arg("path", Type::Text(MAX_PATH), true, "Full path of the folder, or a drive such as D:\\."),
            arg("limit", Type::Number(1, 100, 20), false, "Largest items to return."),
            arg("wait_seconds", Type::Number(1, 120, 20), false, "How long to wait for the analysis."),
        ],
    },
    Tool {
        name: "list_folder",
        title: "List a folder",
        about: "What is directly in a folder, folders first, by name: path, size, modified time and kind. Hidden items follow \
                the user's settings.",
        changes: false,
        args: &[
            arg("path", Type::Text(MAX_PATH), true, "Full path of the folder."),
            arg("limit", Type::Number(1, 200, 100), false, "Items to return."),
            CURSOR,
        ],
    },
    Tool {
        name: "file_info",
        title: "Describe a file or folder",
        about: "Size, times, attributes, tags, and where a link or shortcut leads. With contents, also the start of a text \
                file, if the user lets agents read contents.",
        changes: false,
        args: &[
            arg("path", Type::Text(MAX_PATH), true, "Full path of the file or folder."),
            arg("contents", Type::Flag, false, "Also return the start of a text file."),
            arg("max_chars", Type::Number(1, 20_000, 4000), false, "Characters of the text to return at most."),
        ],
    },
    Tool {
        name: "tags",
        title: "List tags",
        about: "Without tag, every tag the user made and how many items have it. With tag, the items that have it.",
        changes: false,
        args: &[
            arg("tag", Type::Text(MAX_NAME), false, "Name of a tag, to list its items."),
            arg("limit", Type::Number(1, 200, 100), false, "Items to return."),
            CURSOR,
        ],
    },
    Tool {
        name: "recent_items",
        title: "Recently opened items",
        about: "Files and folders opened lately in Windows and in FolderAI, opened last first.",
        changes: false,
        args: &[arg("limit", Type::Number(1, 200, 50), false, "Items to return."), CURSOR],
    },
    Tool {
        name: "size_changes",
        title: "What grew",
        about: "How folders changed in size over the last days, from FolderAI's daily size records, biggest change first. \
                Without folder, for each indexed drive.",
        changes: false,
        args: &[
            arg("folder", Type::Text(MAX_PATH), false, "Full path of a folder or drive."),
            arg("days", Type::Number(1, 730, 7), false, "Days to look back."),
            arg("limit", Type::Number(1, 100, 20), false, "Folders to return for each."),
        ],
    },
    Tool {
        name: "diagnose_drive",
        title: "Diagnose a drive",
        about: "What fills a drive, largest first: the Recycle Bin, temporary files, caches of development tools and \
                browsers, virtual disks, Windows files, with how safe each is to clear and the command that clears it. \
                Also the largest folders and what grew in the last week. Can take a while; it waits at most wait_seconds.",
        changes: false,
        args: &[
            arg("drive", Type::Text(MAX_PATH), true, "The drive, such as C:\\."),
            arg("wait_seconds", Type::Number(1, 120, 60), false, "How long to wait for the diagnosis."),
        ],
    },
    Tool {
        name: "move",
        title: "Move items",
        about: "Moves files and folders into a folder. Nothing is replaced: an item whose name is taken there stays where it \
                is. Folders whose items run at sign-in, such as Startup, are refused. Recorded in FolderAI's undo history.",
        changes: true,
        args: &[
            arg("paths", Type::Paths, true, "Full paths of the items to move."),
            arg("destination", Type::Text(MAX_PATH), true, "Full path of the folder to move them into."),
        ],
    },
    Tool {
        name: "rename",
        title: "Rename an item",
        about: "Gives a file or folder a new name in the same folder. Fails if the name is taken. A name that would make it \
                run a program or reach out when opened, such as .exe, .cmd, .js, .lnk, .url or desktop.ini, is refused unless \
                it had that extension already. Recorded in FolderAI's undo history.",
        changes: true,
        args: &[
            arg("path", Type::Text(MAX_PATH), true, "Full path of the item."),
            arg("new_name", Type::Text(MAX_NAME), true, "The new name, without a folder."),
        ],
    },
    Tool {
        name: "create_folder",
        title: "Create a folder",
        about: "Makes a new folder. If the name is taken, a number is added, as Explorer does. Recorded in FolderAI's undo \
                history.",
        changes: true,
        args: &[
            arg("parent", Type::Text(MAX_PATH), true, "Full path of the folder to make it in."),
            arg("name", Type::Text(MAX_NAME), true, "Name of the new folder."),
        ],
    },
    Tool {
        name: "add_tag",
        title: "Tag items",
        about: "Adds a FolderAI tag to files and folders. A tag that does not exist yet is made.",
        changes: true,
        args: &[
            arg("paths", Type::Paths, true, "Full paths of the items."),
            arg("tag", Type::Text(MAX_NAME), true, "Name of the tag."),
        ],
    },
    Tool {
        name: "remove_tag",
        title: "Untag items",
        about: "Takes a FolderAI tag off files and folders.",
        changes: true,
        args: &[
            arg("paths", Type::Paths, true, "Full paths of the items."),
            arg("tag", Type::Text(MAX_NAME), true, "Name of the tag."),
        ],
    },
    Tool {
        name: "recycle",
        title: "Move to the Recycle Bin",
        about: "Moves files and folders to the Recycle Bin, never deleting them for good. An item that cannot go there is \
                left alone. Recorded in FolderAI's undo history, which can put them back.",
        changes: true,
        args: &[arg("paths", Type::Paths, true, "Full paths of the items.")],
    },
];

impl Tool {
    fn find(name: &str) -> Option<&'static Tool> {
        TOOLS.iter().find(|t| t.name == name)
    }

    fn definition(&self) -> Value {
        let properties: Map<String, Value> = self.args.iter().map(|a| (a.name.to_owned(), a.schema())).collect();
        let required: Vec<&str> = self.args.iter().filter(|a| a.required).map(|a| a.name).collect();
        let mut annotations = json!({ "title": self.title, "readOnlyHint": !self.changes, "openWorldHint": false });
        if self.changes {
            annotations["destructiveHint"] = json!(self.name == "recycle");
        }
        json!({
            "name": self.name,
            "title": self.title,
            "description": self.about.split_whitespace().collect::<Vec<_>>().join(" "),
            "inputSchema": { "type": "object", "properties": properties, "required": required, "additionalProperties": false },
            "annotations": annotations,
        })
    }
}

impl Arg {
    fn schema(&self) -> Value {
        let mut schema = match self.kind {
            Type::Text(max) => json!({ "type": "string", "minLength": 1, "maxLength": max }),
            Type::Number(min, max, default) => json!({ "type": "integer", "minimum": min, "maximum": max, "default": default }),
            Type::Flag => json!({ "type": "boolean", "default": false }),
            Type::Paths => json!({ "type": "array", "items": { "type": "string" }, "minItems": 1, "maxItems": MAX_PATHS }),
            Type::Choice(choices) => json!({ "type": "string", "enum": choices }),
            Type::Cursor => json!({ "type": "string" }),
        };
        schema["description"] = json!(self.about);
        schema
    }

    /// Why `value` does not fit, if it does not.
    fn check(&self, value: &Value) -> std::result::Result<(), String> {
        let name = self.name;
        let fits = match (self.kind, value) {
            (Type::Text(max), Value::String(s)) => {
                if s.trim().is_empty() || s.contains('\0') {
                    return Err(format!("{name} must not be empty."));
                }
                s.chars().count() <= max
            }
            (Type::Number(min, max, _), Value::Number(n)) => n.as_u64().is_some_and(|n| (min..=max).contains(&n)),
            (Type::Flag, Value::Bool(_)) => true,
            (Type::Paths, Value::Array(items)) => {
                !items.is_empty()
                    && items.len() <= MAX_PATHS
                    && items.iter().all(|i| i.as_str().is_some_and(|s| !s.trim().is_empty() && s.len() <= MAX_PATH))
            }
            (Type::Choice(choices), Value::String(s)) => choices.contains(&s.as_str()),
            (Type::Cursor, Value::String(s)) => s.parse::<usize>().is_ok(),
            _ => false,
        };
        if fits {
            return Ok(());
        }
        Err(match self.kind {
            Type::Text(max) => format!("{name} must be text of at most {max} characters."),
            Type::Number(min, max, _) => format!("{name} must be a whole number from {min} to {max}."),
            Type::Flag => format!("{name} must be true or false."),
            Type::Paths => format!("{name} must list 1 to {MAX_PATHS} full paths."),
            Type::Choice(choices) => format!("{name} must be one of {}.", choices.join(", ")),
            Type::Cursor => format!("{name} must be a nextCursor that an earlier answer gave."),
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sort {
    Name,
    /// Newest first.
    Modified,
    /// Largest first.
    Size,
}

/// A tool call whose arguments were checked. Paths are still as the agent
/// wrote them, for `Reach::path` to check.
#[derive(Clone, Debug, PartialEq)]
pub enum Call {
    Search { query: String, scope: Option<String>, sort: Sort, limit: usize, offset: usize },
    Meaning { query: String, scope: Option<String>, limit: usize },
    FolderSize { path: String, limit: usize, wait: Duration },
    ListFolder { path: String, limit: usize, offset: usize },
    FileInfo { path: String, contents: bool, max_chars: usize },
    Tags { tag: Option<String>, limit: usize, offset: usize },
    Recent { limit: usize, offset: usize },
    SizeChanges { folder: Option<String>, days: i64, limit: usize },
    Diagnose { drive: String, wait: Duration },
    Move { paths: Vec<String>, destination: String },
    Rename { path: String, name: String },
    CreateFolder { parent: String, name: String },
    Tag { paths: Vec<String>, tag: String, on: bool },
    Recycle { paths: Vec<String> },
}

/// The checked arguments of one call.
struct Args<'a> {
    tool: &'static Tool,
    given: &'a Map<String, Value>,
}

impl Args<'_> {
    fn text(&self, name: &str) -> Option<String> {
        self.given.get(name).and_then(Value::as_str).map(|s| s.trim().to_owned())
    }

    fn required(&self, name: &str) -> String {
        self.text(name).unwrap_or_default()
    }

    fn number(&self, name: &str) -> u64 {
        let default = self.tool.args.iter().find_map(|a| match a.kind {
            Type::Number(_, _, default) if a.name == name => Some(default),
            _ => None,
        });
        self.given.get(name).and_then(Value::as_u64).or(default).unwrap_or(0)
    }

    fn count(&self, name: &str) -> usize {
        self.number(name) as usize
    }

    fn seconds(&self, name: &str) -> Duration {
        Duration::from_secs(self.number(name))
    }

    fn offset(&self) -> usize {
        self.text("cursor").and_then(|c| c.parse().ok()).unwrap_or(0)
    }

    fn paths(&self, name: &str) -> Vec<String> {
        let items = self.given.get(name).and_then(Value::as_array).into_iter().flatten();
        items.filter_map(Value::as_str).map(|s| s.trim().to_owned()).collect()
    }
}

impl Call {
    /// Checks the arguments of a call to the tool `name` against its schema.
    pub fn parse(name: &str, arguments: &Value) -> std::result::Result<Self, String> {
        let tool = Tool::find(name).ok_or_else(|| format!("Unknown tool: {name}"))?;
        let empty = Map::new();
        let given = match arguments {
            Value::Object(given) => given,
            Value::Null => &empty,
            _ => return Err("The arguments must be an object.".into()),
        };
        if let Some(unknown) = given.keys().find(|k| !tool.args.iter().any(|a| a.name == *k)) {
            return Err(format!("{name} takes no argument {unknown}."));
        }
        for a in tool.args {
            match given.get(a.name) {
                None | Some(Value::Null) if a.required => return Err(format!("{} is required.", a.name)),
                None | Some(Value::Null) => {}
                Some(value) => a.check(value)?,
            }
        }
        let a = Args { tool, given };
        Ok(match name {
            "search" => Call::Search {
                query: a.required("query"),
                scope: a.text("scope"),
                sort: match a.text("sort").as_deref() {
                    Some("modified") => Sort::Modified,
                    Some("size") => Sort::Size,
                    _ => Sort::Name,
                },
                limit: a.count("limit"),
                offset: a.offset(),
            },
            "search_by_meaning" => Call::Meaning { query: a.required("query"), scope: a.text("scope"), limit: a.count("limit") },
            "folder_size" => Call::FolderSize { path: a.required("path"), limit: a.count("limit"), wait: a.seconds("wait_seconds") },
            "list_folder" => Call::ListFolder { path: a.required("path"), limit: a.count("limit"), offset: a.offset() },
            "file_info" => Call::FileInfo {
                path: a.required("path"),
                contents: given.get("contents").and_then(Value::as_bool).unwrap_or(false),
                max_chars: a.count("max_chars"),
            },
            "tags" => Call::Tags { tag: a.text("tag"), limit: a.count("limit"), offset: a.offset() },
            "recent_items" => Call::Recent { limit: a.count("limit"), offset: a.offset() },
            "size_changes" => Call::SizeChanges { folder: a.text("folder"), days: a.number("days") as i64, limit: a.count("limit") },
            "diagnose_drive" => Call::Diagnose { drive: a.required("drive"), wait: a.seconds("wait_seconds") },
            "move" => Call::Move { paths: a.paths("paths"), destination: a.required("destination") },
            "rename" => Call::Rename { path: a.required("path"), name: a.required("new_name") },
            "create_folder" => Call::CreateFolder { parent: a.required("parent"), name: a.required("name") },
            "add_tag" | "remove_tag" => Call::Tag { paths: a.paths("paths"), tag: a.required("tag"), on: name == "add_tag" },
            _ => Call::Recycle { paths: a.paths("paths") },
        })
    }
}

/// Whether the tool changes files or tags.
pub fn changes(name: &str) -> bool {
    Tool::find(name).is_some_and(|t| t.changes)
}

/// Answers one line from the client, or nothing for a notification or a
/// response. `ask` reaches the app.
pub fn reply(line: &str, version: &str, ask: &mut dyn FnMut(Ask) -> Answer) -> Option<Value> {
    let message: Value = match serde_json::from_str(line) {
        Ok(message) => message,
        Err(e) => return Some(error(Value::Null, PARSE_ERROR, &format!("Not JSON: {e}"))),
    };
    let Some(message) = message.as_object() else {
        return Some(error(Value::Null, INVALID_REQUEST, "Expected one JSON-RPC message."));
    };
    let id = message.get("id").cloned();
    let method = message.get("method").and_then(Value::as_str);
    let id = match (id, method) {
        // Notifications, such as notifications/initialized, want no answer.
        (None, Some(_)) => return None,
        (Some(id), Some(_)) if id.is_string() || id.is_i64() || id.is_u64() => id,
        // A response; this server sends no requests to respond to.
        (_, None) if message.contains_key("result") || message.contains_key("error") => return None,
        _ => return Some(error(Value::Null, INVALID_REQUEST, "A request needs a method and an id.")),
    };
    if message.get("jsonrpc").and_then(Value::as_str) != Some("2.0") {
        return Some(error(id, INVALID_REQUEST, "Only JSON-RPC 2.0 is spoken."));
    }
    let params = message.get("params").cloned().unwrap_or_else(|| json!({}));
    let result = match method.unwrap_or_default() {
        "initialize" => Ok(initialize(&params, version)),
        "ping" => Ok(json!({})),
        "tools/list" => Ok(json!({ "tools": tools(ask) })),
        "tools/call" => call(&params, ask),
        other => Err((METHOD_NOT_FOUND, format!("Unknown method: {other}"))),
    };
    Some(match result {
        Ok(result) => json!({ "jsonrpc": "2.0", "id": id, "result": result }),
        Err((code, text)) => error(id, code, &text),
    })
}

fn error(id: Value, code: i64, message: &str) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } })
}

fn initialize(params: &Value, version: &str) -> Value {
    let asked = params["protocolVersion"].as_str().unwrap_or_default();
    let protocol = PROTOCOLS.into_iter().find(|p| *p == asked).unwrap_or(PROTOCOL);
    json!({
        "protocolVersion": protocol,
        "capabilities": { "tools": { "listChanged": false } },
        "serverInfo": { "name": "folderai", "title": "FolderAI", "version": version },
        "instructions": INSTRUCTIONS,
    })
}

/// The tools the app offers now. Without the app, its read-only tools, so
/// that calling one says how to start it.
fn tools(ask: &mut dyn FnMut(Ask) -> Answer) -> Vec<Value> {
    let offered: Vec<String> = match ask(Ask::Tools) {
        Ok(names) => serde_json::from_value(names).unwrap_or_default(),
        Err(_) => TOOLS.iter().filter(|t| !t.changes).map(|t| t.name.to_owned()).collect(),
    };
    TOOLS.iter().filter(|t| offered.iter().any(|n| n == t.name)).map(Tool::definition).collect()
}

fn call(params: &Value, ask: &mut dyn FnMut(Ask) -> Answer) -> std::result::Result<Value, (i64, String)> {
    let name = params["name"].as_str().ok_or((INVALID_PARAMS, "params.name must name a tool.".to_owned()))?;
    if Tool::find(name).is_none() {
        return Err((INVALID_PARAMS, format!("Unknown tool: {name}")));
    }
    let arguments = params.get("arguments").cloned().unwrap_or_else(|| json!({}));
    Ok(match ask(Ask::Call { name: name.to_owned(), arguments }) {
        Ok(value) => json!({ "content": [{ "type": "text", "text": value.to_string() }], "structuredContent": value, "isError": false }),
        Err(text) => json!({ "content": [{ "type": "text", "text": text }], "isError": true }),
    })
}

/// The arguments of a call in a line, for the activity that the user sees.
pub fn brief(arguments: &Value) -> String {
    let short = |v: &Value| match v {
        Value::String(s) => s.clone(),
        Value::Array(items) => {
            let first = items.first().map(|i| i.as_str().map_or_else(|| i.to_string(), str::to_owned)).unwrap_or_default();
            if items.len() > 1 { format!("{first} +{}", items.len() - 1) } else { first }
        }
        other => other.to_string(),
    };
    let text = match arguments {
        Value::Object(given) => given.iter().map(|(k, v)| format!("{k}={}", short(v))).collect::<Vec<_>>().join(" "),
        Value::Null => String::new(),
        other => other.to_string(),
    };
    clip(&text, MAX_BRIEF).0
}

/// At most `max` characters of `text`, and whether some were left out.
pub fn clip(text: &str, max: usize) -> (String, bool) {
    match text.char_indices().nth(max) {
        Some((end, _)) => (format!("{}…", &text[..end]), true),
        None => (text.to_owned(), false),
    }
}

/// Where a list goes on after `shown` items from `offset`, if it does.
pub fn next_cursor(offset: usize, shown: usize, total: usize) -> Option<String> {
    let next = offset + shown;
    (shown > 0 && next < total).then(|| next.to_string())
}

/// A time as ISO 8601 in UTC, which agents read best.
pub fn time(ms: i64) -> String {
    let (y, m, d) = Day::of_ms(ms).ymd();
    let s = ms.div_euclid(1000).rem_euclid(86_400);
    format!("{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z", s / 3600, s / 60 % 60, s % 60)
}

/// How to search for `query`. Unless the user lets agents read contents,
/// nothing is searched for in them, as what is found would tell what they hold.
pub fn search_options(settings: &Settings, query: &str) -> std::result::Result<Options, String> {
    let options = Options::from(settings);
    if settings.mcp.send_contents {
        return Ok(options);
    }
    if Query::parse(query).reads_text(false) {
        return Err("The user has not let agents read file contents, so content: does not work. They can allow it in \
                    FolderAI: Settings > AI > External agents (MCP)."
            .into());
    }
    Ok(Options { contents: false, ..options })
}

/// Where agents may look: the fixed local drives, without the drives and
/// folders that the index leaves out, and never the app's own data, which
/// holds the user's settings. Changes never put anything where it runs when
/// someone signs in.
pub struct Reach {
    drives: Vec<PathBuf>,
    exclude: Exclude,
    own: Vec<PathBuf>,
    autostart: Autostart,
}

impl Reach {
    pub fn new(drives: Vec<PathBuf>, exclude: Exclude, own: Vec<PathBuf>) -> Self {
        Self { drives, exclude, own, autostart: Autostart::find() }
    }

    pub fn drives(&self) -> Vec<PathBuf> {
        self.drives.iter().filter(|d| self.allows(d)).cloned().collect()
    }

    /// Whether an item that the app found may be shown to an agent.
    pub fn allows(&self, path: &Path) -> bool {
        self.drives.iter().any(|d| paths::is_within(path, d))
            && !self.exclude.leaves_out(path)
            && !self.own.iter().any(|o| paths::is_within(path, o))
    }

    /// The full path that an agent wrote, if it may reach it. A path through
    /// a link is followed, so that the link cannot lead elsewhere.
    pub fn path(&self, text: &str) -> std::result::Result<PathBuf, String> {
        let text = text.trim();
        let path = PathBuf::from(text);
        let plain = |c: Component<'_>| match c {
            Component::Prefix(p) => matches!(p.kind(), std::path::Prefix::Disk(_)),
            Component::RootDir | Component::Normal(_) => true,
            Component::CurDir | Component::ParentDir => false,
        };
        if !path.is_absolute() || text.contains('\0') || !path.components().all(plain) {
            return Err(format!("Not a full path on a local drive, like C:\\Users\\me\\Documents: {text}"));
        }
        let refused = || {
            format!(
                "FolderAI does not let agents reach {text}: it is not on a fixed local drive, is in a drive or folder \
                 that the user left out of FolderAI's index, or holds FolderAI's own data."
            )
        };
        if !self.allows(&path) || paths::resolved(&path).is_some_and(|real| !self.allows(&real)) {
            return Err(refused());
        }
        Ok(path)
    }

    /// The full path of an item that a change moves, renames or recycles.
    /// It must not hold FolderAI's own data, which the app would lose and
    /// which would no longer be hidden where it went.
    pub fn item(&self, text: &str) -> std::result::Result<PathBuf, String> {
        let path = self.path(text)?;
        let holds = |p: &Path| self.own.iter().any(|o| paths::is_within(o, p));
        if holds(&path) || paths::resolved(&path).is_some_and(|real| holds(&real)) {
            return Err(format!("FolderAI does not let agents change {}: it holds FolderAI's own data.", text.trim()));
        }
        Ok(path)
    }

    /// Refuses putting an item at `target` if it, or what it holds, would
    /// run when someone signs in.
    pub fn place(&self, target: &Path) -> std::result::Result<(), String> {
        if self.autostart.holds(target) {
            return Err(format!("FolderAI does not let agents put items where they run when someone signs in: {}", target.display()));
        }
        Ok(())
    }

    /// The items to move and the folder to move them into.
    pub fn moving(&self, items: &[String], destination: &str) -> std::result::Result<(Vec<PathBuf>, PathBuf), String> {
        let dest = self.path(destination)?;
        let items = items.iter().map(|i| self.item(i)).collect::<std::result::Result<Vec<_>, _>>()?;
        for item in &items {
            self.place(&dest.join(item.file_name().unwrap_or_default()))?;
        }
        Ok((items, dest))
    }

    /// The item to give `name`. A name that would make it run code or reach
    /// out is refused, unless its old name did so already.
    pub fn renaming(&self, path: &str, name: &str) -> std::result::Result<PathBuf, String> {
        let path = self.item(path)?;
        paths::validate_name(name).map_err(|e| e.to_string())?;
        let folder = std::fs::symlink_metadata(paths::io(&path)).is_ok_and(|m| m.is_dir());
        let old = path.file_name().unwrap_or_default().to_string_lossy();
        paths::check_risky_name(&old, name, folder).map_err(|e| e.to_string())?;
        self.place(&path.with_file_name(name))?;
        Ok(path)
    }

    /// The folder to make a new folder `name` in.
    pub fn creating(&self, parent: &str, name: &str) -> std::result::Result<PathBuf, String> {
        let parent = self.path(parent)?;
        paths::validate_name(name).map_err(|e| e.to_string())?;
        paths::check_risky_name("", name, true).map_err(|e| e.to_string())?;
        self.place(&parent.join(name))?;
        Ok(parent)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn offline(_: Ask) -> Answer {
        Err("FolderAI is not running.".into())
    }

    fn send(line: &str, ask: &mut dyn FnMut(Ask) -> Answer) -> Value {
        reply(line, "1.2.3", ask).expect("an answer")
    }

    #[test]
    fn initialize_agrees_on_a_revision_and_names_the_server() {
        let answer = send(r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"t","version":"1"}}}"#, &mut offline);
        assert_eq!(answer["id"], 1);
        assert_eq!(answer["result"]["protocolVersion"], "2025-06-18");
        assert_eq!(answer["result"]["serverInfo"]["name"], "folderai");
        assert_eq!(answer["result"]["serverInfo"]["version"], "1.2.3");
        assert!(answer["result"]["capabilities"]["tools"].is_object());
        let newer = send(r#"{"jsonrpc":"2.0","id":"a","method":"initialize","params":{"protocolVersion":"2999-01-01"}}"#, &mut offline);
        assert_eq!(newer["id"], "a");
        assert_eq!(newer["result"]["protocolVersion"], PROTOCOL);
    }

    #[test]
    fn notifications_and_responses_get_no_answer() {
        assert_eq!(reply(r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#, "1", &mut offline), None);
        assert_eq!(reply(r#"{"jsonrpc":"2.0","method":"notifications/cancelled","params":{"requestId":3}}"#, "1", &mut offline), None);
        assert_eq!(reply(r#"{"jsonrpc":"2.0","id":5,"result":{}}"#, "1", &mut offline), None);
    }

    #[test]
    fn broken_and_unknown_messages_get_their_errors() {
        assert_eq!(send("{nope", &mut offline)["error"]["code"], PARSE_ERROR);
        assert_eq!(send("{nope", &mut offline)["id"], Value::Null);
        assert_eq!(send("[1,2]", &mut offline)["error"]["code"], INVALID_REQUEST);
        assert_eq!(send(r#"{"jsonrpc":"2.0","id":{"x":1},"method":"ping"}"#, &mut offline)["error"]["code"], INVALID_REQUEST);
        assert_eq!(send(r#"{"jsonrpc":"1.0","id":1,"method":"ping"}"#, &mut offline)["error"]["code"], INVALID_REQUEST);
        assert_eq!(send(r#"{"jsonrpc":"2.0","id":1}"#, &mut offline)["error"]["code"], INVALID_REQUEST);
        let unknown = send(r#"{"jsonrpc":"2.0","id":2,"method":"resources/list"}"#, &mut offline);
        assert_eq!((unknown["id"].clone(), unknown["error"]["code"].clone()), (json!(2), json!(METHOD_NOT_FOUND)));
        let ping = send(r#"{"jsonrpc":"2.0","id":3,"method":"ping"}"#, &mut offline);
        assert_eq!(ping, json!({ "jsonrpc": "2.0", "id": 3, "result": {} }));
    }

    #[test]
    fn tools_are_those_the_app_offers_or_the_read_only_ones_without_it() {
        let names = |answer: &Value| -> Vec<String> {
            answer["result"]["tools"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap().to_owned()).collect()
        };
        let list = r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#;
        let without = names(&send(list, &mut offline));
        assert!(without.contains(&"search".into()) && without.contains(&"diagnose_drive".into()));
        assert!(!without.iter().any(|n| changes(n)));
        let mut app = |ask: Ask| {
            assert_eq!(ask, Ask::Tools);
            Ok(json!(["search", "move", "nonsense"]))
        };
        let answer = send(list, &mut app);
        assert_eq!(names(&answer), ["search", "move"]);
        let search = &answer["result"]["tools"][0];
        assert_eq!(search["inputSchema"]["required"], json!(["query"]));
        assert_eq!(search["inputSchema"]["additionalProperties"], false);
        assert_eq!(search["inputSchema"]["properties"]["limit"]["maximum"], 200);
        assert_eq!(search["annotations"]["readOnlyHint"], true);
        assert_eq!(answer["result"]["tools"][1]["annotations"]["readOnlyHint"], false);
        for tool in TOOLS {
            let definition = tool.definition();
            assert!(definition["description"].as_str().unwrap().len() > 20, "{}", tool.name);
            assert!(!definition["description"].as_str().unwrap().contains("  "), "{}", tool.name);
        }
    }

    #[test]
    fn calls_go_to_the_app_and_come_back_as_text_and_structure() {
        let mut asked = Vec::new();
        let mut app = |ask: Ask| {
            asked.push(ask);
            Ok(json!({ "items": [{ "path": "C:\\a.txt" }] }))
        };
        let answer = send(r#"{"jsonrpc":"2.0","id":9,"method":"tools/call","params":{"name":"search","arguments":{"query":"a"}}}"#, &mut app);
        let result = &answer["result"];
        assert_eq!(result["isError"], false);
        assert_eq!(result["structuredContent"]["items"][0]["path"], "C:\\a.txt");
        let text: Value = serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(text, result["structuredContent"]);
        assert_eq!(asked, [Ask::Call { name: "search".into(), arguments: json!({ "query": "a" }) }]);

        let failed = send(r#"{"jsonrpc":"2.0","id":10,"method":"tools/call","params":{"name":"list_folder","arguments":{"path":"C:\\"}}}"#, &mut offline);
        assert_eq!(failed["result"]["isError"], true);
        assert_eq!(failed["result"]["content"][0]["text"], "FolderAI is not running.");
        let unknown = send(r#"{"jsonrpc":"2.0","id":11,"method":"tools/call","params":{"name":"format_drive"}}"#, &mut offline);
        assert_eq!(unknown["error"]["code"], INVALID_PARAMS);
        let nameless = send(r#"{"jsonrpc":"2.0","id":12,"method":"tools/call","params":{}}"#, &mut offline);
        assert_eq!(nameless["error"]["code"], INVALID_PARAMS);
    }

    #[test]
    fn asks_survive_the_pipe() {
        for ask in [Ask::Tools, Ask::Call { name: "tags".into(), arguments: json!({ "tag": "업무 📁" }) }] {
            let line = serde_json::to_string(&ask).unwrap();
            assert!(!line.contains('\n'));
            assert_eq!(serde_json::from_str::<Ask>(&line).unwrap(), ask);
        }
        let answers: [Answer; 2] = [Ok(json!({ "a": 1 })), Err("no".into())];
        for answer in answers {
            let line = serde_json::to_string(&answer).unwrap();
            assert_eq!(serde_json::from_str::<Answer>(&line).unwrap(), answer);
        }
    }

    #[test]
    fn contents_are_only_searched_if_the_user_lets_agents_read_them() {
        let mut settings = Settings { search_contents: true, ..Settings::default() };
        assert!(!settings.mcp.send_contents);
        assert!(!search_options(&settings, "secret").unwrap().contents);
        for query in ["content:secret", "ext:json !<a|content:\"b c\">"] {
            assert!(search_options(&settings, query).is_err(), "{query}");
        }
        settings.mcp.send_contents = true;
        assert!(search_options(&settings, "content:secret").unwrap().contents);
    }

    fn parse(name: &str, arguments: Value) -> std::result::Result<Call, String> {
        Call::parse(name, &arguments)
    }

    #[test]
    fn search_arguments_are_checked() {
        let call = parse("search", json!({ "query": " *.pdf ", "scope": "D:\\Docs", "sort": "size", "limit": 5, "cursor": "40" }));
        let expected = Call::Search { query: "*.pdf".into(), scope: Some("D:\\Docs".into()), sort: Sort::Size, limit: 5, offset: 40 };
        assert_eq!(call, Ok(expected));
        let defaults = Call::Search { query: "a".into(), scope: None, sort: Sort::Name, limit: 50, offset: 0 };
        assert_eq!(parse("search", json!({ "query": "a", "scope": null })), Ok(defaults));
        for bad in [
            json!({}),
            json!({ "query": "" }),
            json!({ "query": "   " }),
            json!({ "query": 3 }),
            json!({ "query": "a".repeat(MAX_QUERY + 1) }),
            json!({ "query": "a", "limit": 0 }),
            json!({ "query": "a", "limit": 201 }),
            json!({ "query": "a", "limit": 2.5 }),
            json!({ "query": "a", "limit": "5" }),
            json!({ "query": "a", "sort": "random" }),
            json!({ "query": "a", "cursor": "-1" }),
            json!({ "query": "a", "cursor": 4 }),
            json!({ "query": "a", "roots": ["C:\\"] }),
        ] {
            assert!(parse("search", bad.clone()).is_err(), "{bad}");
        }
        assert_eq!(parse("search", json!({ "query": "a", "limit": 0 })), Err("limit must be a whole number from 1 to 200.".into()));
        assert_eq!(parse("search", json!({ "query": "a", "root": "C:\\" })), Err("search takes no argument root.".into()));
        assert!(parse("search", json!(["a"])).is_err());
        assert!(parse("nothing", json!({})).is_err());
    }

    #[test]
    fn read_only_tools_check_their_arguments() {
        assert_eq!(
            parse("search_by_meaning", json!({ "query": "세금" })),
            Ok(Call::Meaning { query: "세금".into(), scope: None, limit: 20 })
        );
        assert!(parse("search_by_meaning", json!({ "query": "a", "limit": 51 })).is_err());
        assert_eq!(
            parse("folder_size", json!({ "path": "C:\\Users", "wait_seconds": 5 })),
            Ok(Call::FolderSize { path: "C:\\Users".into(), limit: 20, wait: Duration::from_secs(5) })
        );
        assert!(parse("folder_size", json!({ "path": "C:\\", "wait_seconds": 121 })).is_err());
        assert!(parse("folder_size", json!({})).is_err());
        assert_eq!(parse("list_folder", json!({ "path": "C:\\" })), Ok(Call::ListFolder { path: "C:\\".into(), limit: 100, offset: 0 }));
        assert!(parse("list_folder", json!({ "path": ["C:\\"] })).is_err());
        assert_eq!(
            parse("file_info", json!({ "path": "C:\\a.txt", "contents": true })),
            Ok(Call::FileInfo { path: "C:\\a.txt".into(), contents: true, max_chars: 4000 })
        );
        assert!(parse("file_info", json!({ "path": "C:\\a.txt", "contents": "yes" })).is_err());
        assert!(parse("file_info", json!({ "path": "C:\\a.txt", "max_chars": 20_001 })).is_err());
        assert_eq!(parse("tags", json!(null)), Ok(Call::Tags { tag: None, limit: 100, offset: 0 }));
        assert_eq!(parse("tags", json!({ "tag": "업무", "cursor": "100" })), Ok(Call::Tags { tag: Some("업무".into()), limit: 100, offset: 100 }));
        assert!(parse("tags", json!({ "tag": "" })).is_err());
        assert_eq!(parse("recent_items", json!({ "limit": 3 })), Ok(Call::Recent { limit: 3, offset: 0 }));
        assert!(parse("recent_items", json!({ "path": "C:\\" })).is_err());
        assert_eq!(parse("size_changes", json!({})), Ok(Call::SizeChanges { folder: None, days: 7, limit: 20 }));
        assert!(parse("size_changes", json!({ "days": 731 })).is_err());
        assert_eq!(parse("diagnose_drive", json!({ "drive": "C:\\" })), Ok(Call::Diagnose { drive: "C:\\".into(), wait: Duration::from_secs(60) }));
        assert!(parse("diagnose_drive", json!({})).is_err());
    }

    #[test]
    fn change_tools_check_their_arguments() {
        assert_eq!(
            parse("move", json!({ "paths": ["C:\\a", " C:\\b "], "destination": "D:\\x" })),
            Ok(Call::Move { paths: vec!["C:\\a".into(), "C:\\b".into()], destination: "D:\\x".into() })
        );
        let many: Vec<String> = (0..=MAX_PATHS).map(|i| format!("C:\\{i}")).collect();
        for bad in [json!({ "paths": [], "destination": "D:\\" }), json!({ "paths": many, "destination": "D:\\" }), json!({ "paths": "C:\\a", "destination": "D:\\" }), json!({ "paths": [""], "destination": "D:\\" }), json!({ "paths": [1], "destination": "D:\\" }), json!({ "paths": ["C:\\a"] })] {
            assert!(parse("move", bad.clone()).is_err(), "{bad}");
        }
        assert_eq!(parse("rename", json!({ "path": "C:\\a", "new_name": "b" })), Ok(Call::Rename { path: "C:\\a".into(), name: "b".into() }));
        assert!(parse("rename", json!({ "path": "C:\\a", "name": "b" })).is_err());
        assert!(parse("rename", json!({ "path": "C:\\a", "new_name": "b".repeat(256) })).is_err());
        assert_eq!(
            parse("create_folder", json!({ "parent": "C:\\a", "name": "새 폴더" })),
            Ok(Call::CreateFolder { parent: "C:\\a".into(), name: "새 폴더".into() })
        );
        assert_eq!(parse("add_tag", json!({ "paths": ["C:\\a"], "tag": "x" })), Ok(Call::Tag { paths: vec!["C:\\a".into()], tag: "x".into(), on: true }));
        assert_eq!(parse("remove_tag", json!({ "paths": ["C:\\a"], "tag": "x" })), Ok(Call::Tag { paths: vec!["C:\\a".into()], tag: "x".into(), on: false }));
        assert!(parse("add_tag", json!({ "paths": ["C:\\a"] })).is_err());
        assert_eq!(parse("recycle", json!({ "paths": ["C:\\a"] })), Ok(Call::Recycle { paths: vec!["C:\\a".into()] }));
        assert!(parse("recycle", json!({ "paths": ["C:\\a"], "permanent": true })).is_err());
        let changing: Vec<&str> = TOOLS.iter().filter(|t| t.changes).map(|t| t.name).collect();
        assert_eq!(changing, ["move", "rename", "create_folder", "add_tag", "remove_tag", "recycle"]);
    }

    #[test]
    fn activity_lines_and_pages_stay_short() {
        assert_eq!(brief(&json!({ "query": "*.pdf", "limit": 5 })), "limit=5 query=*.pdf");
        assert_eq!(brief(&json!({ "paths": ["C:\\a", "C:\\b", "C:\\c"], "tag": "x" })), "paths=C:\\a +2 tag=x");
        let long = brief(&json!({ "query": "가".repeat(500) }));
        assert_eq!(long.chars().count(), MAX_BRIEF + 1);
        assert!(long.ends_with('…'));
        assert_eq!(clip("abc", 3), ("abc".into(), false));
        assert_eq!(clip("abcd", 3), ("abc…".into(), true));
        assert_eq!(next_cursor(0, 50, 120), Some("50".into()));
        assert_eq!(next_cursor(100, 20, 120), None);
        assert_eq!(next_cursor(500, 0, 120), None);
        assert_eq!(time(0), "1970-01-01T00:00:00Z");
        assert_eq!(time(1_765_100_000_123), "2025-12-07T09:33:20Z");
        assert_eq!(time(-1000), "1969-12-31T23:59:59Z");
    }

    /// Temporary folders can be named in 8.3 form, which reaching them
    /// resolves, and real drives never are.
    fn real(path: &Path) -> PathBuf {
        paths::resolved(path).unwrap()
    }

    #[test]
    fn agents_reach_only_what_the_index_may_hold() {
        let dir = tempfile::tempdir().unwrap();
        let root = real(dir.path());
        let drive = root.join("drive");
        let own = drive.join("FolderAI data");
        for folder in [drive.join("Docs").join("node_modules").join("pkg"), drive.join("Private"), own.clone()] {
            std::fs::create_dir_all(&folder).unwrap();
        }
        let exclude = Exclude::new(vec![], &["node_modules".into(), drive.join("Private").display().to_string()]);
        let reach = Reach::new(vec![drive.clone()], exclude, vec![own.clone()]);
        let at = |p: &Path| reach.path(&p.display().to_string());
        assert_eq!(at(&drive.join("Docs")), Ok(drive.join("Docs")));
        assert_eq!(reach.path(&format!("  {}  ", drive.join("Docs").display())), Ok(drive.join("Docs")));
        assert_eq!(at(&drive.join("Docs").join("new.txt")), Ok(drive.join("Docs").join("new.txt")));
        for refused in [
            drive.join("Docs").join("node_modules"),
            drive.join("Docs").join("node_modules").join("pkg"),
            drive.join("Private").join("a.txt"),
            own.join("settings.json"),
            root.join("elsewhere"),
        ] {
            assert!(at(&refused).is_err(), "{}", refused.display());
            assert!(!reach.allows(&refused));
        }
        for written in ["Docs", "relative\\path", "", "C:Docs"] {
            assert!(reach.path(written).is_err(), "{written}");
        }
        let up = if cfg!(windows) { "\\..\\" } else { "/../" };
        assert!(reach.path(&format!("{}{up}Private", drive.join("Docs").display())).is_err());
        if cfg!(windows) {
            assert!(reach.path(&format!(r"\\?\{}", drive.join("Docs").display())).is_err());
            assert!(reach.path(r"\\server\share\a").is_err());
            assert!(reach.path(r"\\.\PhysicalDrive0").is_err());
        }
        let skipped = Reach::new(vec![drive.clone()], Exclude::new(vec![drive.clone()], &[]), vec![]);
        assert!(skipped.path(&drive.join("Docs").display().to_string()).is_err());
        assert!(skipped.drives().is_empty());
        assert_eq!(reach.drives(), [drive]);
    }

    #[test]
    fn changes_leave_folders_that_hold_the_apps_data_alone() {
        let dir = tempfile::tempdir().unwrap();
        let drive = real(dir.path());
        let roaming = drive.join("AppData").join("Roaming");
        let own = roaming.join("FolderAI");
        std::fs::create_dir_all(&own).unwrap();
        std::fs::create_dir_all(roaming.join("Other")).unwrap();
        std::fs::create_dir_all(drive.join("Docs")).unwrap();
        let reach = Reach::new(vec![drive.clone()], Exclude::default(), vec![own.clone()]);
        let text = |p: &Path| p.display().to_string();
        for holder in [roaming.clone(), drive.join("AppData"), drive.clone()] {
            assert_eq!(reach.path(&text(&holder)), Ok(holder.clone()), "reading stays");
            assert!(reach.item(&text(&holder)).is_err(), "{}", holder.display());
            assert!(reach.moving(&[text(&holder)], &text(&drive.join("Docs"))).is_err());
            assert!(reach.renaming(&text(&holder), "x").is_err());
        }
        assert!(reach.item(&text(&own)).is_err());
        assert_eq!(reach.item(&text(&roaming.join("Other"))), Ok(roaming.join("Other")));
        assert!(reach.moving(&[text(&roaming.join("Other"))], &text(&drive.join("Docs"))).is_ok());
    }

    #[test]
    fn renames_never_make_a_file_run_code() {
        let dir = tempfile::tempdir().unwrap();
        let drive = real(dir.path());
        for file in ["notes.txt", "README", "setup.exe"] {
            std::fs::write(drive.join(file), "x").unwrap();
        }
        std::fs::create_dir(drive.join("Docs")).unwrap();
        let reach = Reach::new(vec![drive.clone()], Exclude::default(), vec![]);
        let rename = |name: &str, to: &str| reach.renaming(&drive.join(name).display().to_string(), to);
        for (name, to) in [("notes.txt", "notes.cmd"), ("notes.txt", "notes.txt.LNK"), ("README", "README.js"), ("notes.txt", "desktop.ini"), ("Docs", "Docs.{20D04FE0-3AEA-1069-A2D8-08002B30309D}")] {
            let refused = rename(name, to).unwrap_err();
            assert!(refused.contains("run a program"), "{to}: {refused}");
        }
        assert_eq!(rename("setup.exe", "setup-old.exe"), Ok(drive.join("setup.exe")));
        assert_eq!(rename("notes.txt", "notes.cmd.txt"), Ok(drive.join("notes.txt")));
        assert_eq!(rename("Docs", "Node.js"), Ok(drive.join("Docs")));
        assert!(rename("notes.txt", "../x").is_err());
        assert!(reach.creating(&drive.display().to_string(), "x.{645FF040-5081-101B-9F08-00AA002F954E}").is_err());
        assert_eq!(reach.creating(&drive.display().to_string(), "New"), Ok(drive.clone()));
    }

    #[test]
    fn nothing_is_put_where_it_runs_at_sign_in() {
        let dir = tempfile::tempdir().unwrap();
        let root = real(dir.path());
        let programs = root.join("Programs");
        std::fs::create_dir_all(root.join("Downloads").join("Startup")).unwrap();
        std::fs::create_dir_all(programs.join("Games")).unwrap();
        std::fs::write(root.join("Downloads").join("notes.txt"), "x").unwrap();
        let mut reach = Reach::new(vec![root.clone()], Exclude::default(), vec![]);
        let startup = programs.join("Startup");
        reach.autostart = Autostart::of(vec![startup.clone()]);
        let text = |p: &Path| p.display().to_string();
        let notes = text(&root.join("Downloads").join("notes.txt"));
        assert!(reach.moving(std::slice::from_ref(&notes), &text(&programs)).is_ok());
        assert!(reach.moving(std::slice::from_ref(&notes), &text(&startup)).is_err());
        // Moving a folder named Startup there would make the folder itself.
        assert!(reach.moving(&[text(&root.join("Downloads").join("Startup"))], &text(&programs)).is_err());
        assert!(reach.renaming(&text(&programs.join("Games")), "Startup").is_err());
        assert!(reach.creating(&text(&programs), "Startup").is_err());
        if cfg!(windows) {
            assert!(reach.moving(std::slice::from_ref(&notes), &text(&programs.join("STARTUP"))).is_err());
        }

        // The real folders, without putting anything in them.
        let folders = crate::platform::autostart_folders();
        assert!(!folders.is_empty());
        for folder in folders {
            let drive = folder.ancestors().last().unwrap().to_path_buf();
            let reach = Reach::new(vec![drive], Exclude::default(), vec![]);
            assert!(reach.place(&folder.join("notes.cmd")).is_err(), "{}", folder.display());
            assert!(reach.place(&folder).is_err());
            assert!(reach.place(&folder.parent().unwrap().join("Other")).is_ok());
            if folder.is_dir() {
                assert!(reach.creating(&text(&folder), "New").is_err());
            }
        }
    }

    #[cfg(windows)]
    #[test]
    fn a_junction_cannot_lead_out_of_reach() {
        let dir = tempfile::tempdir().unwrap();
        let root = real(dir.path());
        let (drive, outside) = (root.join("drive"), root.join("outside"));
        std::fs::create_dir_all(&drive).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        let link = drive.join("link");
        let made = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(&link)
            .arg(&outside)
            .output()
            .is_ok_and(|o| o.status.success());
        if !made {
            println!("skipped: no junction");
            return;
        }
        let reach = Reach::new(vec![drive.clone()], Exclude::default(), vec![]);
        assert!(reach.path(&link.display().to_string()).is_err());
        assert!(reach.path(&drive.display().to_string()).is_ok());
    }
}
