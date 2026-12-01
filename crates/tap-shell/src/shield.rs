//! The ad and tracker blocker (Search's `Shield.swift` and `YouTubeAds.swift`): one
//! content rule list compiled once by `WKContentRuleListStore`, enforced inside
//! WebKit's networking before a request is made, plus two small YouTube scripts
//! because YouTube announces its ads in the player's own data rather than fetching
//! them from an ad server a rule list can name.
//!
//! One rule list rides on the shared content controller. Paused sites are exclusions
//! in those rules, so one tab navigating never switches Shield off in another tab.

use std::{cell::RefCell, rc::Rc};

use block2::RcBlock;
use objc2::{MainThreadMarker, Message, rc::Retained};
use objc2_foundation::{NSError, NSString};
use objc2_web_kit::{WKContentRuleList, WKContentRuleListStore, WKUserContentController};

thread_local! {
    static STATE: RefCell<State> = RefCell::new(State::default());
}

#[derive(Default)]
struct State {
    /// The compiled list, once WebKit has made it.
    list: Option<Retained<WKContentRuleList>>,
    /// Compiling was asked for and hasn't answered yet.
    compiling: bool,
    /// Settings › Privacy › Block ads and trackers.
    on: bool,
    /// Sites Shield is off for, as [`host_key`]s (lower case, no `www.`), made so
    /// once in [`set`] rather than at every navigation of every page.
    paused: Vec<String>,
    /// Told once the list lands, so pages opened meanwhile get it.
    ready: Option<Rc<dyn Fn()>>,
    /// The paused-site revision desired, and the one in `list`. A paused-site change
    /// recompiles even though WebKit's list identifier stays the same.
    revision: u64,
    compiled: u64,
    /// The controller last tuned and what it was tuned to: most navigations repeat
    /// it, and each repeat had the pages' shared controller drop and re-take the
    /// same list. The controller is held so its identity can't be recycled.
    tuned: Option<(Retained<WKUserContentController>, bool)>,
}

/// What Settings says, kept here so a page tuned at navigation time and a script
/// rebuilt at settings time agree.
pub fn set(on: bool, paused: &[String]) {
    let paused: Vec<String> = paused.iter().map(|site| host_key(site)).collect();
    STATE.with_borrow_mut(|state| {
        state.on = on;
        if state.paused != paused {
            state.paused = paused;
            state.revision += 1;
        }
    });
}

/// A paused site includes its `www.` and other subdomains.
fn host_matches(host: &str, paused: &str) -> bool {
    host == paused
        || (host.len() > paused.len()
            && host.ends_with(paused)
            && host.as_bytes()[host.len() - paused.len() - 1] == b'.')
}

/// A host as sites are kept: lower case, no `www.`.
#[must_use]
pub fn host_key(host: &str) -> String {
    let mut host = host.to_lowercase();
    if host.starts_with("www.") {
        host.replace_range(..4, "");
    }
    host
}

/// Compiles the current paused-site revision; `ready` runs when it lands (or at
/// once if that revision already has), so the caller can tune the pages that are open.
pub fn compile(mtm: MainThreadMarker, ready: impl Fn() + 'static) {
    compile_shared(mtm, Rc::new(ready));
}

fn compile_shared(mtm: MainThreadMarker, ready: Rc<dyn Fn()>) {
    let (already, compiling) = STATE.with_borrow(|state| {
        (
            state.list.is_some() && state.compiled == state.revision,
            state.compiling,
        )
    });
    if already {
        ready();
        return;
    }
    if compiling {
        STATE.with_borrow_mut(|state| state.ready = Some(ready));
        return;
    }
    // SAFETY: WebKit's own store on the main thread; the block runs on the main queue
    // and only keeps what it is handed for the call.
    let Some(store) = (unsafe { WKContentRuleListStore::defaultStore(mtm) }) else {
        return;
    };
    let (revision, rules) = STATE.with_borrow_mut(|state| {
        state.compiling = true;
        state.ready = Some(ready);
        (state.revision, rules_json_for(&state.paused))
    });
    let done = RcBlock::new(move |list: *mut WKContentRuleList, _error: *mut NSError| {
        // SAFETY: WebKit hands the compiled list it made, retained for the receiver.
        let list = unsafe { Retained::retain(list) };
        let (ready, recompile) = STATE.with_borrow_mut(|state| {
            state.compiling = false;
            state.compiled = revision;
            let old = std::mem::replace(&mut state.list, list);
            // A new list: what the controller holds is the old one, and the next
            // tune has to put this one there instead.
            if let Some((controller, _)) = state.tuned.take()
                && let Some(old) = old
            {
                // SAFETY: plain calls on a live page's controller with our own list.
                unsafe {
                    controller.removeContentRuleList(&old);
                }
            }
            (state.ready.take(), state.revision != revision)
        });
        if let Some(ready) = ready {
            ready();
            // Settings moved while WebKit compiled: that answer is already stale.
            if recompile {
                compile_shared(mtm, ready);
            }
        }
    });
    let identifier = NSString::from_str("tap-shield");
    let rules = NSString::from_str(&rules);
    // SAFETY: a JSON string in WebKit's rule format (built and tested below) and a
    // block that outlives the call.
    unsafe {
        store.compileContentRuleListForIdentifier_encodedContentRuleList_completionHandler(
            Some(&identifier),
            Some(&rules),
            Some(&done),
        );
    }
}

/// Puts the shared list on a page's controller while Shield is globally on. Site
/// pauses stay inside that list, never in this controller-wide attachment.
pub fn tune(controller: &WKUserContentController, _host: Option<&str>) {
    let (list, on) = STATE.with_borrow(|state| (state.list.clone(), state.on));
    let Some(list) = list else { return };
    // Pausing is inside the shared rules. Removing the list for this tab's host
    // would remove it for every other tab on the same controller too.
    let already = STATE.with_borrow(|state| {
        state.tuned.as_ref().is_some_and(|(kept, was)| {
            std::ptr::from_ref(&**kept) == std::ptr::from_ref(controller) && *was == on
        })
    });
    if already {
        return;
    }
    // SAFETY: plain calls on a live page's controller with our own list.
    unsafe {
        controller.removeContentRuleList(&list);
        if on {
            controller.addContentRuleList(&list);
        }
    }
    STATE.with_borrow_mut(|state| state.tuned = Some((controller.retain(), on)));
}

/// Third parties whose only job is to watch or to sell (Search's `Shield.unwanted`).
/// First-party requests are untouched: a site's own scripts are the site.
const UNWANTED: [&str; 41] = [
    "doubleclick.net",
    "googlesyndication.com",
    "googleadservices.com",
    "googletagservices.com",
    "google-analytics.com",
    "googletagmanager.com",
    "adservice.google.com",
    "amazon-adsystem.com",
    "adnxs.com",
    "adsrvr.org",
    "criteo.com",
    "criteo.net",
    "taboola.com",
    "outbrain.com",
    "rubiconproject.com",
    "pubmatic.com",
    "openx.net",
    "casalemedia.com",
    "smartadserver.com",
    "sharethrough.com",
    "indexww.com",
    "bidswitch.net",
    "33across.com",
    "teads.tv",
    "moatads.com",
    "adroll.com",
    "scorecardresearch.com",
    "quantserve.com",
    "chartbeat.com",
    "hotjar.com",
    "mouseflow.com",
    "fullstory.com",
    "clarity.ms",
    "mixpanel.com",
    "amplitude.com",
    "segment.com",
    "segment.io",
    "branch.io",
    "appsflyer.com",
    "adjust.com",
    "analytics.tiktok.com",
];

/// Slots that are reliably an advertisement and nothing else (Search's `Shield.slots`),
/// hidden whole-word by WebKit's cosmetic rule.
const SLOTS: &str = ".adsbygoogle, ins.adsbygoogle, [id^=\"google_ads_\"], [id^=\"div-gpt-ad\"], \
    [id^=\"taboola-\"], #taboola-below-article, iframe[src*=\"doubleclick.net\"], \
    iframe[src*=\"googlesyndication\"], iframe[src*=\"amazon-adsystem\"], .ad-slot, \
    .ad-slot-container, .top-banner-ad-container, .ad-leaderboard, .ad-billboard, .ad-giga, \
    .ad-mpu, .ad-mrec, .ad-unit, .adunit, .adslot, .dfp-ad, .gpt-ad, .w_ad";

/// YouTube paths that carry ads and nothing a viewer asked for (Search's
/// `YouTubeAds.paths`), anchored on YouTube's own hosts.
const YOUTUBE_PATHS: [&str; 6] = [
    "/api/stats/ads",
    "/pagead/",
    "/ptracking",
    "/get_midroll_info",
    "/youtubei/v1/player/ad_break",
    "/pcs/activeview",
];

fn network_filter(domain: &str) -> String {
    // WebKit's canonical HTTP URLs end the host with a port or a slash.
    format!("^https?://([^/]+\\.)?{}[:/]", domain.replace('.', "\\."))
}

/// The rule list as JSON, in WebKit's content-rule format.
fn rules_json_for(paused: &[String]) -> String {
    let mut paused: Vec<String> = paused
        .iter()
        .map(|host| host_key(host))
        .filter(|host| !host.is_empty())
        .collect();
    paused.sort();
    paused.dedup();
    let mut rules: Vec<serde_json::Value> = UNWANTED
        .iter()
        .map(|domain| {
            serde_json::json!({
                "trigger": { "url-filter": network_filter(domain), "load-type": ["third-party"] },
                "action": { "type": "block" },
            })
        })
        .collect();
    rules.push(serde_json::json!({
        "trigger": { "url-filter": ".*" },
        "action": { "type": "css-display-none", "selector": SLOTS },
    }));
    for path in YOUTUBE_PATHS {
        rules.push(serde_json::json!({
            "trigger": { "url-filter": format!("^https?://([^/]+\\.)?youtube\\.com{}", path.replace('.', "\\.")) },
            "action": { "type": "block" },
        }));
    }
    rules.push(serde_json::json!({
        "trigger": { "url-filter": "^https?://([^/]+\\.)?youtube\\.com/api/stats/qoe\\?.*adformat=" },
        "action": { "type": "block" },
    }));
    for filter in [
        "^https?://([^/]+\\.)?google\\.com/pagead/",
        "^https?://imasdk\\.googleapis\\.com/",
    ] {
        rules.push(serde_json::json!({
            "trigger": { "url-filter": filter, "if-domain": ["*youtube.com", "*youtube-nocookie.com"] },
            "action": { "type": "block" },
        }));
    }
    if !paused.is_empty() {
        let exclusions: Vec<String> = paused.iter().map(|host| format!("*{host}")).collect();
        // Rules that let a paused site under one of their domains through: appended
        // after everything, as `ignore-previous-rules` only looks back.
        let mut let_through: Vec<serde_json::Value> = Vec::new();
        for rule in &mut rules {
            let Some(trigger) = rule["trigger"].as_object_mut() else {
                continue;
            };
            let Some(domains) = trigger
                .get("if-domain")
                .and_then(serde_json::Value::as_array)
                .cloned()
            else {
                trigger.insert("unless-domain".to_owned(), exclusions.clone().into());
                continue;
            };
            // WebKit forbids if-domain and unless-domain together. A paused site that
            // covers a domain takes that domain out; one that sits under it
            // (music.youtube.com under youtube.com) can't be taken out of a
            // domain-wide rule, so the rule stands for every other host, and a rule
            // of the paused site's own, right after, lets the same requests through
            // there and nowhere else.
            let filter = trigger["url-filter"].clone();
            let mut under: Vec<String> = Vec::new();
            let kept: Vec<serde_json::Value> = domains
                .iter()
                .filter(|domain| {
                    let host = domain
                        .as_str()
                        .unwrap_or_default()
                        .strip_prefix('*')
                        .unwrap_or_default();
                    if paused.iter().any(|site| host_matches(host, site)) {
                        return false;
                    }
                    for site in paused.iter().filter(|site| host_matches(site, host)) {
                        under.push(format!("*{site}"));
                    }
                    true
                })
                .cloned()
                .collect();
            trigger.insert("if-domain".to_owned(), kept.into());
            if !under.is_empty() {
                let_through.push(serde_json::json!({
                    "trigger": { "url-filter": filter, "if-domain": under },
                    "action": { "type": "ignore-previous-rules" },
                }));
            }
        }
        rules.extend(let_through);
        rules.retain(|rule| {
            rule["trigger"]["if-domain"]
                .as_array()
                .is_none_or(|domains| !domains.is_empty())
        });
    }
    serde_json::to_string(&rules).unwrap_or_else(|_| "[]".to_owned())
}

/// In the page's own world on YouTube's hosts, before any of its scripts (Search's
/// `YouTubeAds.page`, kept to the same four keys): the ad schedule is taken out of
/// the player's own data before the player reads it. Only YouTube-shaped answers
/// are touched; anything else is handed on as it came, so a change at YouTube
/// leaves the video playing, with its ads, rather than broken. Paused sites are
/// named at rebuild time, as Settings keeps them.
#[must_use]
pub fn youtube_page_script(paused: &[String]) -> String {
    let paused = paused_json(paused);
    format!(
        r"(function () {{
  'use strict';
  var hosts = ['youtube.com', 'm.youtube.com', 'music.youtube.com', 'youtube-nocookie.com'];
  var host = location.hostname.toLowerCase().replace(/^www\./, '');
  var paused = {paused};
  var off = paused.some(function (site) {{ return host === site || host.slice(-site.length - 1) === '.' + site; }});
  if (hosts.indexOf(host) < 0 || off) return;
  var ads = ['adPlacements', 'adSlots', 'playerAds', 'adBreakHeartbeatParams'];
  var marks = ['responseContext', 'playabilityStatus', 'streamingData', 'videoDetails'];
  function plain(o) {{ return o !== null && typeof o === 'object' && !Array.isArray(o); }}
  function strip(o) {{
    if (!plain(o)) return;
    var shaped = false;
    for (var i = 0; i < marks.length; i++) if (Object.prototype.hasOwnProperty.call(o, marks[i])) shaped = true;
    if (!shaped) return;
    for (var j = 0; j < ads.length; j++) delete o[ads[j]];
  }}
  function prune(value) {{
    try {{
      if (Array.isArray(value)) {{ for (var i = 0; i < value.length && i < 8; i++) {{ strip(value[i]); if (value[i]) strip(value[i].playerResponse); }} }}
      else {{ strip(value); if (value) strip(value.playerResponse); }}
    }} catch (e) {{}}
    return value;
  }}
  try {{
    var parse = JSON.parse;
    JSON.parse = function (text, reviver) {{ return prune(parse.call(JSON, text, reviver)); }};
  }} catch (e) {{}}
  try {{
    var json = Response.prototype.json, then = Promise.prototype.then;
    Response.prototype.json = function () {{ return then.call(json.call(this), prune); }};
  }} catch (e) {{}}
  ['ytInitialPlayerResponse', 'ytInitialData'].forEach(function (name) {{
    try {{
      if (Object.prototype.hasOwnProperty.call(window, name)) return;
      var held;
      Object.defineProperty(window, name, {{
        get: function () {{ return held; }},
        set: function (value) {{ held = prune(value); }},
        enumerable: true, configurable: true
      }});
    }} catch (e) {{}}
  }});
}})();"
    )
}

/// In Tap's own world (Search's `YouTubeAds.skipper`): the fallback when an ad
/// plays all the same. While the player says `ad-showing` the video is muted and
/// sped up, and put back the moment the ad is over. It never seeks.
pub const YOUTUBE_SKIPPER: &str = r"(function () {
  'use strict';
  var hosts = ['youtube.com', 'm.youtube.com', 'music.youtube.com', 'youtube-nocookie.com'];
  var host = location.hostname.toLowerCase().replace(/^www\./, '');
  var paused = __TAP_PAUSED__;
  var off = paused.some(function (site) { return host === site || host.slice(-site.length - 1) === '.' + site; });
  if (hosts.indexOf(host) < 0 || off) return;
  var held = new WeakMap();
  function look(event) {
    var video = event.target;
    if (!(video instanceof HTMLVideoElement)) return;
    var player = video.closest('.html5-video-player');
    var ad = !!player && player.classList.contains('ad-showing');
    var was = held.get(video);
    try {
      if (ad) {
        if (!was) { was = { muted: video.muted, rate: video.playbackRate }; held.set(video, was); video.muted = true; }
        if (video.playbackRate !== 16) video.playbackRate = 16;
      } else if (was) {
        held.delete(video);
        video.playbackRate = was.rate;
        video.muted = was.muted;
      }
    } catch (e) {}
  }
  ['playing', 'timeupdate', 'durationchange', 'emptied'].forEach(function (type) {
    document.addEventListener(type, look, true);
  });
})();";

/// The skipper with the same paused-site boundary as the content rules.
#[must_use]
pub fn youtube_skipper_script(paused: &[String]) -> String {
    YOUTUBE_SKIPPER.replace("__TAP_PAUSED__", &paused_json(paused))
}

fn paused_json(paused: &[String]) -> String {
    serde_json::to_string(&paused.iter().map(|h| host_key(h)).collect::<Vec<_>>())
        .unwrap_or_else(|_| "[]".to_owned())
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn host_keys_drop_www_and_case() {
        assert_eq!(host_key("WWW.YouTube.com"), "youtube.com");
        assert_eq!(host_key("example.com"), "example.com");
    }

    #[test]
    fn rules_are_valid_json_blocking_third_parties() {
        let rules: Vec<serde_json::Value> =
            serde_json::from_str(&rules_json_for(&[])).unwrap_or_default();
        assert!(rules.len() > UNWANTED.len());
        let first = &rules[0];
        assert_eq!(first["action"]["type"], "block");
        assert_eq!(first["trigger"]["load-type"][0], "third-party");
        assert!(
            first["trigger"]["url-filter"]
                .as_str()
                .is_some_and(|f| f.contains("doubleclick\\.net"))
        );
        // A cosmetic rule and a YouTube rule ride along.
        assert!(
            rules
                .iter()
                .any(|r| r["action"]["type"] == "css-display-none")
        );
        assert!(rules.iter().any(|r| {
            r["trigger"]["url-filter"]
                .as_str()
                .is_some_and(|f| f.contains("youtube") && f.contains("/pagead/"))
        }));
    }

    #[test]
    fn youtube_script_names_its_paused_sites() {
        let script = youtube_page_script(&["www.youtube.com".to_owned()]);
        assert!(script.contains("\"youtube.com\""));
        assert!(script.contains("adPlacements"));
        assert!(script.contains("host.slice(-site.length - 1)"));
        let skipper = youtube_skipper_script(&["www.youtube.com".to_owned()]);
        assert!(skipper.contains("[\"youtube.com\"]"));
        assert!(skipper.contains("host.slice(-site.length - 1)"));
        assert!(!skipper.contains("__TAP_PAUSED__"));
    }

    #[test]
    fn paused_changes_mark_the_shared_rules_for_recompilation() {
        set(true, &[]);
        let before = STATE.with_borrow(|state| state.revision);
        set(true, &["WWW.Example.com".to_owned()]);
        let changed = STATE.with_borrow(|state| state.revision);
        assert_eq!(changed, before + 1);
        set(true, &["example.com".to_owned()]);
        assert_eq!(STATE.with_borrow(|state| state.revision), changed);
    }

    #[test]
    fn paused_hosts_cover_www_and_subdomains() {
        assert!(host_matches("example.com", "example.com"));
        assert!(host_matches("www.example.com", "example.com"));
        assert!(host_matches("a.b.example.com", "example.com"));
        assert!(!host_matches("notexample.com", "example.com"));
        assert!(!host_matches("example.com.evil.test", "example.com"));
    }

    #[test]
    fn paused_hosts_are_exclusions_in_the_shared_rules() {
        let rules: Vec<serde_json::Value> =
            serde_json::from_str(&rules_json_for(&["WWW.Example.com".to_owned()])).unwrap();
        assert!(rules.iter().all(|rule| {
            rule["trigger"].get("if-domain").is_none()
                || rule["trigger"].get("unless-domain").is_none()
        }));
        assert_eq!(rules[0]["trigger"]["unless-domain"][0], "*example.com");
        assert!(
            rules
                .iter()
                .find(|rule| rule["action"]["type"] == "css-display-none")
                .is_some_and(|rule| rule["trigger"]["unless-domain"][0] == "*example.com")
        );
    }

    #[test]
    fn pausing_a_youtube_sub_domain_lets_only_it_through_the_pagead_rules() {
        let rules: Vec<serde_json::Value> =
            serde_json::from_str(&rules_json_for(&["music.youtube.com".to_owned()])).unwrap();
        // The YouTube-only rules can't take an exclusion, so they stand as they are:
        // www.youtube.com's pagead and imasdk requests are still blocked.
        let block = rules.iter().position(|rule| {
            rule["trigger"]["url-filter"]
                .as_str()
                .is_some_and(|f| f.contains("imasdk"))
                && rule["action"]["type"] == "block"
        });
        let block = block.expect("the imasdk rule stays");
        assert_eq!(
            rules[block]["trigger"]["if-domain"],
            json!(["*youtube.com", "*youtube-nocookie.com"])
        );
        // A rule of music.youtube.com's own follows it, letting the same requests
        // through there and nowhere else.
        let through = rules.iter().position(|rule| {
            rule["trigger"]["url-filter"]
                .as_str()
                .is_some_and(|f| f.contains("imasdk"))
                && rule["action"]["type"] == "ignore-previous-rules"
        });
        let through = through.expect("music.youtube.com's rule");
        assert!(through > block, "ignore-previous-rules only looks back");
        assert_eq!(
            rules[through]["trigger"]["if-domain"],
            json!(["*music.youtube.com"])
        );
        // Nothing else lets anything through.
        assert_eq!(
            rules
                .iter()
                .filter(|rule| rule["action"]["type"] == "ignore-previous-rules")
                .count(),
            2,
            "one for each of the two YouTube-only rules"
        );
        // And every other rule excludes the paused site as before.
        assert!(rules.iter().all(|rule| {
            rule["trigger"]["if-domain"].as_array().is_some()
                || rule["trigger"]["unless-domain"] == json!(["*music.youtube.com"])
        }));
    }

    #[test]
    fn pausing_all_of_youtube_removes_its_pagead_rules() {
        let rules: Vec<serde_json::Value> =
            serde_json::from_str(&rules_json_for(&["youtube.com".to_owned()])).unwrap();
        assert!(rules.iter().all(|rule| {
            rule["trigger"]["if-domain"]
                .as_array()
                .is_none_or(|domains| domains.iter().all(|d| d.as_str() != Some("*youtube.com")))
        }));
        // The whole domain covers its rules: nothing is left to let through.
        assert!(
            !rules
                .iter()
                .any(|rule| rule["action"]["type"] == "ignore-previous-rules")
        );
        assert_eq!(
            rules
                .iter()
                .find(|rule| rule["trigger"]["url-filter"]
                    .as_str()
                    .is_some_and(|f| f.contains("imasdk")))
                .map(|rule| rule["trigger"]["if-domain"].clone()),
            Some(json!(["*youtube-nocookie.com"]))
        );
    }
}
