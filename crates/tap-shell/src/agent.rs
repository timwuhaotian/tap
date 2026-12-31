//! Driving a page for an agent, in every frame (docs/PLAN.md §8 "Agents use Tap"):
//! `snapshot`, `act` and `text` see into cross-origin iframes the main frame can't
//! see into — an Apple sign-in lives entirely in one (`#aid-auth-widget-iFrame`).
//!
//! Each frame says hello at its document's start (`assets/js/agent-hello.js`, Tap's
//! own world, every frame), and the relay keeps its frame handle; a verb then runs
//! the agent script in the main frame and in every frame that said hello, and merges
//! the answers. Nothing crosses the page's own windows, so a page can't sniff or
//! forge another origin's controls the way a `postMessage` relay would let it.
//!
//! Not `agents.rs`: that installs the `tap` command and the skill; this drives pages.

use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    ptr,
    sync::{Arc, Mutex, PoisonError},
};

use objc2::{
    MainThreadMarker, MainThreadOnly, define_class, msg_send,
    rc::Retained,
    runtime::{NSObject, NSObjectProtocol, ProtocolObject},
};
use objc2_foundation::NSString;
use objc2_web_kit::{
    WKFrameInfo, WKScriptMessage, WKScriptMessageHandler, WKUserContentController, WKWebView,
};
use serde_json::{Value, json};
use tap_core::browser::TabId;

use crate::{bench, prefs, web};

/// What introduces every frame: at each document's start, every frame, Tap's world.
pub const HELLO: &str = include_str!("../../../assets/js/agent-hello.js");

/// The agents' page script (docs/PLAN.md §8 "Agents use Tap"), as one expression.
/// Frame-local: it only ever sees its own frame, and each frame keeps its own refs.
const AGENT: &str = concat!(
    "(async () => {\n",
    include_str!("../../../assets/js/agent.js"),
    "\n})()"
);

/// A frame's words, as one expression.
const TEXT: &str = "document.body ? document.body.innerText : ''";

/// The name the hello script posts to.
const HANDLER: &str = "tapAgent";
/// Frames kept per tab; a snapshot's list stops at this many, a look at what the
/// page holds keeps every one.
const MOST_FRAMES: usize = 32;
/// Controls listed in one snapshot, across all frames, as the script caps one frame.
const LIMIT: usize = 400;
/// How long a snapshot or text waits for slow frames before answering without them.
const PATIENCE: f64 = 2.0;

/// One subframe that said hello: its handle, its address, and its document's mark.
#[derive(Clone)]
struct Frame {
    handle: Retained<WKFrameInfo>,
    url: String,
    token: String,
}

/// The main document a snapshot belongs to.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Document {
    generation: u64,
    token: String,
}

/// One snapshot request in one main document.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Snapshot {
    document: Option<Document>,
    serial: u64,
}

/// Where a snapshot's control lives: the main frame, or one that said hello.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Route {
    Main(String),
    Frame {
        frame: usize,
        token: String,
        local: String,
    },
}

thread_local! {
    /// The subframes that said hello, per tab, oldest first.
    static FRAMES: RefCell<HashMap<TabId, Vec<Frame>>> = RefCell::new(HashMap::new());
    /// Every frame that said hello in the tab's current document, oldest first, with
    /// no cap: a look at what is typed must reach the last frame of a page with many.
    static EVERY_FRAME: RefCell<HashMap<TabId, Vec<Retained<WKFrameInfo>>>> =
        RefCell::new(HashMap::new());
    /// Where the last snapshot's controls live, per tab, in ref order.
    static ROUTES: RefCell<HashMap<TabId, Vec<Route>>> = RefCell::new(HashMap::new());
    /// The main document's generation and hello token, per tab.
    static DOCUMENTS: RefCell<HashMap<TabId, Document>> = RefCell::new(HashMap::new());
    /// The newest snapshot asked for each tab; only it may install routes.
    static LATEST: RefCell<HashMap<TabId, u64>> = RefCell::new(HashMap::new());
    static NEXT_SNAPSHOT: Cell<u64> = const { Cell::new(0) };
}

define_class!(
    /// Hears the hello script: one for every page, as Search's relays are.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "TapAgentRelay"]
    struct Relay;

    unsafe impl NSObjectProtocol for Relay {}

    unsafe impl WKScriptMessageHandler for Relay {
        #[unsafe(method(userContentController:didReceiveScriptMessage:))]
        fn received(&self, _controller: &WKUserContentController, message: &WKScriptMessage) {
            received(message);
        }
    }
);

impl Relay {
    fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(());
        // SAFETY: NSObject's designated initialiser.
        unsafe { msg_send![super(this), init] }
    }
}

/// Puts the relay on the controller every page shares, in Tap's world: the hello
/// script stands there, not in the page's. Once, as the configuration is made:
/// WebKit refuses a second handler of the same name.
pub fn install(mtm: MainThreadMarker, controller: &WKUserContentController) {
    let relay = Relay::new(mtm);
    // SAFETY: the controller keeps the relay for as long as it lives.
    unsafe {
        controller.addScriptMessageHandler_contentWorld_name(
            ProtocolObject::from_ref(&*relay),
            &web::world(mtm),
            &NSString::from_str(HANDLER),
        );
    }
}

fn received(message: &WKScriptMessage) {
    // SAFETY: plain property reads on a message WebKit hands over for the call's length.
    let (body, web) = unsafe { (message.body(), message.webView()) };
    let Some(web) = web else { return };
    let Some(tab) = web::tab_of(&web) else { return };
    let Some(body) = prefs::to_json(&body) else {
        return;
    };
    if body.get("kind").and_then(Value::as_str) != Some("hello") {
        return;
    }
    // SAFETY: WebKit hands the sender's frame for the call's length; retained below.
    let frame = unsafe { message.frameInfo() };
    // SAFETY: a plain property read on a live frame.
    let main = unsafe { frame.isMainFrame() };
    let text = |key: &str| {
        body.get(key)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned()
    };
    if main {
        // A new document: its frames will say hello in turn, and the last
        // snapshot's routes point at the last document's frames.
        DOCUMENTS.with_borrow_mut(|all| {
            let generation = all
                .get(&tab)
                .map_or(0, |document| document.generation.wrapping_add(1));
            all.insert(
                tab,
                Document {
                    generation,
                    token: text("token"),
                },
            );
        });
        LATEST.with_borrow_mut(|all| all.remove(&tab));
        FRAMES.with_borrow_mut(|all| all.insert(tab, Vec::new()));
        EVERY_FRAME.with_borrow_mut(|all| all.insert(tab, Vec::new()));
        ROUTES.with_borrow_mut(|all| all.remove(&tab));
    } else {
        FRAMES.with_borrow_mut(|all| {
            hear(all.entry(tab).or_default(), true, || Frame {
                handle: frame.clone(),
                url: text("url"),
                token: text("token"),
            });
        });
        EVERY_FRAME.with_borrow_mut(|all| hear(all.entry(tab).or_default(), false, || frame));
    }
}

/// Keeps a frame that said hello. Capped, the list stops at [`MOST_FRAMES`]: a
/// snapshot's answers come from the first frames of a page with many. Uncapped, every
/// frame is kept: a look at what is typed can't leave the last one unasked.
fn hear<T>(frames: &mut Vec<T>, capped: bool, frame: impl FnOnce() -> T) {
    if !capped || frames.len() < MOST_FRAMES {
        frames.push(frame());
    }
}

/// The frame `tap eval --frame` means: the latest to say hello whose address holds
/// `part` (a frame that loads again says hello again, and its last document is the
/// one there now). Without one, the addresses that did say hello, to choose from.
pub fn frame_matching(tab: TabId, part: &str) -> Result<Retained<WKFrameInfo>, Vec<String>> {
    FRAMES.with_borrow(|all| {
        let frames = all.get(&tab).map(Vec::as_slice).unwrap_or_default();
        if let Some(frame) = frames.iter().rev().find(|f| f.url.contains(part)) {
            return Ok(frame.handle.clone());
        }
        let mut urls: Vec<String> = Vec::new();
        for frame in frames {
            if !urls.contains(&frame.url) {
                urls.push(frame.url.clone());
            }
        }
        Err(urls)
    })
}

/// The subframes of the tab's page that said hello, oldest first.
pub fn frames(tab: TabId) -> Vec<Retained<WKFrameInfo>> {
    FRAMES.with_borrow(|all| {
        all.get(&tab)
            .map(|frames| frames.iter().map(|f| f.handle.clone()).collect())
            .unwrap_or_default()
    })
}

/// Every frame that said hello in the tab's current document, oldest first, with no
/// snapshot's cap: for a look that must reach the last frame of a page with many.
pub fn all_frames(tab: TabId) -> Vec<Retained<WKFrameInfo>> {
    EVERY_FRAME.with_borrow(|all| all.get(&tab).cloned().unwrap_or_default())
}

/// A frame that can't be asked any more (it left the page): out of
/// [`all_frames`], so the next look doesn't wait on it. One that comes back says
/// hello again.
pub fn frame_unavailable(tab: TabId, frame: &WKFrameInfo) {
    EVERY_FRAME.with_borrow_mut(|all| {
        if let Some(frames) = all.get_mut(&tab) {
            frames.retain(|kept| !ptr::eq(Retained::as_ptr(kept), ptr::from_ref(frame)));
        }
    });
}

/// The tab's page went: its frames and routes go with it.
pub fn forget(tab: TabId) {
    FRAMES.with_borrow_mut(|all| all.remove(&tab));
    EVERY_FRAME.with_borrow_mut(|all| all.remove(&tab));
    ROUTES.with_borrow_mut(|all| all.remove(&tab));
    DOCUMENTS.with_borrow_mut(|all| all.remove(&tab));
    LATEST.with_borrow_mut(|all| all.remove(&tab));
}

/// A snapshot coming in: the main answer, one slot per frame asked, and replies left.
struct Gathering {
    reply: Option<bench::Reply>,
    request: Snapshot,
    frame_tokens: Vec<String>,
    main: Option<Value>,
    subs: Vec<Option<Value>>,
    left: usize,
}

impl Gathering {
    fn new(request: Snapshot, frames: &[Frame], reply: bench::Reply) -> Self {
        Self {
            reply: Some(reply),
            request,
            frame_tokens: frames.iter().map(|frame| frame.token.clone()).collect(),
            main: None,
            subs: vec![None; frames.len()],
            left: frames.len() + 1,
        }
    }
}

/// The page's controls, from every frame that answered: the main frame's first,
/// then each subframe's in the order it said hello, renumbered `e1` up.
pub fn snapshot(id: TabId, web: &WKWebView, reply: bench::Reply) {
    let frames = FRAMES.with_borrow(|all| all.get(&id).cloned().unwrap_or_default());
    let serial = NEXT_SNAPSHOT.with(|next| {
        let serial = next.get().wrapping_add(1);
        next.set(serial);
        serial
    });
    LATEST.with_borrow_mut(|all| all.insert(id, serial));
    let request = Snapshot {
        document: DOCUMENTS.with_borrow(|all| all.get(&id).cloned()),
        serial,
    };
    let shared = Arc::new(Mutex::new(Gathering::new(request, &frames, reply)));
    {
        let shared = Arc::clone(&shared);
        web::call_in_frame(
            web,
            None,
            AGENT,
            &[("verb", "snapshot"), ("ref", ""), ("value", "")],
            move |answer| land(id, &Arc::clone(&shared), None, answer),
        );
    }
    for (index, frame) in frames.iter().enumerate() {
        let shared = Arc::clone(&shared);
        web::call_in_frame(
            web,
            Some(&frame.handle),
            AGENT,
            &[("verb", "snapshot"), ("ref", ""), ("value", "")],
            move |answer| land(id, &Arc::clone(&shared), Some(index), answer),
        );
    }
    bench::later(PATIENCE, move || finish(id, &shared));
}

/// One frame's snapshot answer landed; the last one answers.
fn land(id: TabId, shared: &Arc<Mutex<Gathering>>, slot: Option<usize>, answer: Option<Value>) {
    let last = {
        let mut shared = shared.lock().unwrap_or_else(PoisonError::into_inner);
        if shared.reply.is_none() {
            return;
        }
        match slot {
            None => shared.main = answer,
            Some(index) => {
                if let Some(slot) = shared.subs.get_mut(index) {
                    *slot = answer;
                }
            }
        }
        shared.left = shared.left.saturating_sub(1);
        shared.left == 0
    };
    if last {
        finish(id, shared);
    }
}

/// What a current snapshot may install, and which of its asked frames went.
#[derive(Debug)]
struct Completion {
    answer: Value,
    routes: Vec<Route>,
    dropped: Vec<usize>,
}

fn snapshot_changed() -> Value {
    json!({ "error": "the page changed while taking a snapshot: take a snapshot again" })
}

/// Checks a completed request against the document and frames that are current now.
/// A request may remove only the exact frame tokens it asked; newer frames are not its
/// replies to judge. The returned frame indices account for the dropped entries.
fn complete_snapshot(
    expected: &Snapshot,
    current: &Snapshot,
    main: Option<&Value>,
    frame_tokens: &[String],
    current_frames: &[String],
    subs: &[Option<Value>],
) -> Result<Completion, Value> {
    if expected != current {
        return Err(snapshot_changed());
    }
    if let (Some(document), Some(main)) = (&expected.document, main)
        && main.get("token").and_then(Value::as_str) != Some(document.token.as_str())
    {
        return Err(snapshot_changed());
    }
    let mut kept: Vec<(usize, String, &Value)> = Vec::new();
    let mut dropped = Vec::new();
    for (index, sub) in subs.iter().enumerate() {
        let Some(asked) = frame_tokens.get(index).map(String::as_str) else {
            continue;
        };
        // Where that frame stands now is looked up by its mark: between the asking
        // and the answering, frames went (an act that lost one) and the rest moved
        // up, so the place it had when asked says nothing.
        let Some(at) = current_frames.iter().position(|token| token == asked) else {
            continue;
        };
        let answer = sub
            .as_ref()
            .filter(|answer| answer.get("token").and_then(Value::as_str) == Some(asked));
        match answer {
            Some(answer) => kept.push((at, asked.to_owned(), answer)),
            None => dropped.push(at),
        }
    }
    // Routes point at where each kept frame stands after the dropped went.
    let subs: Vec<(usize, &str, &Value)> = kept
        .iter()
        .map(|(at, token, sub)| {
            let before = dropped.iter().filter(|dropped| **dropped < *at).count();
            (*at - before, token.as_str(), *sub)
        })
        .collect();
    let (answer, routes) = merge(main, &subs);
    Ok(Completion {
        answer,
        routes,
        dropped,
    })
}

/// Merges what came in only if this is still the newest request in the same main
/// document. Old callbacks answer their caller but cannot touch new frames or routes.
fn finish(id: TabId, shared: &Arc<Mutex<Gathering>>) {
    let (Some(reply), request, frame_tokens, main, subs) = ({
        let mut shared = shared.lock().unwrap_or_else(PoisonError::into_inner);
        (
            shared.reply.take(),
            shared.request.clone(),
            std::mem::take(&mut shared.frame_tokens),
            shared.main.take(),
            std::mem::take(&mut shared.subs),
        )
    }) else {
        return;
    };
    let current = Snapshot {
        document: DOCUMENTS.with_borrow(|all| all.get(&id).cloned()),
        serial: LATEST.with_borrow(|all| all.get(&id).copied().unwrap_or(0)),
    };
    let current_frames: Vec<String> = FRAMES.with_borrow(|all| {
        all.get(&id)
            .map(|frames| frames.iter().map(|frame| frame.token.clone()).collect())
            .unwrap_or_default()
    });
    let completed = match complete_snapshot(
        &request,
        &current,
        main.as_ref(),
        &frame_tokens,
        &current_frames,
        &subs,
    ) {
        Ok(completed) => completed,
        Err(answer) => {
            reply.say(answer);
            return;
        }
    };
    FRAMES.with_borrow_mut(|all| {
        if let Some(frames) = all.get_mut(&id) {
            for index in completed.dropped.iter().rev() {
                if *index < frames.len() {
                    frames.remove(*index);
                }
            }
        }
    });
    ROUTES.with_borrow_mut(|all| all.insert(id, completed.routes));
    reply.say(completed.answer);
}

/// One snapshot's answers as the bench answers them, with where each control lives.
/// `subs` carries each kept subframe's index (after stale frames went), its document's
/// mark, and its answer.
fn merge(main: Option<&Value>, subs: &[(usize, &str, &Value)]) -> (Value, Vec<Route>) {
    let mut controls = Vec::new();
    let mut routes = Vec::new();
    let mut more = 0;
    let mut take = |answer: &Value, frame: Option<(usize, &str)>| {
        let list = answer
            .get("controls")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        // A frame's overflow count: small, and only added up for the card.
        #[allow(clippy::cast_possible_truncation)]
        let more_here = answer.get("more").and_then(Value::as_u64).unwrap_or(0) as usize;
        more += more_here;
        for mut control in list {
            if controls.len() >= LIMIT {
                more += 1;
                continue;
            }
            let Some(local) = control
                .get("ref")
                .and_then(Value::as_str)
                .map(str::to_owned)
            else {
                continue;
            };
            control["ref"] = json!(format!("e{}", controls.len() + 1));
            controls.push(control);
            routes.push(match frame {
                None => Route::Main(local),
                Some((frame, token)) => Route::Frame {
                    frame,
                    token: token.to_owned(),
                    local,
                },
            });
        }
    };
    if let Some(main) = main {
        take(main, None);
    }
    for (frame, token, sub) in subs {
        take(sub, Some((*frame, token)));
    }
    let text = |key: &str| {
        main.and_then(|m| m.get(key))
            .and_then(Value::as_str)
            .unwrap_or_default()
    };
    (
        json!({
            "url": text("url"),
            "title": text("title"),
            "controls": controls,
            "more": more,
            "viewport": main.and_then(|m| m.get("viewport")).cloned().unwrap_or(Value::Null),
        }),
        routes,
    )
}

/// A `snapshot` ref as an index into its routes, as the script reads one.
fn ref_index(target: &str) -> Option<usize> {
    let number = target
        .strip_prefix('@')
        .unwrap_or(target)
        .strip_prefix('e')?;
    if number.is_empty() {
        return None;
    }
    number.parse::<usize>().ok()?.checked_sub(1)
}

fn stale(target: &str) -> Value {
    json!({ "error": format!("no control {target} on this page now: take a snapshot again") })
}

/// Clicks, fills or presses a control from the last snapshot, in whichever frame
/// holds it.
pub fn act(
    id: TabId,
    web: &WKWebView,
    action: &str,
    target: &str,
    value: &str,
    reply: bench::Reply,
) {
    // A key with no ref goes where the main frame's focus is, as a key press does.
    if target.is_empty() {
        return run(web, None, action, "", value, reply);
    }
    let route = ref_index(target).and_then(|index| {
        ROUTES.with_borrow(|all| all.get(&id).and_then(|routes| routes.get(index).cloned()))
    });
    let Some(route) = route else {
        return reply.say(stale(target));
    };
    match route {
        // The main frame's own numbering is the joined list's head: already right.
        Route::Main(local) => run(web, None, action, &local, value, reply),
        Route::Frame {
            frame,
            token,
            local,
        } => {
            let handle = FRAMES.with_borrow(|all| {
                all.get(&id)
                    .and_then(|frames| frames.get(frame))
                    .filter(|entry| entry.token == token)
                    .map(|entry| entry.handle.clone())
            });
            let Some(handle) = handle else {
                return reply.say(stale(target));
            };
            let target = target.to_owned();
            let renamed = local.clone();
            let reply = RefCell::new(Some(reply));
            web::call_in_frame(
                web,
                Some(&handle),
                AGENT,
                &[("verb", action), ("ref", &local), ("value", value)],
                move |answer| {
                    let Some(reply) = reply.borrow_mut().take() else {
                        return;
                    };
                    if let Some(mut answer) = answer {
                        // The frame answers with its own numbering; the agent asked
                        // with the joined list's.
                        for key in ["clicked", "filled", "on"] {
                            if let Some(control) = answer.get_mut(key) {
                                control["ref"] = json!(target);
                            }
                        }
                        if let Some(error) = answer
                            .get("error")
                            .and_then(Value::as_str)
                            .map(str::to_owned)
                        {
                            if error.starts_with("no control") {
                                answer = stale(&target);
                            } else if let Some(rest) = error.strip_prefix(&renamed) {
                                answer["error"] = json!(format!("{target}{rest}"));
                            }
                        }
                        reply.say(answer);
                    } else {
                        // The frame went mid-act: it goes, and the ref with it.
                        FRAMES.with_borrow_mut(|all| {
                            if let Some(frames) = all.get_mut(&id) {
                                frames.retain(|entry| entry.token != token);
                            }
                        });
                        reply.say(stale(&target));
                    }
                },
            );
        }
    }
}

/// One verb in one frame: the main frame when `frame` is none.
fn run(
    web: &WKWebView,
    frame: Option<&WKFrameInfo>,
    verb: &str,
    target: &str,
    value: &str,
    reply: bench::Reply,
) {
    let reply = RefCell::new(Some(reply));
    web::call_in_frame(
        web,
        frame,
        AGENT,
        &[("verb", verb), ("ref", target), ("value", value)],
        move |answer| {
            if let Some(reply) = reply.borrow_mut().take() {
                reply.say(answer.unwrap_or_else(|| json!({ "error": "the page gave no answer" })));
            }
        },
    );
}

/// The page's words coming in, with each asked frame's address for the join.
struct Reading {
    reply: Option<bench::Reply>,
    main: Option<String>,
    subs: Vec<Option<String>>,
    urls: Vec<String>,
    left: usize,
}

/// The page's words: the main frame's, then each subframe's below its address.
/// A sign-in's "wrong password" lives in its frame, not in the main page.
pub fn text(id: TabId, web: &WKWebView, reply: bench::Reply) {
    let frames = FRAMES.with_borrow(|all| all.get(&id).cloned().unwrap_or_default());
    let shared = Arc::new(Mutex::new(Reading {
        reply: Some(reply),
        main: None,
        subs: vec![None; frames.len()],
        urls: frames.iter().map(|f| f.url.clone()).collect(),
        left: frames.len() + 1,
    }));
    {
        let shared = Arc::clone(&shared);
        web::call_in_frame(web, None, TEXT, &[], move |answer| {
            land_text(&Arc::clone(&shared), None, answer);
        });
    }
    for (index, frame) in frames.iter().enumerate() {
        let shared = Arc::clone(&shared);
        web::call_in_frame(web, Some(&frame.handle), TEXT, &[], move |answer| {
            land_text(&Arc::clone(&shared), Some(index), answer);
        });
    }
    bench::later(PATIENCE, move || finish_text(&shared));
}

/// One frame's words landed; the last one answers.
fn land_text(shared: &Arc<Mutex<Reading>>, slot: Option<usize>, answer: Option<Value>) {
    let last = {
        let mut shared = shared.lock().unwrap_or_else(PoisonError::into_inner);
        if shared.reply.is_none() {
            return;
        }
        let words = answer
            .and_then(|v| v.as_str().map(str::to_owned))
            .filter(|w| !w.trim().is_empty());
        match slot {
            None => shared.main = words,
            Some(index) => {
                if let Some(slot) = shared.subs.get_mut(index) {
                    *slot = words;
                }
            }
        }
        shared.left = shared.left.saturating_sub(1);
        shared.left == 0
    };
    if last {
        finish_text(shared);
    }
}

/// Joins what came in: the main frame's words, then each answering subframe's
/// below its address.
fn finish_text(shared: &Arc<Mutex<Reading>>) {
    let (Some(reply), main, subs, urls) = ({
        let mut shared = shared.lock().unwrap_or_else(PoisonError::into_inner);
        (
            shared.reply.take(),
            shared.main.take(),
            std::mem::take(&mut shared.subs),
            std::mem::take(&mut shared.urls),
        )
    }) else {
        return;
    };
    let mut parts = vec![main.unwrap_or_default()];
    for (words, url) in subs.into_iter().zip(urls) {
        if let Some(words) = words {
            parts.push(format!("[frame {url}]\n{words}"));
        }
    }
    reply.say(json!({ "value": parts.join("\n\n") }));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn control(reference: &str, name: &str) -> Value {
        json!({ "ref": reference, "role": "button", "name": name })
    }

    #[test]
    fn a_snapshot_merges_every_frame_s_controls_in_order() {
        let main = json!({
            "url": "https://shop.example/", "title": "Shop",
            "controls": [control("e1", "Top")], "more": 0,
            "viewport": { "width": 800, "height": 600, "dpr": 2, "x": 0, "y": 40 },
        });
        let login = json!({
            "url": "https://id.example/", "title": "Sign in",
            "controls": [control("e1", "Email"), control("e2", "Go")], "more": 0,
            "viewport": { "width": 10, "height": 10, "dpr": 1, "x": 0, "y": 0 },
        });
        let (answer, routes) = merge(Some(&main), &[(0, "tok", &login)]);
        assert_eq!(
            answer["controls"],
            json!([
                { "ref": "e1", "role": "button", "name": "Top" },
                { "ref": "e2", "role": "button", "name": "Email" },
                { "ref": "e3", "role": "button", "name": "Go" },
            ])
        );
        assert_eq!(answer["url"], json!("https://shop.example/"));
        assert_eq!(answer["more"], json!(0));
        assert_eq!(
            answer["viewport"]["width"],
            json!(800),
            "the main frame's viewport wins"
        );
        assert_eq!(
            routes,
            vec![
                Route::Main("e1".to_owned()),
                Route::Frame {
                    frame: 0,
                    token: "tok".to_owned(),
                    local: "e1".to_owned()
                },
                Route::Frame {
                    frame: 0,
                    token: "tok".to_owned(),
                    local: "e2".to_owned()
                },
            ]
        );
    }

    #[test]
    fn a_snapshot_lists_four_hundred_controls_at_most() {
        let many: Vec<Value> = (1..=405)
            .map(|n| control(&format!("e{n}"), "Bulk"))
            .collect();
        let main = json!({ "url": "", "title": "", "controls": many, "more": 0 });
        let (answer, routes) = merge(Some(&main), &[]);
        assert_eq!(answer["controls"].as_array().map(Vec::len), Some(400));
        assert_eq!(answer["more"], json!(5));
        assert_eq!(routes.len(), 400);
        assert_eq!(
            answer["controls"][399]["ref"],
            json!("e400"),
            "renumbered across the join"
        );
    }

    fn document(generation: u64, token: &str) -> Document {
        Document {
            generation,
            token: token.to_owned(),
        }
    }

    fn request(document: Document, serial: u64) -> Snapshot {
        Snapshot {
            document: Some(document),
            serial,
        }
    }

    fn answer(token: &str, name: &str) -> Value {
        json!({
            "url": "https://shop.example/", "title": "Shop", "token": token,
            "controls": [control("e1", name)], "more": 0,
        })
    }

    #[test]
    fn an_old_snapshot_cannot_finish_into_a_new_document() {
        let old = request(document(1, "main"), 1);
        let new = request(document(2, "main"), 1);
        let current_frames = vec!["new-frame".to_owned()];
        let error = complete_snapshot(
            &old,
            &new,
            Some(&answer("main", "Old")),
            &["old-frame".to_owned()],
            &current_frames,
            &[Some(answer("old-frame", "Old frame"))],
        )
        .unwrap_err();
        assert!(error["error"].as_str().unwrap().contains("page changed"));
        assert_eq!(current_frames, vec!["new-frame"]);
    }

    #[test]
    fn an_older_interleaved_snapshot_cannot_replace_the_new_one() {
        let document = document(1, "main");
        let old = request(document.clone(), 1);
        let new = request(document, 2);
        let completed =
            complete_snapshot(&new, &new, Some(&answer("main", "New")), &[], &[], &[]).unwrap();
        assert_eq!(completed.answer["controls"][0]["name"], json!("New"));
        assert_eq!(completed.routes, vec![Route::Main("e1".to_owned())]);
        assert!(
            complete_snapshot(&old, &new, Some(&answer("main", "Old")), &[], &[], &[]).is_err(),
            "a late finish from the older request must not install its routes"
        );
    }

    #[test]
    fn a_main_answer_must_wear_the_requested_documents_token() {
        let request = request(document(1, "main-new"), 1);
        let error = complete_snapshot(
            &request,
            &request,
            Some(&answer("main-old", "Old")),
            &[],
            &[],
            &[],
        )
        .unwrap_err();
        assert!(error["error"].as_str().unwrap().contains("page changed"));
    }

    #[test]
    fn a_stale_frame_answer_never_removes_a_different_current_frame() {
        let request = request(document(1, "main"), 1);
        let completed = complete_snapshot(
            &request,
            &request,
            Some(&answer("main", "Top")),
            &["old-frame".to_owned(), "kept-frame".to_owned()],
            &["new-frame".to_owned(), "kept-frame".to_owned()],
            &[
                Some(answer("old-frame", "Old frame")),
                Some(answer("kept-frame", "Kept frame")),
            ],
        )
        .unwrap();
        assert_eq!(completed.dropped.len(), 0);
        assert_eq!(
            completed.routes,
            vec![
                Route::Main("e1".to_owned()),
                Route::Frame {
                    frame: 1,
                    token: "kept-frame".to_owned(),
                    local: "e1".to_owned(),
                },
            ]
        );
    }

    #[test]
    fn a_missing_answer_drops_only_the_frame_the_snapshot_asked() {
        let request = request(document(1, "main"), 1);
        let completed = complete_snapshot(
            &request,
            &request,
            Some(&answer("main", "Top")),
            &["old-frame".to_owned()],
            &["old-frame".to_owned(), "new-frame".to_owned()],
            &[None],
        )
        .unwrap();
        assert_eq!(completed.dropped, vec![0]);
        assert_eq!(completed.routes, vec![Route::Main("e1".to_owned())]);
    }

    #[test]
    fn a_snapshot_hears_the_first_frames_and_a_look_at_the_page_hears_every_one() {
        let mut snapshot: Vec<usize> = Vec::new();
        let mut every: Vec<usize> = Vec::new();
        for frame in 0..40 {
            hear(&mut snapshot, true, || frame);
            hear(&mut every, false, || frame);
        }
        assert_eq!(snapshot.len(), MOST_FRAMES);
        assert_eq!(snapshot.last(), Some(&(MOST_FRAMES - 1)));
        assert_eq!(every, (0..40).collect::<Vec<usize>>());
    }

    #[test]
    fn a_frame_the_act_lost_moves_the_rest_up_and_their_answers_follow() {
        // Asked of [A, B]; by the time both answered, an act lost A: [B].
        let request = request(document(1, "main"), 1);
        let completed = complete_snapshot(
            &request,
            &request,
            Some(&answer("main", "Top")),
            &["A".to_owned(), "B".to_owned()],
            &["B".to_owned()],
            &[Some(answer("A", "Gone")), Some(answer("B", "Kept"))],
        )
        .unwrap();
        assert_eq!(completed.dropped, Vec::<usize>::new());
        assert_eq!(
            completed.answer["controls"].as_array().map(Vec::len),
            Some(2),
            "the main control and B's"
        );
        assert_eq!(completed.answer["controls"][1]["name"], json!("Kept"));
        assert_eq!(
            completed.routes,
            vec![
                Route::Main("e1".to_owned()),
                Route::Frame {
                    frame: 0,
                    token: "B".to_owned(),
                    local: "e1".to_owned(),
                },
            ],
            "B's controls route to where B stands now"
        );
    }

    #[test]
    fn a_silent_frame_is_dropped_where_it_stands_now() {
        // Asked of [A, B, C]; A went, so they stand [B, C], and B never answered.
        let request = request(document(1, "main"), 1);
        let completed = complete_snapshot(
            &request,
            &request,
            Some(&answer("main", "Top")),
            &["A".to_owned(), "B".to_owned(), "C".to_owned()],
            &["B".to_owned(), "C".to_owned()],
            &[None, None, Some(answer("C", "Kept"))],
        )
        .unwrap();
        assert_eq!(completed.dropped, vec![0], "B, at 0 now, not C");
        assert_eq!(
            completed.routes,
            vec![
                Route::Main("e1".to_owned()),
                Route::Frame {
                    frame: 0,
                    token: "C".to_owned(),
                    local: "e1".to_owned(),
                },
            ]
        );
    }

    #[test]
    fn refs_read_as_the_script_reads_them() {
        assert_eq!(ref_index("e1"), Some(0));
        assert_eq!(ref_index("@e3"), Some(2));
        assert_eq!(ref_index("e400"), Some(399));
        assert_eq!(ref_index(""), None);
        assert_eq!(ref_index("e"), None);
        assert_eq!(ref_index("e0"), None);
        assert_eq!(ref_index("x"), None);
        assert_eq!(ref_index("e12x"), None);
    }
}
