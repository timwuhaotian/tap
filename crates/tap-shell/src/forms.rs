//! What a page says about its sign-in (Search's `Forms.swift` and the sign-in half of
//! `Tab.swift`): where the caret is when it is in a sign-in box, so the accounts kept
//! for the site can hang from it, and when a name and password have just been sent, so
//! the password can be offered a place in the keychain.
//!
//! The script (`forms.js`) is based on Search's, in Tap's own content world and the
//! main frame only, where a page can't see or replace it. Filling
//! goes through the field's own setter and fires the events a keystroke would.
//!
//! Whether a sign-in worked is only known afterwards: a page that comes back without a
//! password box took it, one that still has the box refused it, and only the first is
//! worth remembering.

use std::{
    cell::RefCell,
    collections::HashMap,
    time::{Duration, Instant},
};

use objc2::{
    MainThreadMarker, MainThreadOnly, define_class, msg_send,
    rc::Retained,
    runtime::{NSObject, NSObjectProtocol, ProtocolObject},
};
use objc2_foundation::{NSRect, NSString};
use objc2_web_kit::{WKScriptMessage, WKScriptMessageHandler, WKUserContentController, WKWebView};
use serde_json::Value;
use tap_core::{browser::TabId, fnd::Url};

use crate::{prefs, signin, vault, web};

/// The script, run at each document's end in Tap's world, main frame only.
pub const SCRIPT: &str = include_str!("forms.js");
/// The name the script posts to.
const HANDLER: &str = "tapForms";

/// A sign-in sent and not yet judged: held this long at most.
const HELD: Duration = Duration::from_secs(45);
/// A name sent on a first step, for the password page after it.
const NAMED: Duration = Duration::from_secs(300);

struct Sent {
    host: String,
    user: String,
    password: String,
    clear: bool,
    at: Instant,
}

struct Named {
    site: String,
    user: String,
    at: Instant,
}

/// What one tab's page has said, in memory only, never written down.
#[derive(Default)]
struct Held {
    sent: Option<Sent>,
    named: Option<Named>,
}

thread_local! {
    static HELD_BY_TAB: RefCell<HashMap<TabId, Held>> = RefCell::new(HashMap::new());
}

define_class!(
    /// Hears the form script: one for every page, as Search's `FormRelay`.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "TapFormRelay"]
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

/// Puts the relay on the controller every page shares. Once, as the configuration is
/// made: WebKit refuses a second handler of the same name.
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

/// The page's scheme and host, lower case.
pub fn page(web: &WKWebView) -> Option<(String, String)> {
    let url = Url::parse(&web::url_of(web)?)?;
    Some((url.scheme()?.to_lowercase(), url.host()?.to_lowercase()))
}

fn bare(host: &str) -> String {
    host.strip_prefix("www.").unwrap_or(host).to_owned()
}

fn received(message: &WKScriptMessage) {
    // SAFETY: plain property reads on a message WebKit hands over for the call's length.
    let (body, web) = unsafe { (message.body(), message.webView()) };
    let Some(web) = web else { return };
    let Some(tab) = web::tab_of(&web) else { return };
    let Some(body) = prefs::to_json(&body) else {
        return;
    };
    let text = |key: &str| body[key].as_str().unwrap_or_default().to_owned();
    match body["kind"].as_str() {
        Some("form") => signin::autofill(tab, &web),
        Some("submit") => sent(tab, &web, &text("user"), &text("password")),
        Some("name") => gave_name(tab, &web, &text("user")),
        Some("settled") => settle(tab, false),
        Some("reading") => {
            if let (Some(y), Some(ceiling)) = (body["y"].as_f64(), body["max"].as_f64()) {
                crate::strip::page_read(tab, y, ceiling);
            }
        }
        Some("focus") => {
            let rect = body["rect"].as_object().and_then(|r| {
                Some(NSRect::new(
                    objc2_foundation::NSPoint::new(r.get("x")?.as_f64()?, r.get("y")?.as_f64()?),
                    objc2_foundation::NSSize::new(r.get("w")?.as_f64()?, r.get("h")?.as_f64()?),
                ))
            });
            let flag = |key: &str, or: bool| body[key].as_bool().unwrap_or(or);
            signin::field(
                tab,
                &web,
                rect,
                flag("passwords", true),
                flag("name", false),
                flag("wide", true),
            );
        }
        _ => {}
    }
}

/// The name a first step was sent with, for the page after it, which asks for the
/// password alone: a password saved without its name is half a login. This tab only, a
/// few minutes, and only for the same site.
fn gave_name(tab: TabId, web: &WKWebView, user: &str) {
    let Some((_, host)) = page(web) else { return };
    if user.is_empty() || user.chars().count() > 256 {
        return;
    }
    HELD_BY_TAB.with_borrow_mut(|held| {
        held.entry(tab).or_default().named = Some(Named {
            site: vault::registrable(&host),
            user: user.to_owned(),
            at: Instant::now(),
        });
    });
}

/// The name sent on the step before, if it was this site's and recent.
pub fn given_name(tab: TabId, host: &str) -> Option<String> {
    let site = vault::registrable(host);
    HELD_BY_TAB.with_borrow(|held| {
        let named = held.get(&tab)?.named.as_ref()?;
        (named.at.elapsed() < NAMED && named.site == site).then(|| named.user.clone())
    })
}

/// A name and password the page has just sent: held, not yet offered. The host now,
/// while the page is still the sign-in page: a moment later it may be somewhere else
/// entirely, and that is not where the password belongs.
fn sent(tab: TabId, web: &WKWebView, user: &str, password: &str) {
    let Some((scheme, host)) = page(web) else {
        return;
    };
    let user = if user.is_empty() {
        given_name(tab, &host).unwrap_or_default()
    } else {
        user.to_owned()
    };
    HELD_BY_TAB.with_borrow_mut(|held| {
        held.entry(tab).or_default().sent = Some(Sent {
            host: bare(&host),
            user,
            password: password.to_owned(),
            clear: scheme == "http",
            at: Instant::now(),
        });
    });
}

/// A new document has come in: did a sign-in sent before it take? Nothing of the page's
/// own reads changes here: `signin::committed` was the document's boundary.
pub fn page_finished(tab: TabId) {
    settle(tab, true);
}

/// The page has moved on — a new document, or the sign-in boxes gone. If a password went
/// out recently and there is no longer a box for it, that is a sign-in that took.
///
/// A new document is judged at once. Boxes a page removed by itself are given a moment
/// first: a sign-in built into the page closes its form the instant you press the button
/// and puts it back if the server says no, and offering in between is offering a
/// password that may be wrong.
fn settle(tab: TabId, navigated: bool) {
    let stamp = HELD_BY_TAB.with_borrow_mut(|held| {
        let entry = held.get_mut(&tab)?;
        let sent = entry.sent.as_ref()?;
        if sent.at.elapsed() > HELD {
            entry.sent = None;
            return None;
        }
        Some(sent.at)
    });
    let Some(stamp) = stamp else { return };
    if !navigated {
        let later = dispatch2::DispatchTime::NOW.time(1_500_000_000);
        let _ = dispatch2::DispatchQueue::main().after(later, move || {
            // Only if nothing newer went out in the meantime.
            let same = HELD_BY_TAB.with_borrow(|held| {
                held.get(&tab)
                    .and_then(|h| h.sent.as_ref())
                    .is_some_and(|s| s.at == stamp)
            });
            if same {
                settle(tab, true);
            }
        });
        return;
    }
    let Some(web) = web::existing(tab) else {
        return;
    };
    web::evaluate_in_world(
        &web,
        "!!(window.__tapForms && window.__tapForms.hasPassword())",
        move |still| {
            if let Some(sent) = judged(tab, stamp, still.as_ref()) {
                signin::credentials(tab, sent.host, sent.user, sent.password, sent.clear);
            }
        },
    );
}

fn judged(tab: TabId, stamp: Instant, still: Option<&Value>) -> Option<Sent> {
    // Only an explicit answer for the same submission judges it. An old answer, a box
    // still present, or a failed evaluation leaves the newer or unresolved attempt held.
    if still != Some(&Value::Bool(false)) {
        return None;
    }
    HELD_BY_TAB.with_borrow_mut(|held| {
        let entry = held.get_mut(&tab)?;
        if entry.sent.as_ref().is_none_or(|sent| sent.at != stamp) {
            return None;
        }
        entry.named = None;
        entry.sent.take()
    })
}

/// A tab gone: what it held goes with it.
pub fn forget_tab(tab: TabId) {
    HELD_BY_TAB.with_borrow_mut(|held| held.remove(&tab));
    signin::forget_tab(tab);
}

/// Puts a remembered name and password where a person would have typed them, if the
/// page is still on `scheme` and `host` when the script runs: a document that changed
/// since gets nothing. `done` hears whether the boxes were there.
pub fn fill(
    web: &WKWebView,
    user: &str,
    password: Option<&str>,
    scheme: &str,
    host: &str,
    done: impl Fn(bool) + 'static,
) {
    let body = match password {
        Some(_) => {
            "location.protocol === scheme + ':' && location.hostname.toLowerCase() === host \
             && !!(window.__tapForms && window.__tapForms.fill(user, password))"
        }
        // A first step: the name alone, the password waits for its page.
        None => {
            "location.protocol === scheme + ':' && location.hostname.toLowerCase() === host \
             && !!(window.__tapForms && window.__tapForms.name(user))"
        }
    };
    let mut arguments = vec![("user", user), ("scheme", scheme), ("host", host)];
    if let Some(password) = password {
        arguments.push(("password", password));
    }
    web::call_in_world(web, body, &arguments, move |answer| {
        done(answer == Some(Value::Bool(true)));
    });
}

/// A remembered password put in on its own when the form is found, if the page is
/// still on `scheme` and `host` when the script runs. The script fills only empty
/// boxes, so a page typed into since gets nothing either. `done` hears whether the
/// boxes took it.
pub fn autofill(
    web: &WKWebView,
    user: &str,
    password: &str,
    scheme: &str,
    host: &str,
    done: impl Fn(bool) + 'static,
) {
    let body = "location.protocol === scheme + ':' && location.hostname.toLowerCase() === host \
     && !!(window.__tapForms && window.__tapForms.autofill(user, password))";
    let arguments = vec![
        ("user", user),
        ("password", password),
        ("scheme", scheme),
        ("host", host),
    ];
    web::call_in_world(web, body, &arguments, move |answer| {
        done(answer == Some(Value::Bool(true)));
    });
}

#[cfg(test)]
mod tests {
    use std::process::Command;

    use serde_json::Value;

    use super::*;

    fn hold(tab: TabId, user: &str) -> Instant {
        let at = Instant::now();
        HELD_BY_TAB.with_borrow_mut(|held| {
            held.insert(
                tab,
                Held {
                    sent: Some(Sent {
                        host: "example.com".to_owned(),
                        user: user.to_owned(),
                        password: user.to_owned(),
                        clear: false,
                        at,
                    }),
                    named: Some(Named {
                        site: "example.com".to_owned(),
                        user: user.to_owned(),
                        at,
                    }),
                },
            );
        });
        at
    }

    fn current(tab: TabId) -> Option<String> {
        HELD_BY_TAB.with_borrow(|held| {
            held.get(&tab)
                .and_then(|h| h.sent.as_ref())
                .map(|s| s.user.clone())
        })
    }

    #[test]
    fn only_the_same_explicitly_absent_password_spends_a_submission() {
        let tab = TabId(987_654);
        let first = hold(tab, "first");
        let second = hold(tab, "second");

        for answer in [
            Some(Value::Bool(false)),
            Some(Value::Bool(true)),
            None,
            Some(Value::Null),
        ] {
            assert!(judged(tab, first, answer.as_ref()).is_none());
            assert_eq!(current(tab).as_deref(), Some("second"));
            assert!(
                HELD_BY_TAB.with_borrow(|held| held.get(&tab).is_some_and(|h| h.named.is_some()))
            );
        }
        for answer in [Some(Value::Bool(true)), None, Some(Value::Null)] {
            assert!(judged(tab, second, answer.as_ref()).is_none());
            assert_eq!(current(tab).as_deref(), Some("second"));
            assert!(
                HELD_BY_TAB.with_borrow(|held| held.get(&tab).is_some_and(|h| h.named.is_some()))
            );
        }

        let sent = judged(tab, second, Some(&Value::Bool(false)));
        assert_eq!(sent.map(|s| s.user).as_deref(), Some("second"));
        assert_eq!(current(tab), None);
        assert!(HELD_BY_TAB.with_borrow(|held| held.get(&tab).is_some_and(|h| h.named.is_none())));
        assert!(judged(tab, second, Some(&Value::Bool(false))).is_none());
    }

    fn section(start: &str, end: &str) -> &'static str {
        let Some(from) = SCRIPT.find(start) else {
            panic!("missing script section start: {start}")
        };
        let to = match SCRIPT[from..].find(end) {
            Some(at) => from + at,
            None => panic!("missing script section end: {end}"),
        };
        &SCRIPT[from..to]
    }

    #[test]
    #[allow(clippy::too_many_lines)] // one executable end-to-end fixture
    fn mutations_only_look_for_relevant_password_changes() {
        let mut source = String::from(
            r#"
var fullScans = 0, localChecks = 0, now = 0, nextTimer = 1;
var timers = [], records = [], messages = [], observer = null;
function assert(condition, message) { if (!condition) throw new Error(message); }
function Element(tag, type) {
  this.nodeType = 1;
  this.tagName = tag.toUpperCase();
  this.type = type || 'text';
  this.children = [];
  this.parentNode = null;
}
Element.prototype.getBoundingClientRect = function () { return { width: 10, height: 10 }; };
Element.prototype.matches = function (selector) {
  assert(selector === 'input[type="password"]', 'unexpected selector ' + selector);
  return this.tagName === 'INPUT' && this.type.toLowerCase() === 'password';
};
Element.prototype.querySelector = function (selector) {
  localChecks++;
  function find(node) {
    for (var i = 0; i < node.children.length; i++) {
      var child = node.children[i];
      if (child.matches(selector)) return child;
      var found = find(child);
      if (found) return found;
    }
    return null;
  }
  return find(this);
};
Element.prototype.contains = function (node) {
  for (var at = node; at; at = at.parentNode) if (at === this) return true;
  return false;
};
Element.prototype.appendChild = function (node) {
  if (node.parentNode) node.parentNode.removeChild(node);
  node.parentNode = this;
  this.children.push(node);
  records.push({ addedNodes: [node], removedNodes: [] });
};
Element.prototype.removeChild = function (node) {
  var at = this.children.indexOf(node);
  assert(at >= 0, 'removed a node from the wrong parent');
  this.children.splice(at, 1);
  node.parentNode = null;
  records.push({ addedNodes: [], removedNodes: [node] });
};
var root = new Element('html'), body = new Element('body');
var right = new Element('div'), noise = new Element('div');
root.appendChild(body); body.appendChild(right); body.appendChild(noise);
var document = {
  documentElement: root,
  readyState: 'complete',
  querySelectorAll: function (selector) {
    fullScans++;
    var found = [];
    function walk(node) {
      if (node.matches(selector)) found.push(node);
      for (var i = 0; i < node.children.length; i++) walk(node.children[i]);
    }
    walk(root);
    return found;
  }
};
var window = {
  addEventListener: function () {},
  webkit: { messageHandlers: { tapForms: { postMessage: function (message) { messages.push(message); } } } }
};
function setTimeout(fn, delay) {
  var id = nextTimer++;
  timers.push({ id: id, fn: fn, delay: delay, at: now + delay, cancelled: false });
  return id;
}
function clearTimeout(id) {
  for (var i = 0; i < timers.length; i++) if (timers[i].id === id) timers[i].cancelled = true;
}
function advance(ms) {
  var target = now + ms;
  while (true) {
    var next = -1;
    for (var i = 0; i < timers.length; i++) {
      if (!timers[i].cancelled && timers[i].at <= target &&
          (next < 0 || timers[i].at < timers[next].at)) next = i;
    }
    if (next < 0) break;
    var timer = timers[next];
    timers.splice(next, 1);
    now = timer.at;
    timer.fn();
  }
  now = target;
}
function MutationObserver(callback) { observer = this; this.callback = callback; }
MutationObserver.prototype.observe = function () {};
function flushMutations() { var batch = records; records = []; observer.callback(batch); }
function pendingLooks() {
  return timers.filter(function (timer) { return !timer.cancelled && timer.delay === 250; }).length;
}
function settled() { return messages.filter(function (message) { return message.kind === 'settled'; }).length; }
function pendingSettles() {
  return timers.filter(function (timer) { return !timer.cancelled && timer.delay === 400; }).length;
}
"#,
        );
        source.push_str(section(
            "  // The first visible password box.",
            "  // The password box, and the last box before it",
        ));
        source.push_str(section("  var told = false;", "  // Whether the caret"));
        source.push_str(
            r"
// Ignore the load probes and the DOM assembled above.
timers = []; records = []; messages = []; fullScans = 0; localChecks = 0; now = 0;

// Continuous unrelated DOM work never schedules a full-page password query.
for (var i = 0; i < 100; i++) {
  noise.appendChild(new Element('span'));
  flushMutations();
}
assert(fullScans === 0, 'unrelated mutations scanned the page');
assert(pendingLooks() === 0, 'unrelated mutations scheduled a look');

// A nested password insertion is found, coalesced for 250ms, and announced once.
var wrapper = new Element('div'), inner = new Element('div');
var password = new Element('input', 'password');
inner.appendChild(password); wrapper.appendChild(inner); records = [];
body.appendChild(wrapper); flushMutations();
assert(fullScans === 0, 'insertion looked before its batch');
assert(pendingLooks() === 1, 'password insertion did not schedule a look');
var direct = new Element('input', 'password');
noise.appendChild(direct); flushMutations();
noise.removeChild(direct); flushMutations();
assert(pendingLooks() === 1, 'relevant records were not coalesced');
advance(249);
assert(fullScans === 0, 'the 250ms batch ran early');
advance(1);
assert(fullScans === 1, 'password insertion was not found');
assert(messages.filter(function (m) { return m.kind === 'form'; }).length === 1, 'form was not announced');

// Unrelated work remains free even while a password is tracked.
for (var j = 0; j < 100; j++) {
  noise.appendChild(new Element('span'));
  flushMutations();
}
assert(fullScans === 1, 'tracked password caused unrelated full-page scans');
assert(pendingLooks() === 0, 'tracked password caused unrelated looks');

// A move is one batch: its removal cannot announce a false successful sign-in.
fullScans = 0;
right.appendChild(wrapper); flushMutations();
assert(pendingLooks() === 1, 'move did not schedule exactly one look');
advance(250);
assert(fullScans === 1, 'move was not coalesced into one scan');
assert(settled() === 0, 'moving a password announced success');

// Deletion waits 250ms, then keeps the existing 400ms settling delay.
fullScans = 0;
right.removeChild(wrapper); flushMutations(); advance(250);
assert(fullScans === 1, 'deletion did not look once');
advance(399);
assert(settled() === 0, 'deletion settled early');
advance(1);
assert(fullScans === 2, 'settling did not recheck the page');
assert(settled() === 1, 'deletion did not settle');

// A password inserted during the settling delay cancels the old verdict.
body.appendChild(wrapper); flushMutations(); advance(250);
body.removeChild(wrapper); flushMutations(); advance(250);
var beforeRace = settled();
body.appendChild(wrapper); flushMutations(); advance(150);
assert(settled() === beforeRace, 'replacement password raced with the old look');
advance(250);
assert(settled() === beforeRace, 'replacement password did not cancel settling');

// Even if its type changed first, removing the tracked box still schedules a look.
password.type = 'text';
body.removeChild(wrapper); flushMutations();
assert(pendingLooks() === 1, 'tracked password removal was missed');

// A box back while a going-away is settling drops that settling at once, and
// the last change of a run is what is settled, a full debounce after it.
advance(250);  // the look the last step scheduled
timers = []; messages = []; fullScans = 0;
password.type = 'password';
body.appendChild(wrapper); flushMutations(); advance(250);
assert(fullScans === 1 && settled() === 0, 'a box back was settled');
body.removeChild(wrapper); flushMutations(); advance(250);
assert(fullScans === 2 && pendingSettles() === 1, 'going-away did not settle');
advance(350);
// 50 ms before that settling fires, the box comes back: dropped at once. Ten ms
// later it goes again, and the quarter second starts over from there.
body.appendChild(wrapper); flushMutations();
assert(pendingSettles() === 0, 'a box back left the old settling armed');
assert(pendingLooks() === 1, 'a box back did not schedule a look');
advance(10);
body.removeChild(wrapper); flushMutations();
assert(pendingSettles() === 0, 'a second going-away left the old settling armed');
advance(40);
assert(fullScans === 2 && settled() === 0, 'the old settling fired');
advance(209);
assert(fullScans === 2, 'a look ran before its debounce');
advance(1);
assert(fullScans === 3 && pendingSettles() === 1, 'the last going-away was not looked at');
advance(399);
assert(settled() === 0, 'the last going-away settled early');
advance(1);
assert(fullScans === 4 && settled() === 1, 'the last going-away did not settle');
print('forms observer tests passed');
",
        );
        let output = match Command::new(
            "/System/Library/Frameworks/JavaScriptCore.framework/Versions/Current/Helpers/jsc",
        )
        .args(["-e", &source])
        .output()
        {
            Ok(output) => output,
            Err(error) => panic!("could not run JavaScriptCore: {error}"),
        };
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success() && stdout.contains("forms observer tests passed"),
            "stdout: {stdout}\nstderr: {stderr}"
        );
    }
}
