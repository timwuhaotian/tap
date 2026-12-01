//! The page's side of find (Search's `PageFind.swift`): the script in
//! `assets/js/page-find.js`, run in Tap's own content world with the word as an argument,
//! never pasted into the source. A PDF has no text the script can read; WebKit's own find
//! looks in it instead, and says only found or not.

use block2::RcBlock;
use objc2::{MainThreadMarker, MainThreadOnly, Message, runtime::AnyObject};
use objc2_foundation::{NSDictionary, NSError, NSNumber, NSString};
use objc2_web_kit::{WKFindConfiguration, WKFindResult, WKWebView};
use serde_json::Value;
use tap_core::{
    browser::TabId,
    find::{Answer, Ask},
};

use crate::{rt, web};

/// The script, verbatim from Search but for its names.
const SCRIPT: &str = include_str!("../../../assets/js/page-find.js");
/// Matches measured at a time; Safari stops counting at the same number.
const LIMIT: i64 = 1000;

/// Asks the tab's page; its answer goes back to the model.
pub fn ask(ask: &Ask) {
    let Some(web) = web::existing(ask.tab) else {
        return;
    };
    let question = ask.clone();
    run(
        &web,
        &ask.query,
        ask.match_case,
        ask.whole_words,
        ask.steps,
        ask.generation,
        move |value, web| {
            let question = question.clone();
            let answer = match value
                .as_ref()
                .and_then(|v| v.get("status"))
                .and_then(Value::as_str)
            {
                Some("ok") => {
                    let number = |key: &str| {
                        value
                            .as_ref()
                            .and_then(|v| v.get(key))
                            .and_then(Value::as_u64)
                    };
                    let count = number("count").and_then(|n| u32::try_from(n).ok());
                    let index = number("index")
                        .and_then(|n| u32::try_from(n).ok())
                        .filter(|i| *i > 0);
                    Answer {
                        count,
                        index,
                        more: value
                            .as_ref()
                            .and_then(|v| v.get("more"))
                            .and_then(Value::as_bool)
                            .unwrap_or(false),
                        found: count.unwrap_or(0) > 0,
                        native: false,
                        available: true,
                    }
                }
                // A PDF: WebKit's own find, unless whole words were asked for, which it can't.
                Some("pdf") if !question.whole_words => {
                    native(web, &question);
                    return;
                }
                Some("stale") => return,
                _ => Answer::default(),
            };
            rt::dispatch(move |browser| browser.find_answered(&question, answer));
        },
    );
}

/// Takes the highlights off the tab's page and gives back its own selection.
pub fn clear(tab: TabId, generation: u64) {
    let Some(web) = web::existing(tab) else {
        return;
    };
    run(&web, "", false, false, 0, generation, |_, _| {});
}

fn run(
    web: &WKWebView,
    query: &str,
    match_case: bool,
    whole_words: bool,
    steps: i32,
    generation: u64,
    then: impl Fn(Option<Value>, &WKWebView) + 'static,
) {
    // The script's own answer is an object; turned into JSON on the way out, it is read
    // here without walking Objective-C dictionaries.
    let body =
        format!("const run = async () => {{\n{SCRIPT}\n}};\nreturn JSON.stringify(await run());");
    let keys = [
        "query",
        "matchCase",
        "wholeWords",
        "steps",
        "limit",
        "generation",
    ]
    .map(NSString::from_str);
    let text = NSString::from_str(query);
    let numbers = [
        NSNumber::new_bool(match_case),
        NSNumber::new_bool(whole_words),
        NSNumber::new_i32(steps),
        NSNumber::new_i64(LIMIT),
        NSNumber::new_u64(generation),
    ];
    let key_refs: Vec<&NSString> = keys.iter().map(|k| &**k).collect();
    let mut value_refs: Vec<&AnyObject> = vec![text.as_ref()];
    value_refs.extend(numbers.iter().map(|n| -> &AnyObject { n.as_ref() }));
    let arguments = NSDictionary::from_slices(&key_refs, &value_refs);
    let held = web.retain();
    let block = RcBlock::new(move |value: *mut AnyObject, _error: *mut NSError| {
        // SAFETY: WebKit hands a valid object or null, for the call's length.
        let value = unsafe { value.as_ref() };
        let text = value
            .and_then(|v| v.downcast_ref::<NSString>())
            .map(ToString::to_string);
        then(text.and_then(|t| serde_json::from_str(&t).ok()), &held);
    });
    // SAFETY: a live web view, a script body, arguments of the types it reads, and a
    // block that outlives the call.
    unsafe {
        web.callAsyncJavaScript_arguments_inFrame_inContentWorld_completionHandler(
            &NSString::from_str(&body),
            Some(&arguments),
            None,
            &web::world(MainThreadMarker::from(web)),
            Some(&block),
        );
    }
}

/// WebKit's own find, for a PDF: found or not, round from the end, no count.
fn native(web: &WKWebView, ask: &Ask) {
    let mtm = MainThreadMarker::from(web);
    // SAFETY: a fresh configuration with plain setters.
    let configuration = unsafe {
        let configuration = WKFindConfiguration::init(WKFindConfiguration::alloc(mtm));
        configuration.setBackwards(ask.steps < 0);
        configuration.setCaseSensitive(ask.match_case);
        configuration.setWraps(true);
        configuration
    };
    let question = ask.clone();
    let block = RcBlock::new(move |result: std::ptr::NonNull<WKFindResult>| {
        // SAFETY: WebKit hands a valid result for the call's length.
        let found = unsafe { result.as_ref().matchFound() };
        let answer = Answer {
            found,
            native: true,
            available: true,
            ..Answer::default()
        };
        let question = question.clone();
        rt::dispatch(move |browser| browser.find_answered(&question, answer));
    });
    // SAFETY: a live web view, the word, a configuration and a block outliving the call.
    unsafe {
        web.findString_withConfiguration_completionHandler(
            &NSString::from_str(&ask.query),
            Some(&configuration),
            &block,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[allow(clippy::too_many_lines)] // one executable end-to-end fixture
    fn navigation_repaints_only_current_and_new_matches() {
        let fixture = r"
const assert = require('node:assert/strict');
const vm = require('node:vm');

function makePage(text) {
  const counts = {
    allAdd: 0, allClear: 0, currentAdd: 0, currentClear: 0, textReads: 0
  };
  class Highlight extends Set {
    add(range) {
      counts[this.priority === 1 ? 'currentAdd' : 'allAdd']++;
      return super.add(range);
    }
    clear() {
      counts[this.priority === 1 ? 'currentClear' : 'allClear']++;
      super.clear();
    }
  }
  class StyleSheet { replaceSync() {} }
  class Observer {
    constructor(callback) { this.callback = callback; this.records = []; }
    observe() {}
    disconnect() {}
    takeRecords() { const records = this.records; this.records = []; return records; }
  }
  class Range {
    setStart(node, offset) { this.startContainer = node; this.startOffset = offset; }
    setEnd(node, offset) { this.endContainer = node; this.endOffset = offset; }
    getClientRects() { return [{ width: 1, height: 1 }]; }
    getBoundingClientRect() { return { top: 10, bottom: 20, left: 10, right: 20 }; }
    compareBoundaryPoints(edge, other) {
      const left = edge === 0 ? this.startOffset : this.endOffset;
      const right = edge === 0 ? other.startOffset : other.endOffset;
      return left === right ? 0 : left < right ? -1 : 1;
    }
    cloneRange() {
      const copy = new Range();
      copy.setStart(this.startContainer, this.startOffset);
      copy.setEnd(this.endContainer, this.endOffset);
      return copy;
    }
  }

  const documentElement = { nodeType: 1, localName: 'html' };
  const textNode = {
    nodeType: 3,
    parentElement: null,
    get nodeValue() { counts.textReads++; return text; }
  };
  const body = {
    nodeType: 1,
    localName: 'body',
    hidden: false,
    parentElement: documentElement,
    firstChild: textNode,
    hasAttribute: () => false,
    getAttribute: () => null
  };
  textNode.parentElement = body;
  const selection = {
    rangeCount: 0,
    ranges: [],
    removeAllRanges() { this.ranges = []; this.rangeCount = 0; },
    addRange(range) { this.ranges = [range]; this.rangeCount = 1; },
    getRangeAt(index) { return this.ranges[index]; }
  };
  const document = {
    contentType: 'text/html',
    documentElement,
    body,
    adoptedStyleSheets: [],
    scrollingElement: { scrollTop: 0, scrollLeft: 0 },
    createRange: () => new Range()
  };
  const window = {
    document,
    frames: [],
    Highlight,
    CSSStyleSheet: StyleSheet,
    MutationObserver: Observer,
    CSS: { highlights: new Map() },
    innerHeight: 1000,
    innerWidth: 1000,
    frameElement: null,
    getComputedStyle: () => ({
      display: 'block', visibility: 'visible', opacity: '1', overflowY: '', overflowX: ''
    }),
    getSelection: () => selection
  };
  window.parent = window;
  document.defaultView = window;
  const context = vm.createContext({
    document, window, Highlight,
    query: 'tap', matchCase: false, wholeWords: false, steps: 0, limit: 1000, generation: 1
  });
  async function ask(options = {}) {
    for (const [key, value] of Object.entries(options)) context[key] = value;
    return vm.runInContext(`(async () => {\n${pageFindSource}\n})()`, context);
  }
  return {
    ask, counts, window,
    state: () => vm.runInContext('globalThis.__tapPageFindState_v2', context)
  };
}

(async () => {
  const page = makePage('tap tap tap');
  const highlights = () => page.state().highlights.get(page.window);
  let result = await page.ask();
  assert.equal(result.count, 3);
  assert.equal(result.index, 1);
  assert.equal(page.counts.textReads, 1);
  assert.equal(page.counts.allAdd, 3);
  assert.equal(page.counts.allClear, 0);
  assert.equal(highlights().all.size, 3);
  assert.equal([...highlights().current][0].startOffset, 0);

  result = await page.ask({ steps: 1 });
  assert.equal(result.count, 3);
  assert.equal(result.index, 2);
  assert.equal(page.counts.textReads, 1, 'Next does not rebuild the DOM runs');
  assert.equal(page.counts.allAdd, 3, 'Next does not add every match again');
  assert.equal(page.counts.allClear, 0, 'Next does not clear every match');
  assert.equal(page.counts.currentClear, 1);
  assert.equal(page.counts.currentAdd, 2);
  assert.equal(highlights().all.size, 3);
  assert.equal([...highlights().current][0].startOffset, 4);

  result = await page.ask({ steps: -1 });
  assert.equal(result.index, 1);
  assert.equal(page.counts.allAdd, 3, 'Previous leaves the match highlight alone');
  assert.equal(page.counts.allClear, 0);
  assert.equal([...highlights().current][0].startOffset, 0);

  result = await page.ask({ steps: 0, query: 'Tap' });
  assert.equal(result.index, 1);
  assert.equal(page.counts.textReads, 1, 'a spec change reuses clean DOM runs');
  assert.equal(page.counts.allClear, 1, 'a changed query fully repaints');
  assert.equal(page.counts.allAdd, 6);
  assert.equal(highlights().all.size, 3);

  page.state().observers[0].records.push({ type: 'characterData' });
  result = await page.ask({ steps: 1 });
  assert.equal(result.index, 2);
  assert.equal(page.counts.textReads, 2, 'a DOM change rebuilds the runs');
  assert.equal(page.counts.allClear, 2, 'a rebuilt result fully repaints');
  assert.equal(page.counts.allAdd, 9);
  assert.equal(highlights().all.size, 3);
  assert.equal([...highlights().current][0].startOffset, 4);

  result = await page.ask({ query: '', steps: 0, generation: 2 });
  assert.equal(result.count, 0);
  assert.equal(page.counts.allClear, 3, 'close clears all matches');
  assert.equal(highlights().all.size, 0);
  assert.equal(highlights().current.size, 0);
  assert.equal(page.state().matches.length, 0);

  const lazy = makePage('tap tap tap');
  result = await lazy.ask({ limit: 2 });
  assert.equal(result.count, 2);
  assert.equal(result.more, true);
  assert.equal(lazy.counts.allAdd, 2);
  result = await lazy.ask({ steps: 1 });
  assert.equal(result.index, 2);
  assert.equal(lazy.counts.allAdd, 2);
  result = await lazy.ask({ steps: 1 });
  assert.equal(result.count, 3);
  assert.equal(result.index, 3);
  assert.equal(lazy.counts.allClear, 0, 'lazy collection does not repaint old matches');
  assert.equal(lazy.counts.allAdd, 3, 'only the newly collected match is painted');
  assert.equal(lazy.state().highlights.get(lazy.window).all.size, 3);

  // The page drops the sheet and the names between two steps: the next one
  // puts them back without clearing or adding the ranges again.
  const wiped = makePage('tap tap tap');
  result = await wiped.ask();
  assert.equal(result.count, 3);
  wiped.window.document.adoptedStyleSheets = [];
  wiped.window.CSS.highlights.clear();
  result = await wiped.ask({ steps: 1 });
  assert.equal(result.index, 2);
  assert.equal(wiped.counts.textReads, 1, 'a wiped registration does not rebuild the runs');
  assert.equal(wiped.counts.allClear, 0, 'the matches are not cleared');
  assert.equal(wiped.counts.allAdd, 3, 'the matches are not added again');
  const restored = wiped.state().highlights.get(wiped.window);
  assert.ok(wiped.window.document.adoptedStyleSheets.includes(restored.sheet));
  assert.equal(wiped.window.CSS.highlights.get('tap-find-match'), restored.all);
  assert.equal(wiped.window.CSS.highlights.get('tap-find-current'), restored.current);
  assert.equal(restored.all.size, 3);
  assert.equal([...restored.current][0].startOffset, 4);

  // A page that installs its own sheet and its own highlight under the name
  // keeps its sheet, and the name comes back to the matches.
  const own = new wiped.window.CSSStyleSheet();
  wiped.window.document.adoptedStyleSheets = [own];
  wiped.window.CSS.highlights.set('tap-find-match', new wiped.window.Highlight());
  result = await wiped.ask({ steps: -1 });
  assert.equal(result.index, 1);
  const sheets = wiped.window.document.adoptedStyleSheets;
  assert.equal(sheets.length, 2, 'the page keeps its own sheet, and Tap adds its own after it');
  assert.equal(sheets[0], own);
  assert.equal(sheets[1], restored.sheet);
  assert.equal(wiped.window.CSS.highlights.get('tap-find-match'), restored.all);
  assert.equal(wiped.counts.allClear, 0, 'Previous leaves the match highlight alone');
  assert.equal(wiped.counts.allAdd, 3);
  assert.equal(restored.all.size, 3);
})().catch(error => { console.error(error); process.exitCode = 1; });
";
        let script = format!(
            "const pageFindSource = {};\n{fixture}",
            serde_json::to_string(SCRIPT).unwrap()
        );
        let output = std::process::Command::new("node")
            .arg("-e")
            .arg(script)
            .output()
            .expect("run the page-find JavaScript fixture");
        assert!(
            output.status.success(),
            "stdout:\n{}\nstderr:\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }
}
