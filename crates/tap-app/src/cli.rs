//! `tap`, the command agents drive Tap with (docs/PLAN.md §8 "Agents use Tap"): the
//! app's own binary, given arguments. Each command is one or two bench requests
//! (`tap-shell/src/bench.rs`) over the socket, answered in text an agent reads easily,
//! or as the bench's JSON with `--json`. No AppKit here: only the socket and `open`.

use std::{
    fmt::Write as _,
    io::{BufRead, BufReader, Write},
    os::unix::net::UnixStream,
    path::PathBuf,
    process::{Command as Process, ExitCode},
    thread,
    time::{Duration, Instant},
};

use serde_json::{Value, json};
use tap_core::identity;

const HELP: &str = "\
tap — drive Tap, this Mac's browser, from a shell or an agent

  tap tabs                      every tab: [id] title — address (* is the one in front)
  tap open <url>                a new tab behind yours; waits for the page, prints its id
  tap go <id> <url>             the tab to another address, and waits
  tap front [<id>] [--fit [<pixels>]] [--still]
                                  shows Tap in front, on the tab (default: the one in front)
  tap snapshot <id>             the page's controls, each with a ref: [e3] button \"Sign in\"
  tap click <id> <ref>          clicks a control from the last snapshot
  tap fill <id> <ref> <text>    types text into a field (or picks a list's option)
  tap press <id> <key> [<ref>]  a key (Enter, Tab, Escape, …) on a control, or the focus
  tap text <id>                 the page's text
  tap info <id>                 the tab's details: state, place, the page's own facts
  tap eval <id> <js>            a JavaScript expression's value, as JSON
       [--frame <part>]         … run inside the iframe whose address holds <part>
  tap console <id>              the tab's console: what its scripts threw
  tap wait <id> [<seconds>]     until the tab has loaded
  tap select <id>               makes the tab the one in front (doesn't raise Tap)
  tap close <id>                closes the tab
  tap screenshot <id> [<path>]  the page's whole picture as PNG; prints the file's path
  tap window                    the window's frame on screen, the page's place in it, scale
  tap layout                    every drawn control with its place in the window
  tap state                     the tab in front, the field, dialogs and the window at once
  tap back <id>                 the tab back one page, and waits
  tap forward <id>              the tab forward one page, and waits
  tap reload <id>               the tab reloaded, and waits
  tap command <name>            a menu command (settings, find, findNext, newTab, …)
  tap field <text> [--go]       types into the address field; --go presses Return
  tap downloads                 what has come down and what is coming in
  tap dialog [accept|dismiss] [<text>]
                                  the page's waiting questions, or answers the first one
  tap bench '<json>'            one raw bench request, as JSON

  --json   the bench's answers as they come, one JSON object per line

Tap starts in the background if it isn't running. Refs last until the page changes:
take a new snapshot after a click that loads something.";

/// A command, read from the arguments.
#[derive(Debug, PartialEq)]
enum Command {
    Help,
    Tabs,
    Open(String),
    Go(String, String),
    Front {
        id: Option<String>,
        fit: Option<f64>,
        still: bool,
    },
    Snapshot(String),
    Act {
        id: String,
        action: &'static str,
        target: String,
        value: String,
    },
    Text(String),
    Info(String),
    Eval {
        id: String,
        frame: Option<String>,
        js: String,
    },
    Console(String),
    Wait(String, f64),
    Select(String),
    Close(String),
    Screenshot {
        id: String,
        path: Option<String>,
    },
    Window,
    Layout,
    State,
    Back(String),
    Forward(String),
    Reload(String),
    Menu(String),
    Field {
        text: String,
        go: bool,
    },
    Downloads,
    Dialog {
        action: Option<String>,
        text: String,
    },
    Bench(Value),
}

/// Whether these arguments are for the CLI rather than the app: AppKit and Xcode hand an
/// app `-Flag value` pairs of their own, and none of them is a command.
#[must_use]
pub fn wanted(args: &[String]) -> bool {
    args.first().is_some_and(|first| {
        !first.starts_with("-psn") && !first.starts_with("-N") && !first.starts_with("-Apple")
    })
}

#[allow(clippy::too_many_lines)] // one arm per command
fn parse(args: &[String]) -> Result<Command, String> {
    let words: Vec<&str> = args
        .iter()
        .map(String::as_str)
        .filter(|a| *a != "--json")
        .collect();
    let need = |count: usize, usage: &str| {
        if words.len() > count {
            Ok(())
        } else {
            Err(format!("usage: tap {usage}"))
        }
    };
    let word = |at: usize| words.get(at).map(|w| (*w).to_owned()).unwrap_or_default();
    let rest = |from: usize| words.get(from..).map(|w| w.join(" ")).unwrap_or_default();
    Ok(match words.first().copied().unwrap_or("help") {
        "help" | "-h" | "--help" => Command::Help,
        "tabs" => Command::Tabs,
        "open" => {
            need(1, "open <url>")?;
            Command::Open(word(1))
        }
        "go" => {
            need(2, "go <id> <url>")?;
            Command::Go(word(1), word(2))
        }
        "front" => {
            let mut id = None;
            let mut fit = None;
            let mut still = false;
            let mut at = 1;
            while at < words.len() {
                match words[at] {
                    "--still" => {
                        still = true;
                        at += 1;
                    }
                    "--fit" => {
                        let pixels = words.get(at + 1).and_then(|s| s.parse::<f64>().ok());
                        fit = Some(pixels.unwrap_or(1280.0));
                        at += if pixels.is_some() { 2 } else { 1 };
                    }
                    other => {
                        id = Some(other.to_owned());
                        at += 1;
                    }
                }
            }
            Command::Front { id, fit, still }
        }
        "snapshot" => {
            need(1, "snapshot <id>")?;
            Command::Snapshot(word(1))
        }
        "click" => {
            need(2, "click <id> <ref>")?;
            Command::Act {
                id: word(1),
                action: "click",
                target: word(2),
                value: String::new(),
            }
        }
        "fill" => {
            need(3, "fill <id> <ref> <text>")?;
            Command::Act {
                id: word(1),
                action: "fill",
                target: word(2),
                value: rest(3),
            }
        }
        "press" => {
            need(2, "press <id> <key> [<ref>]")?;
            Command::Act {
                id: word(1),
                action: "press",
                target: word(3),
                value: word(2),
            }
        }
        "text" => {
            need(1, "text <id>")?;
            Command::Text(word(1))
        }
        "info" => {
            need(1, "info <id>")?;
            Command::Info(word(1))
        }
        "eval" => {
            let js = if word(2) == "--frame" { 4 } else { 2 };
            need(js, "eval <id> [--frame <part>] <js>")?;
            Command::Eval {
                id: word(1),
                frame: (js == 4).then(|| word(3)),
                js: rest(js),
            }
        }
        "console" => {
            need(1, "console <id>")?;
            Command::Console(word(1))
        }
        "wait" => {
            need(1, "wait <id> [<seconds>]")?;
            Command::Wait(
                word(1),
                words.get(2).and_then(|s| s.parse().ok()).unwrap_or(20.0),
            )
        }
        "select" => {
            need(1, "select <id>")?;
            Command::Select(word(1))
        }
        "close" => {
            need(1, "close <id>")?;
            Command::Close(word(1))
        }
        "screenshot" => {
            need(1, "screenshot <id> [<path>]")?;
            Command::Screenshot {
                id: word(1),
                path: (!word(2).is_empty()).then(|| rest(2)),
            }
        }
        "window" => Command::Window,
        "layout" => Command::Layout,
        "state" => Command::State,
        "back" => {
            need(1, "back <id>")?;
            Command::Back(word(1))
        }
        "forward" => {
            need(1, "forward <id>")?;
            Command::Forward(word(1))
        }
        "reload" => {
            need(1, "reload <id>")?;
            Command::Reload(word(1))
        }
        "command" => {
            need(1, "command <name>")?;
            Command::Menu(word(1))
        }
        "field" => {
            let go = words.contains(&"--go");
            let text: Vec<&str> = words
                .iter()
                .skip(1)
                .copied()
                .filter(|w| *w != "--go")
                .collect();
            if text.is_empty() {
                return Err("usage: tap field <text> [--go]".to_owned());
            }
            Command::Field {
                text: text.join(" "),
                go,
            }
        }
        "downloads" => Command::Downloads,
        "dialog" => {
            let action = words.get(1).map(|w| (*w).to_owned());
            if let Some(other) = action.as_deref()
                && !matches!(other, "accept" | "dismiss")
            {
                return Err(format!("tap dialog: \"{other}\" is not accept or dismiss"));
            }
            Command::Dialog {
                action,
                text: rest(2),
            }
        }
        "bench" => {
            need(1, "bench '<json>'")?;
            let request: Value = serde_json::from_str(&rest(1))
                .map_err(|error| format!("tap bench: not JSON: {error}"))?;
            if !request.is_object() {
                return Err("tap bench: the request must be a JSON object".to_owned());
            }
            Command::Bench(request)
        }
        other => return Err(format!("tap: no command \"{other}\" (tap help lists them)")),
    })
}

/// The bench request a command starts with.
fn request(command: &Command) -> Value {
    match command {
        Command::Help => Value::Null,
        Command::Tabs => json!({ "do": "tabs" }),
        Command::Open(url) => json!({ "do": "open", "url": url }),
        Command::Go(id, url) => json!({ "do": "go", "id": id, "url": url }),
        Command::Front { fit, still, .. } => {
            let mut request = json!({ "do": "front" });
            if let Some(fit) = fit {
                request["fit"] = json!(fit);
            }
            if *still {
                request["still"] = json!(true);
            }
            request
        }
        Command::Snapshot(id) => json!({ "do": "snapshot", "id": id }),
        Command::Act {
            id,
            action,
            target,
            value,
        } => {
            json!({ "do": "act", "id": id, "action": action, "ref": target, "value": value })
        }
        Command::Text(id) => json!({ "do": "text", "id": id }),
        Command::Info(id) => json!({ "do": "info", "id": id }),
        Command::Eval { id, frame, js } => match frame {
            Some(frame) => json!({ "do": "eval", "id": id, "js": js, "frame": frame }),
            None => json!({ "do": "eval", "id": id, "js": js }),
        },
        Command::Console(id) => json!({ "do": "console", "id": id }),
        Command::Wait(id, seconds) => json!({ "do": "wait", "id": id, "seconds": seconds }),
        Command::Select(id) => json!({ "do": "select", "id": id }),
        Command::Close(id) => json!({ "do": "close", "id": id }),
        Command::Screenshot { id, path } => {
            let mut request = json!({ "do": "screenshot", "id": id });
            if let Some(path) = path {
                request["path"] = json!(path);
            }
            request
        }
        Command::Window => json!({ "do": "window" }),
        Command::Layout => json!({ "do": "layout" }),
        Command::State => json!({ "do": "status" }),
        Command::Back(id) => json!({ "do": "back", "id": id }),
        Command::Forward(id) => json!({ "do": "forward", "id": id }),
        Command::Reload(id) => json!({ "do": "reload", "id": id }),
        Command::Menu(name) => json!({ "do": "command", "name": name }),
        Command::Field { text, go } => json!({ "do": "field", "text": text, "go": go }),
        Command::Downloads => json!({ "do": "downloads" }),
        Command::Dialog { action, text } => {
            let mut request = json!({ "do": "dialog" });
            if let Some(action) = action {
                request["action"] = json!(action);
            }
            if !text.is_empty() {
                request["text"] = json!(text);
            }
            request
        }
        Command::Bench(request) => request.clone(),
    }
}

/// The tab to wait on after the first answer, if the command may have started a load.
fn loads(command: &Command, answer: &Value) -> Option<String> {
    match command {
        Command::Open(_) => answer.get("id").and_then(Value::as_str).map(str::to_owned),
        Command::Go(id, _) | Command::Back(id) | Command::Forward(id) | Command::Reload(id) => {
            Some(id.clone())
        }
        Command::Act { id, action, .. } if *action != "fill" => Some(id.clone()),
        Command::Field { go: true, .. } => answer
            .get("tab")
            .and_then(|tab| tab.get("id"))
            .and_then(Value::as_str)
            .map(str::to_owned),
        _ => None,
    }
}

fn text(value: &Value, key: &str) -> String {
    value
        .get(key)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned()
}

fn tab_line(tab: &Value) -> String {
    let mark = if tab.get("active").and_then(Value::as_bool) == Some(true) {
        "*"
    } else {
        " "
    };
    let mut line = format!(
        "[{}]{mark} {} — {}",
        text(tab, "id"),
        text(tab, "label"),
        text(tab, "url")
    );
    if tab.get("loading").and_then(Value::as_bool) == Some(true) {
        line.push_str(" (loading)");
    }
    // A blank tab has never had a page to be awake with.
    if tab.get("awake").and_then(Value::as_bool) == Some(false) && !text(tab, "url").is_empty() {
        line.push_str(" (asleep)");
    }
    if let Some(failure) = tab.get("failure").filter(|f| !f.is_null()) {
        let _ = write!(
            line,
            " (failed: {})",
            failure
                .as_str()
                .map_or_else(|| failure.to_string(), str::to_owned)
        );
    }
    line
}

fn control_line(control: &Value) -> String {
    let mut line = format!(
        "[{}] {} \"{}\"",
        text(control, "ref"),
        text(control, "role"),
        text(control, "name")
    );
    if let Some(value) = control.get("value").and_then(Value::as_str) {
        let _ = write!(line, " = \"{value}\"");
    }
    match control.get("checked").and_then(Value::as_bool) {
        Some(true) => line.push_str(" (checked)"),
        Some(false) => line.push_str(" (unchecked)"),
        None => {}
    }
    if control.get("disabled").and_then(Value::as_bool) == Some(true) {
        line.push_str(" (disabled)");
    }
    if let Some(href) = control.get("href").and_then(Value::as_str) {
        let _ = write!(line, " → {href}");
    }
    line
}

/// One number as text: whole points without a trailing `.0`, fractions to one place.
fn number_of(value: &Value) -> String {
    let number = value.as_f64().unwrap_or(0.0);
    if (number - number.round()).abs() < 0.05 {
        format!("{:.0}", number.round())
    } else {
        format!("{number:.1}")
    }
}

/// `[x, y, width, height]` as `x,y wxh`, in points from the top left.
fn rect_text(value: Option<&Value>) -> String {
    let Some(list) = value.and_then(Value::as_array) else {
        return "?".to_owned();
    };
    let at = |index: usize| list.get(index).map_or_else(|| "?".to_owned(), number_of);
    format!("{},{} {}x{}", at(0), at(1), at(2), at(3))
}

fn window_line(answer: &Value) -> String {
    let front = if answer.get("frontmost").and_then(Value::as_bool) == Some(true) {
        "frontmost"
    } else {
        "behind"
    };
    let mut line = format!("window {} {front}", rect_text(answer.get("window")));
    if let Some(page) = answer.get("page").filter(|p| !p.is_null()) {
        let scale = answer.get("scale").and_then(Value::as_f64).unwrap_or(1.0);
        let zoom = answer.get("zoom").and_then(Value::as_f64).unwrap_or(1.0);
        let _ = write!(
            line,
            "\npage {} scale {scale} zoom {zoom}",
            rect_text(Some(page))
        );
    }
    line
}

/// The answer as an agent reads it.
#[allow(clippy::too_many_lines)] // one arm per command
fn render(command: &Command, answer: &Value) -> String {
    match command {
        Command::Tabs => answer
            .get("tabs")
            .and_then(Value::as_array)
            .map(|tabs| tabs.iter().map(tab_line).collect::<Vec<_>>().join("\n"))
            .unwrap_or_default(),
        Command::Snapshot(_) => {
            let mut lines = vec![format!(
                "{} — {}",
                text(answer, "title"),
                text(answer, "url")
            )];
            let controls = answer.get("controls").and_then(Value::as_array);
            lines.extend(controls.into_iter().flatten().map(control_line));
            if controls.is_none_or(Vec::is_empty) {
                lines.push("(no controls on this page; tap text reads it)".to_owned());
            }
            match answer.get("more").and_then(Value::as_u64) {
                Some(more) if more > 0 => lines.push(format!("({more} more not listed)")),
                _ => {}
            }
            lines.join("\n")
        }
        Command::Text(_) | Command::Info(_) | Command::Console(_) => answer
            .get("value")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned(),
        Command::Eval { .. } => answer
            .get("value")
            .map(ToString::to_string)
            .unwrap_or_default(),
        Command::Close(_) => "closed".to_owned(),
        Command::Screenshot { .. } => text(answer, "path"),
        Command::Window => window_line(answer),
        Command::State => {
            let mut lines = Vec::new();
            if let Some(tab) = answer.get("tab").filter(|t| !t.is_null()) {
                lines.push(tab_line(tab));
            } else {
                lines.push("(no tab)".to_owned());
            }
            if answer.get("editing").and_then(Value::as_bool) == Some(true) {
                lines.push(format!("editing: \"{}\"", text(answer, "typed")));
            } else {
                lines.push("editing: none".to_owned());
            }
            let pending = answer
                .get("dialogs")
                .and_then(|dialogs| dialogs.get("pending"))
                .and_then(Value::as_array)
                .map_or(0, Vec::len);
            lines.push(format!("dialogs: {pending}"));
            if let Some(window) = answer.get("window") {
                lines.push(window_line(window));
            }
            lines.join("\n")
        }
        Command::Front { .. } => {
            let mut lines = Vec::new();
            if let Some(tab) = answer.get("tab") {
                lines.push(tab_line(tab));
            }
            lines.push(window_line(answer));
            lines.join("\n")
        }
        Command::Layout => {
            let mut lines = vec![window_line(answer)];
            for slot in answer
                .get("slots")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                let title = text(slot, "title");
                let mut line = match text(slot, "kind").as_str() {
                    "group" => format!("group \"{title}\" {}", rect_text(slot.get("rect"))),
                    _ => format!(
                        "tab [{}] \"{title}\" {}",
                        text(slot, "id"),
                        rect_text(slot.get("rect"))
                    ),
                };
                if slot.get("active").and_then(Value::as_bool) == Some(true) {
                    line.push_str(" active");
                }
                if let Some(folded) = slot.get("folded").and_then(Value::as_bool) {
                    line.push_str(if folded { " folded" } else { " open" });
                }
                if let Some(close) = slot.get("close").filter(|c| !c.is_null()) {
                    let _ = write!(line, " close {}", rect_text(Some(close)));
                }
                lines.push(line);
            }
            if let Some(plus) = answer.get("plus").filter(|p| !p.is_null()) {
                lines.push(format!("plus {}", rect_text(Some(plus))));
            }
            let places = [
                ("back", answer.get("helm").and_then(|h| h.get("back"))),
                ("forward", answer.get("helm").and_then(|h| h.get("forward"))),
                ("reload", answer.get("helm").and_then(|h| h.get("reload"))),
                ("star", answer.get("buttons").and_then(|b| b.get("star"))),
                (
                    "bookmarks",
                    answer.get("buttons").and_then(|b| b.get("bookmarks")),
                ),
                (
                    "downloads",
                    answer.get("buttons").and_then(|b| b.get("downloads")),
                ),
            ];
            for (name, rect) in places {
                lines.push(format!("{name} {}", rect_text(rect)));
            }
            if let Some(field) = answer.get("field").filter(|f| !f.is_null()) {
                lines.push(format!("field {}", rect_text(Some(field))));
            }
            lines.join("\n")
        }
        Command::Back(_)
        | Command::Forward(_)
        | Command::Reload(_)
        | Command::Wait(..)
        | Command::Help
        | Command::Open(_)
        | Command::Go(..)
        | Command::Select(_) => tab_line(answer),
        Command::Menu(name) => format!("ran {name}"),
        Command::Field { go, .. } => {
            if *go {
                answer
                    .get("tab")
                    .map_or_else(|| format!("field \"{}\"", text(answer, "field")), tab_line)
            } else {
                format!("field \"{}\"", text(answer, "field"))
            }
        }
        Command::Downloads => {
            let done: Vec<&str> = answer
                .get("done")
                .and_then(Value::as_array)
                .map(|list| list.iter().filter_map(Value::as_str).collect())
                .unwrap_or_default();
            let going = answer.get("going").and_then(Value::as_u64).unwrap_or(0);
            let mut lines = Vec::new();
            if !done.is_empty() {
                lines.push(format!("done: {}", done.join("\n")));
            }
            lines.push(format!("going: {going}"));
            if let Some(detail) = answer.get("detail").filter(|d| !d.is_null()) {
                lines.push(format!(
                    "detail: {}",
                    detail
                        .as_str()
                        .map_or_else(|| detail.to_string(), str::to_owned)
                ));
            }
            lines.join("\n")
        }
        Command::Dialog { .. } => {
            if let Some(pending) = answer.get("pending").and_then(Value::as_array) {
                if pending.is_empty() {
                    "no dialog is waiting".to_owned()
                } else {
                    pending
                        .iter()
                        .map(|dialog| {
                            format!(
                                "[{}] {} \"{}\" ({} buttons{})",
                                text(dialog, "id"),
                                text(dialog, "kind"),
                                text(dialog, "message"),
                                dialog.get("buttons").and_then(Value::as_u64).unwrap_or(0),
                                if dialog.get("field").and_then(Value::as_bool) == Some(true) {
                                    ", field"
                                } else {
                                    ""
                                }
                            )
                        })
                        .collect::<Vec<_>>()
                        .join("\n")
                }
            } else if let Some(answered) = answer
                .get("answered")
                .or_else(|| answer.get("kind").map(|_| answer))
            {
                format!(
                    "answered {} \"{}\"",
                    text(answered, "kind"),
                    text(answered, "message")
                )
            } else {
                answer.to_string()
            }
        }
        Command::Bench(_) => {
            serde_json::to_string_pretty(answer).unwrap_or_else(|_| answer.to_string())
        }
        Command::Act { action, .. } => {
            let control = answer
                .get("clicked")
                .or_else(|| answer.get("filled"))
                .or_else(|| answer.get("on"));
            let done = match *action {
                "click" => "clicked",
                "fill" => "filled",
                _ => "pressed",
            };
            let mut line = control.map_or_else(
                || done.to_owned(),
                |c| format!("{done} {}", control_line(c)),
            );
            if let Some(tab) = answer.get("tab") {
                let _ = write!(line, "\nnow {}", tab_line(tab));
            }
            line
        }
    }
}

fn socket() -> PathBuf {
    let home = std::env::var_os("HOME").map_or_else(|| PathBuf::from("/tmp"), PathBuf::from);
    let world = identity::world(std::env::var(identity::PROBE_ENV).ok().as_deref());
    home.join("Library/Application Support")
        .join(identity::folder_name(world.as_deref()))
        .join("bench.sock")
}

/// One request, one answer, as the bench speaks.
fn ask(request: &Value) -> Result<Value, std::io::Error> {
    let mut stream = UnixStream::connect(socket())?;
    stream.set_read_timeout(Some(Duration::from_secs(90)))?;
    let mut line = serde_json::to_vec(request)?;
    line.push(b'\n');
    stream.write_all(&line)?;
    let mut answer = String::new();
    BufReader::new(stream).read_line(&mut answer)?;
    Ok(serde_json::from_str(&answer)
        .unwrap_or_else(|_| json!({ "error": "Tap's answer wasn't JSON" })))
}

/// Starts Tap behind the app in front if nothing listens, and waits for its socket. A
/// test world is never started here: its scripts start it.
fn reach() -> Result<(), String> {
    if UnixStream::connect(socket()).is_ok() {
        return Ok(());
    }
    if std::env::var_os(identity::PROBE_ENV).is_none() {
        let _ = Process::new("/usr/bin/open")
            .args(["-g", "-b", identity::BUNDLE_ID])
            .status();
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(15) {
            if UnixStream::connect(socket()).is_ok() {
                return Ok(());
            }
            thread::sleep(Duration::from_millis(200));
        }
    }
    Err(format!(
        "Tap isn't listening at {}. Is Tap installed, and Settings › Let agents use Tap on? If both are true, restart Tap (or switch that setting off and on) and try again.",
        socket().display()
    ))
}

/// The answer after the follow-up wait: a failed wait replaces it, so its
/// error decides the exit code even for `act`, whose tab nests below.
fn after_wait(command: &Command, mut answer: Value, waited: Value) -> Value {
    if waited.get("error").is_some() {
        waited
    } else if matches!(
        command,
        Command::Act { .. } | Command::Field { go: true, .. }
    ) {
        answer["tab"] = waited;
        answer
    } else {
        waited
    }
}

/// Runs a command and says how it went.
pub fn run(args: &[String]) -> ExitCode {
    let json = args.iter().any(|a| a == "--json");
    let command = match parse(args) {
        Ok(Command::Help) => {
            println!("{HELP}");
            return ExitCode::SUCCESS;
        }
        Ok(command) => command,
        Err(message) => {
            eprintln!("{message}");
            return ExitCode::from(2);
        }
    };
    if let Err(message) = reach() {
        eprintln!("{message}");
        return ExitCode::FAILURE;
    }
    // `front <id>` picks the tab first, then brings Tap in front on it.
    let mut picked = None;
    if let Command::Front { id: Some(id), .. } = &command {
        match ask(&json!({ "do": "select", "id": id })) {
            Ok(answer) if answer.get("error").is_some() => {
                if json {
                    println!("{answer}");
                } else {
                    eprintln!(
                        "tap: {}",
                        answer
                            .get("error")
                            .and_then(Value::as_str)
                            .map_or_else(|| answer.to_string(), str::to_owned)
                    );
                }
                return ExitCode::FAILURE;
            }
            Ok(answer) => picked = Some(answer),
            Err(error) => {
                eprintln!("tap: {error}");
                return ExitCode::FAILURE;
            }
        }
    }
    let mut answer = match ask(&request(&command)) {
        Ok(answer) => answer,
        Err(error) => {
            eprintln!("tap: {error}");
            return ExitCode::FAILURE;
        }
    };
    if let Some(tab) = picked {
        answer["tab"] = tab;
    }
    if answer.get("error").is_none()
        && let Some(id) = loads(&command, &answer)
    {
        if json {
            println!("{answer}");
        }
        // A click or a key may start a load a moment later, or never.
        if matches!(command, Command::Act { .. }) {
            thread::sleep(Duration::from_millis(400));
        }
        let waited = ask(&json!({ "do": "wait", "id": id, "seconds": 20 })).unwrap_or(Value::Null);
        if json {
            println!("{waited}");
            if waited.get("error").is_some() {
                return ExitCode::FAILURE;
            }
            return ExitCode::SUCCESS;
        }
        answer = after_wait(&command, answer, waited);
    }
    if let Some(error) = answer.get("error") {
        if json {
            println!("{answer}");
        } else {
            eprintln!(
                "tap: {}",
                error
                    .as_str()
                    .map_or_else(|| error.to_string(), str::to_owned)
            );
        }
        return ExitCode::FAILURE;
    }
    println!(
        "{}",
        if json {
            answer.to_string()
        } else {
            render(&command, &answer)
        }
    );
    ExitCode::SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(line: &str) -> Vec<String> {
        line.split(' ').map(str::to_owned).collect()
    }

    #[test]
    fn the_app_s_own_launch_arguments_are_not_commands() {
        assert!(!wanted(&[]));
        assert!(!wanted(&args("-psn_0_12345")));
        assert!(!wanted(&args("-NSDocumentRevisionsDebugMode YES")));
        assert!(!wanted(&args("-ApplePersistenceIgnoreState YES")));
        assert!(wanted(&args("tabs")));
        assert!(wanted(&args("--help")));
    }

    #[test]
    fn commands_become_the_bench_s_requests() {
        let asked = |line: &str| parse(&args(line)).map(|c| request(&c));
        assert_eq!(asked("tabs"), Ok(json!({ "do": "tabs" })));
        assert_eq!(
            asked("open example.com --json"),
            Ok(json!({ "do": "open", "url": "example.com" }))
        );
        assert_eq!(
            asked("fill 3 e2 hello there"),
            Ok(
                json!({ "do": "act", "id": "3", "action": "fill", "ref": "e2", "value": "hello there" })
            )
        );
        assert_eq!(
            asked("press 3 Enter"),
            Ok(json!({ "do": "act", "id": "3", "action": "press", "ref": "", "value": "Enter" }))
        );
        assert_eq!(
            asked("wait 3"),
            Ok(json!({ "do": "wait", "id": "3", "seconds": 20.0 }))
        );
        assert_eq!(
            asked("eval 3 document.title"),
            Ok(json!({ "do": "eval", "id": "3", "js": "document.title" }))
        );
        assert_eq!(
            asked("eval 3 --frame idmsa.apple.com document.body.innerText"),
            Ok(json!({
                "do": "eval", "id": "3", "js": "document.body.innerText", "frame": "idmsa.apple.com"
            }))
        );
        assert_eq!(
            parse(&args("eval 3 --frame idmsa")),
            Err("usage: tap eval <id> [--frame <part>] <js>".to_owned())
        );
        assert_eq!(
            asked("console 3"),
            Ok(json!({ "do": "console", "id": "3" }))
        );
        assert_eq!(
            parse(&args("click 3")),
            Err("usage: tap click <id> <ref>".to_owned())
        );
        assert!(parse(&args("frobnicate")).is_err());
        assert_eq!(parse(&args("help")), Ok(Command::Help));
    }

    #[test]
    fn front_and_its_flags_become_one_request() {
        let asked = |line: &str| parse(&args(line)).map(|c| request(&c));
        assert_eq!(
            parse(&args("front")),
            Ok(Command::Front {
                id: None,
                fit: None,
                still: false
            })
        );
        assert_eq!(
            asked("front 7 --fit 1280 --still"),
            Ok(json!({ "do": "front", "fit": 1280.0, "still": true }))
        );
        assert_eq!(
            asked("front --fit"),
            Ok(json!({ "do": "front", "fit": 1280.0 }))
        );
    }

    #[test]
    fn new_verbs_become_the_bench_s_requests() {
        let asked = |line: &str| parse(&args(line)).map(|c| request(&c));
        assert_eq!(
            asked("screenshot 7 /tmp/page.png"),
            Ok(json!({ "do": "screenshot", "id": "7", "path": "/tmp/page.png" }))
        );
        assert_eq!(
            asked("screenshot 7"),
            Ok(json!({ "do": "screenshot", "id": "7" }))
        );
        assert_eq!(asked("window"), Ok(json!({ "do": "window" })));
        assert_eq!(asked("layout"), Ok(json!({ "do": "layout" })));
        assert_eq!(asked("state"), Ok(json!({ "do": "status" })));
        assert_eq!(asked("back 7"), Ok(json!({ "do": "back", "id": "7" })));
        assert_eq!(
            asked("forward 7"),
            Ok(json!({ "do": "forward", "id": "7" }))
        );
        assert_eq!(asked("reload 7"), Ok(json!({ "do": "reload", "id": "7" })));
        assert_eq!(
            asked("command settings"),
            Ok(json!({ "do": "command", "name": "settings" }))
        );
        assert_eq!(
            asked("field hello world --go"),
            Ok(json!({ "do": "field", "text": "hello world", "go": true }))
        );
        assert_eq!(asked("downloads"), Ok(json!({ "do": "downloads" })));
        assert_eq!(asked("dialog"), Ok(json!({ "do": "dialog" })));
        assert_eq!(
            asked("dialog accept my answer"),
            Ok(json!({ "do": "dialog", "action": "accept", "text": "my answer" }))
        );
        assert_eq!(
            asked("bench {\"do\":\"tabs\"}"),
            Ok(json!({ "do": "tabs" }))
        );
    }

    #[test]
    fn only_what_may_load_a_page_is_waited_on() {
        let open = Command::Open("x".to_owned());
        assert_eq!(loads(&open, &json!({ "id": "4" })), Some("4".to_owned()));
        let fill = parse(&args("fill 4 e1 a")).ok();
        assert_eq!(fill.and_then(|c| loads(&c, &json!({}))), None);
        let click = parse(&args("click 4 e1")).ok();
        assert_eq!(
            click.and_then(|c| loads(&c, &json!({}))),
            Some("4".to_owned())
        );
        assert_eq!(loads(&Command::Snapshot("4".to_owned()), &json!({})), None);
        assert_eq!(
            loads(&Command::Back("4".to_owned()), &json!({})),
            Some("4".to_owned())
        );
        assert_eq!(
            loads(&Command::Reload("4".to_owned()), &json!({})),
            Some("4".to_owned())
        );
        let field = parse(&args("field example.com --go")).ok();
        assert_eq!(
            field.and_then(|c| loads(&c, &json!({ "tab": { "id": "4" } }))),
            Some("4".to_owned())
        );
        let typing = parse(&args("field example.com")).ok();
        assert_eq!(typing.and_then(|c| loads(&c, &json!({}))), None);
    }

    #[test]
    fn a_snapshot_reads_as_one_control_a_line() {
        let answer = json!({
            "title": "Sign in", "url": "https://example.com/",
            "controls": [
                { "ref": "e1", "role": "textbox", "name": "Email", "value": "a@b.c" },
                { "ref": "e2", "role": "checkbox", "name": "Keep me", "checked": false },
                { "ref": "e3", "role": "button", "name": "Go", "disabled": true },
                { "ref": "e4", "role": "link", "name": "Help", "href": "https://example.com/help" },
            ],
            "more": 2,
        });
        assert_eq!(
            render(&Command::Snapshot("1".to_owned()), &answer),
            "Sign in — https://example.com/\n\
             [e1] textbox \"Email\" = \"a@b.c\"\n\
             [e2] checkbox \"Keep me\" (unchecked)\n\
             [e3] button \"Go\" (disabled)\n\
             [e4] link \"Help\" → https://example.com/help\n\
             (2 more not listed)"
        );
    }

    #[test]
    fn a_window_reads_as_its_frame_and_the_page_s_place() {
        let answer = json!({
            "window": [0, 30, 1920, 1050], "frontmost": true, "scale": 2,
            "page": [0, 90, 1920, 960], "zoom": 1,
        });
        assert_eq!(
            render(&Command::Window, &answer),
            "window 0,30 1920x1050 frontmost\npage 0,90 1920x960 scale 2 zoom 1"
        );
    }

    #[test]
    fn a_layout_lists_tabs_buttons_and_the_plus() {
        let answer = json!({
            "window": [0, 30, 1920, 1050], "frontmost": true, "scale": 2,
            "page": [0, 90, 1920, 960], "zoom": 1,
            "slots": [
                { "kind": "group", "title": "Work", "rect": [100, 11, 60, 30], "folded": false },
                { "kind": "tab", "id": "7", "title": "Docs", "rect": [162, 11, 186, 30],
                  "active": true, "close": [330, 17, 18, 18] },
            ],
            "plus": [350, 11, 30, 30],
            "helm": { "back": [8, 58, 26, 26], "forward": [36, 58, 26, 26], "reload": [64, 58, 26, 26] },
            "buttons": { "star": [1886, 60, 20, 20], "bookmarks": [1862, 60, 20, 20], "downloads": [1884, 17, 26, 26] },
            "field": null,
        });
        assert_eq!(
            render(&Command::Layout, &answer),
            "window 0,30 1920x1050 frontmost\n\
             page 0,90 1920x960 scale 2 zoom 1\n\
             group \"Work\" 100,11 60x30 open\n\
             tab [7] \"Docs\" 162,11 186x30 active close 330,17 18x18\n\
             plus 350,11 30x30\n\
             back 8,58 26x26\n\
             forward 36,58 26x26\n\
             reload 64,58 26x26\n\
             star 1886,60 20x20\n\
             bookmarks 1862,60 20x20\n\
             downloads 1884,17 26x26"
        );
    }

    #[test]
    fn state_answers_the_tab_the_field_dialogs_and_the_window() {
        let answer = json!({
            "active": "7",
            "tab": { "id": "7", "label": "Docs", "url": "https://example.com/", "active": true },
            "tabs": 2, "editing": true, "typed": "cm1", "loading": false,
            "window": { "window": [0, 30, 1920, 1050], "frontmost": true, "scale": 2,
                        "page": [0, 90, 1920, 960], "zoom": 1 },
            "dialogs": { "pending": [] },
        });
        assert_eq!(
            render(&Command::State, &answer),
            "[7]* Docs — https://example.com/\nediting: \"cm1\"\ndialogs: 0\nwindow 0,30 1920x1050 frontmost\npage 0,90 1920x960 scale 2 zoom 1"
        );
    }

    #[test]
    fn front_prints_the_tab_it_picked_and_the_window() {
        let answer = json!({
            "window": [0, 30, 1920, 1050], "frontmost": true, "scale": 2,
            "page": [0, 90, 1920, 960], "zoom": 1,
            "tab": { "id": "7", "label": "Docs", "url": "https://example.com/", "active": true },
        });
        assert_eq!(
            render(
                &Command::Front {
                    id: Some("7".to_owned()),
                    fit: None,
                    still: false
                },
                &answer
            ),
            "[7]* Docs — https://example.com/\nwindow 0,30 1920x1050 frontmost\npage 0,90 1920x960 scale 2 zoom 1"
        );
    }

    #[test]
    fn a_dialog_list_or_answer_reads_plainly() {
        let waiting = json!({ "pending": [
            { "id": "1", "kind": "confirm", "message": "Delete?", "buttons": 2, "field": false },
        ]});
        assert_eq!(
            render(
                &Command::Dialog {
                    action: None,
                    text: String::new()
                },
                &waiting
            ),
            "[1] confirm \"Delete?\" (2 buttons)"
        );
        let answered = json!({
            "id": "1", "kind": "confirm", "message": "Delete?", "response": "accept"
        });
        assert_eq!(
            render(
                &Command::Dialog {
                    action: Some("accept".to_owned()),
                    text: String::new()
                },
                &answered
            ),
            "answered confirm \"Delete?\""
        );
        assert_eq!(
            render(
                &Command::Dialog {
                    action: None,
                    text: String::new()
                },
                &json!({ "pending": [] })
            ),
            "no dialog is waiting"
        );
    }

    #[test]
    fn a_failed_wait_replaces_the_answer_so_it_fails() {
        let click = parse(&args("click 4 e1")).unwrap();
        let answer = json!({ "clicked": {} });
        let waited = json!({ "error": "no such tab" });
        let settled = after_wait(&click, answer, waited.clone());
        assert_eq!(settled, waited);
        assert!(settled.get("error").is_some());
    }

    #[test]
    fn a_finished_wait_nests_below_an_act() {
        let click = parse(&args("click 4 e1")).unwrap();
        let answer = json!({ "clicked": {} });
        let waited = json!({ "tab": {} });
        assert_eq!(
            after_wait(&click, answer.clone(), waited.clone()),
            json!({ "clicked": {}, "tab": { "tab": {} } })
        );
        let go = Command::Go("4".to_owned(), "https://example.com/".to_owned());
        assert_eq!(after_wait(&go, answer, waited.clone()), waited);
        let field = parse(&args("field x --go")).unwrap();
        assert_eq!(
            after_wait(&field, json!({ "field": "x" }), waited),
            json!({ "field": "x", "tab": { "tab": {} } })
        );
    }

    #[test]
    fn tabs_read_with_the_one_in_front_marked() {
        let answer = json!({ "tabs": [
            { "id": "1", "label": "Mail", "url": "https://mail.example/", "active": true, "awake": true },
            { "id": "2", "label": "Docs", "url": "https://docs.example/", "active": false, "awake": false },
        ]});
        assert_eq!(
            render(&Command::Tabs, &answer),
            "[1]* Mail — https://mail.example/\n[2]  Docs — https://docs.example/ (asleep)"
        );
    }
}
