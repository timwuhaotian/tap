//! The web views: one per tab that has been shown, made from one shared configuration,
//! with one delegate and one observer for all of them (Search's `Tab.swift` and the
//! `WKNavigationDelegate`/`WKUIDelegate` half of `Browser.swift`).

use std::{cell::RefCell, collections::HashMap, ffi::c_void, ptr, time::Instant};

use block2::{DynBlock, RcBlock};
use objc2::{
    MainThreadMarker, MainThreadOnly, Message, define_class, msg_send,
    rc::Retained,
    runtime::{AnyObject, Bool, NSObject, NSObjectProtocol, ProtocolObject},
};
use objc2_app_kit::{
    NSEventModifierFlags, NSWindow, NSWindowDelegate, NSWindowStyleMask, NSWorkspace,
};
use objc2_foundation::{
    NSArray, NSBundle, NSDate, NSDictionary, NSError, NSHTTPURLResponse, NSInteger,
    NSKeyValueChangeKey, NSKeyValueObservingOptions, NSNotification,
    NSObjectNSKeyValueObserverRegistration, NSPoint, NSRect, NSSet, NSSize, NSString, NSURL,
    NSURLAuthenticationChallenge, NSURLCredential, NSURLRequest, NSURLRequestCachePolicy,
    NSURLSessionAuthChallengeDisposition,
};
#[allow(deprecated)]
use objc2_web_kit::WKProcessPool;
use objc2_web_kit::{
    WKAudiovisualMediaTypes, WKBackForwardListItem, WKContentWorld, WKDownload, WKFrameInfo,
    WKNavigation, WKNavigationAction, WKNavigationActionPolicy, WKNavigationDelegate,
    WKNavigationResponse, WKNavigationResponsePolicy, WKNavigationType, WKOpenPanelParameters,
    WKPreferences, WKSecurityOrigin, WKUIDelegate, WKUserContentController, WKUserScript,
    WKUserScriptInjectionTime, WKWebView, WKWebViewConfiguration, WKWebsiteDataStore,
    WKWebsiteDataTypeDiskCache, WKWebsiteDataTypeFetchCache, WKWebsiteDataTypeMemoryCache,
    WKWebsiteDataTypeOfflineWebApplicationCache, WKWindowFeatures,
};
use serde_json::Value;
use tap_core::{
    browser::{Effect, TabId},
    crash::PageEnd,
    fetching,
    fnd::Url,
    identity,
};

use crate::{
    agent, console, dialogs, downloads, forms, icons, inspect, inspector, oslog, page_find, rt,
    signin, sleep, store, window,
};

#[path = "shield.rs"]
mod shield;

/// What the observer watches on every web view; each change re-reads the lot.
const OBSERVED: [&str; 8] = [
    "title",
    "URL",
    "loading",
    "estimatedProgress",
    "canGoBack",
    "canGoForward",
    "hasOnlySecureContent",
    "fullscreenState",
];

/// The scripts last put on a controller, and which controller: every page shares
/// one controller, so without this each new tab (and each Settings touch, once
/// per open page) dropped all its scripts and rebuilt the same set, telling
/// every open WebContent along the way. Held retained, so the controller's
/// identity can't be recycled under the comparison.
struct Synced {
    controller: Retained<WKUserContentController>,
    dusk: bool,
    shield: bool,
    paused: Vec<String>,
    autoscroll: bool,
}

thread_local! {
    static PAGES_WAS_FAST: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// Dusk and autoscroll as last evaluated into the open pages: a Settings move
    /// re-sends only the script whose switch actually moved.
    static LAST_SCRIPTS: std::cell::Cell<Option<(bool, bool)>> = const { std::cell::Cell::new(None) };
    static WEBS: RefCell<HashMap<TabId, Retained<WKWebView>>> = RefCell::new(HashMap::new());
    static SHARED: RefCell<Option<Shared>> = const { RefCell::new(None) };
    static SYNCED: RefCell<Option<Synced>> = const { RefCell::new(None) };
    static PAGES: std::cell::Cell<Pages> = const { std::cell::Cell::new(Pages::DEFAULT) };
    static NAVIGATIONS: RefCell<HashMap<TabId, Navigation>> = RefCell::new(HashMap::new());
}

/// The latest navigation started in a tab, and the view that started it. Cache
/// clearing finishes later; only the request still owning both may reload.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Navigation {
    identity: usize,
    generation: u64,
}

fn note_navigation_at(tab: TabId, identity: usize) -> Navigation {
    NAVIGATIONS.with_borrow_mut(|all| {
        let next = all
            .get(&tab)
            .map_or(1, |last| last.generation.wrapping_add(1));
        let navigation = Navigation {
            identity,
            generation: next,
        };
        all.insert(tab, navigation);
        navigation
    })
}

fn navigation_current_at(tab: TabId, navigation: Navigation) -> bool {
    NAVIGATIONS.with_borrow(|all| all.get(&tab) == Some(&navigation))
}

fn note_navigation(web: &WKWebView) {
    if let Some(tab) = tab_of(web) {
        note_navigation_at(tab, std::ptr::from_ref(web) as usize);
    }
}

fn navigation_current(tab: TabId, web: &WKWebView, generation: u64) -> bool {
    let same_page = existing(tab).is_some_and(|current| ptr::eq(Retained::as_ptr(&current), web));
    same_page
        && navigation_current_at(
            tab,
            Navigation {
                identity: std::ptr::from_ref(web) as usize,
                generation,
            },
        )
}

/// The page's process went: a hard reload waiting on its cache clear may not reload
/// a page that isn't there, whatever the model decides next (made again once, or
/// left for Try again) — that decision owns the tab from here, and its reload is a
/// plain one that needs no clear.
fn navigation_lapsed(tab: TabId) {
    NAVIGATIONS.with_borrow_mut(|all| {
        if let Some(last) = all.get_mut(&tab) {
            last.generation = last.generation.wrapping_add(1);
        }
    });
}

/// What Settings says every page does (Search's `Web.configuration` and `Privacy.swift`):
/// set at launch and whenever a setting changes.
#[derive(Clone, Copy, Debug)]
#[allow(clippy::struct_excessive_bools)] // one bool per Settings switch, read at a glance
struct Pages {
    /// `pageZoom`: where every site starts.
    zoom: f64,
    /// `media.click`: videos wait for a click, with sound or without.
    waits: bool,
    /// `privacy.clickIDs`: WebKit takes gclid, fbclid and the like off an address.
    click_ids: bool,
    /// `privacy.gpc`: Global Privacy Control with every request.
    gpc: bool,
    /// `tabs.popupWindows`: a page asking for a window at its own size gets one.
    popups: bool,
    /// `pages.120`: pages drawn past 60 frames a second right now (mode and power).
    fast: bool,
}

impl Pages {
    const DEFAULT: Pages = Pages {
        zoom: 1.0,
        waits: false,
        click_ids: true,
        gpc: true,
        popups: false,
        fast: false,
    };
}

/// Settings changed: every page made from now on follows them, and the open ones take
/// the zoom and the click-ID switch at once (WebKit reads that one on each navigation).
/// Autoplay and GPC are fixed when a page's view is made: a tab woken or opened from now
/// on has them.
pub fn apply_prefs(kept: &crate::prefs::Kept) {
    use tap_core::settings_index as index;
    let pages = Pages {
        zoom: index::value(kept, "pageZoom")
            .as_f64()
            .filter(|z| *z > 0.0)
            .unwrap_or(1.0),
        waits: index::flag(kept, "media.click"),
        click_ids: index::flag(kept, "privacy.clickIDs"),
        gpc: index::flag(kept, "privacy.gpc"),
        popups: index::flag(kept, "tabs.popupWindows"),
        fast: fast_pages(kept),
    };
    let was = PAGES.get();
    PAGES_WAS_FAST.with(|w| w.set(was.fast));
    PAGES.set(pages);
    let dusk = index::flag(kept, "pages.dusk");
    let autoscroll = index::flag(kept, "autoscroll");
    let shield_on = index::flag(kept, "shield");
    let paused = paused_sites(kept);
    shield::set(shield_on, &paused);
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    apply_sites_keep(mtm, index::flag(kept, "sites.keep"));
    apply_autocorrect(kept);
    escape::apply(index::flag(kept, "fullscreen.escapeTwice"));
    if pages.fast && index::text(kept, "pages.120.mode") == "onPower" {
        power::watch();
    }
    if shield_on {
        // Compiled once; when it lands, the open pages get it (below, and in
        // `shield_ready`). While it compiles, new pages are tuned as they register
        // and again when it is ready.
        shield::compile(mtm, shield_ready);
    }
    // A Settings move reaches every open page, but only a script the move actually
    // flipped needs to go out: each was a few KB re-sent to every open page, pixels
    // or not.
    let (dusk_moved, autoscroll_moved) = LAST_SCRIPTS
        .replace(Some((dusk, autoscroll)))
        .map_or((true, true), |(was_dusk, was_autoscroll)| {
            (was_dusk != dusk, was_autoscroll != autoscroll)
        });
    WEBS.with_borrow(|webs| {
        for web in webs.values() {
            take_prefs(web, pages);
            sync_scripts(mtm, web, dusk, shield_on, &paused, autoscroll);
            shield::tune(&controller_of(web));
            // Dusk reaches a page already up at once, either way: on, the page takes
            // the look (one darkened before and let go comes back whole); off, a page
            // already darkened by the script lets go. Pages opened from now on get
            // the script, or never do, at their document's start.
            if dusk_moved {
                evaluate(web, if dusk { DUSK_SCRIPT } else { DUSK_OFF });
            }
            // Autoscroll reaches a page already up at once, and leaves it the
            // same way; its script in the next document follows the switch.
            if autoscroll_moved {
                evaluate(
                    web,
                    if autoscroll {
                        AUTOSCROLL_SCRIPT
                    } else {
                        AUTOSCROLL_OFF
                    },
                );
            }
        }
    });
    if was.fast != pages.fast {
        nudge();
    }
}

/// The shield's list landed: every open page gets it for the site it is on.
fn shield_ready() {
    WEBS.with_borrow(|webs| {
        for web in webs.values() {
            shield::tune(&controller_of(web));
        }
    });
}

/// A page's content controller: its scripts and Shield's list live there.
fn controller_of(web: &WKWebView) -> Retained<WKUserContentController> {
    // SAFETY: plain property reads on a live web view and its configuration.
    unsafe { web.configuration().userContentController() }
}

/// The sites Shield is paused on, as Settings keeps them.
fn paused_sites(kept: &crate::prefs::Kept) -> Vec<String> {
    use tap_core::settings_index::Prefs as _;
    match kept.get("shield.paused") {
        Some(Value::Array(items)) => items
            .iter()
            .filter_map(|v| v.as_str().map(str::to_owned))
            .collect(),
        _ => Vec::new(),
    }
}

/// Settings › Privacy › Prevent cross-site tracking, turned off (`sites.keep` on):
/// WebKit's tracking prevention off and cookies always accepted, as Safari's same
/// switch does (Search's `Store.followSignIns`). Both live on the data store every
/// tab shares, so open pages follow from their next request. The statistics switch
/// is not in the public framework, so it is asked for first.
fn apply_sites_keep(mtm: MainThreadMarker, keeps: bool) {
    // SAFETY: the default store Tap's pages use, on the main thread.
    let store = unsafe { WKWebsiteDataStore::defaultDataStore(mtm) };
    let statistics = objc2::sel!(_setResourceLoadStatisticsEnabled:);
    // SAFETY: asked first whether the store answers the selector, which takes a BOOL.
    unsafe {
        let answers: bool = msg_send![&*store, respondsToSelector: statistics];
        if answers {
            // Preventing cross-site tracking is the switch the Settings row shows:
            // on (the row lit) is statistics on, which is `sites.keep` off.
            let _: () = msg_send![&*store, _setResourceLoadStatisticsEnabled: Bool::new(!keeps)];
        }
    }
    // Off, framed sites get their cookies again, as in Chrome; on, only the page's
    // own site's are taken (Search's `followCookies`).
    // SAFETY: a plain property read on the store.
    let jar = unsafe { store.httpCookieStore() };
    let policy = objc2::sel!(_setCookieAcceptPolicy:completionHandler:);
    let done = RcBlock::new(|| {});
    // HTTPCookie's own numbers: always 0, only-from-main-document-domain 2.
    let accept: NSInteger = if keeps { 0 } else { 2 };
    // SAFETY: asked first; the selector takes an integer policy and a block.
    unsafe {
        let answers: bool = msg_send![&*jar, respondsToSelector: policy];
        if answers {
            let _: () = msg_send![&*jar, _setCookieAcceptPolicy: accept, completionHandler: &*done];
        }
    }
}

/// Correct spelling as you type (the find-only `autocorrect` row, now in Edit ›
/// Spelling and Grammar as in Safari): WebKit's text checker takes its orders from
/// the app's standard defaults — the real ones, not a test suite, because it is
/// WebKit reading them (Search's `Preferences.tellWebKit`). Written at launch,
/// before the first web view exists, and whenever Settings moves.
fn apply_autocorrect(kept: &crate::prefs::Kept) {
    use tap_core::settings_index::Prefs as _;
    let on = match kept.get("autocorrect") {
        Some(value) => value.as_bool().unwrap_or(true),
        // Never set: as the Mac itself has it, as Search starts from.
        None => system_autocorrect(),
    };
    objc2_foundation::NSUserDefaults::standardUserDefaults().setBool_forKey(
        on,
        &NSString::from_str("WebAutomaticSpellingCorrectionEnabled"),
    );
}

/// Whether macOS itself corrects spelling, until the switch is used.
fn system_autocorrect() -> bool {
    let checker = objc2::class!(NSSpellChecker);
    // SAFETY: a class property asking the shared checker's own setting.
    unsafe {
        let answers: bool = msg_send![checker, respondsToSelector: objc2::sel!(isAutomaticSpellingCorrectionEnabled)];
        answers && msg_send![checker, isAutomaticSpellingCorrectionEnabled]
    }
}

/// Pages at 120 Hz right now: Settings' three choices (`pages.120.mode`, or the
/// older `pages.120` switch a profile may still carry), and, for "on power",
/// whether the Mac is on its adapter (Search's `FrameRate`).
fn fast_pages(kept: &crate::prefs::Kept) -> bool {
    use tap_core::settings_index::{self as index, Prefs as _};
    if kept.get("pages.120.mode").is_none()
        && let Some(legacy) = kept.get("pages.120").and_then(|v| v.as_bool())
    {
        return legacy;
    }
    match index::text(kept, "pages.120.mode").as_str() {
        "always" => true,
        "never" => false,
        _ => power::on_power(),
    }
}

/// WebKit works a page's rate out again only when the page is hidden or shown, so
/// the pages on screen are hidden for a turn of the run loop and shown again — too
/// short to be seen (Search's `FrameRate.nudge`). Whoever held the keys in a page
/// gets them back: a hidden key view hands them on and doesn't reclaim them.
fn nudge() {
    let shown: Vec<Retained<WKWebView>> = WEBS.with_borrow(|webs| {
        webs.values()
            .filter(|web| web.window().is_some() && !web.isHiddenOrHasHiddenAncestor())
            .cloned()
            .collect()
    });
    if shown.is_empty() {
        return;
    }
    let focus: Vec<(
        Retained<objc2_app_kit::NSWindow>,
        Retained<objc2_app_kit::NSView>,
    )> = shown
        .iter()
        .filter_map(|web| {
            let window = web.window()?;
            let held = window.firstResponder()?;
            let held = held.downcast::<objc2_app_kit::NSView>().ok()?;
            let inside = held.isDescendantOf(web);
            inside.then_some((window, held))
        })
        .collect();
    for web in &shown {
        web.setHidden(true);
    }
    // Back on in a turn of the run loop: a timer, whose block stays on this
    // thread with the views it holds, rather than a queue that would send them.
    let back = RcBlock::new(
        move |_timer: std::ptr::NonNull<objc2_foundation::NSTimer>| {
            for web in &shown {
                web.setHidden(false);
            }
            for (window, held) in &focus {
                let now = window.firstResponder();
                let same = now.as_ref().is_some_and(|responder| {
                    ptr::eq(
                        Retained::as_ptr(responder).cast::<std::ffi::c_void>(),
                        Retained::as_ptr(held).cast::<std::ffi::c_void>(),
                    )
                });
                if !same {
                    window.makeFirstResponder(Some(held));
                }
            }
        },
    );
    // SAFETY: a one-shot timer on the main run loop, fired a millisecond on.
    unsafe {
        objc2_foundation::NSTimer::scheduledTimerWithTimeInterval_repeats_block(
            0.001, false, &back,
        );
    }
}

/// Whether this Mac's WebKit can do what a row of Settings asks (Search hides the switch
/// otherwise): Global Privacy Control and WebKit's click-ID filter come with macOS 27.
pub fn offers(row: &str) -> bool {
    match row {
        "privacy.gpc" => {
            let gpc = objc2::sel!(setGlobalPrivacyControlEnabled:);
            // SAFETY: a class method asking whether instances answer a selector.
            unsafe {
                msg_send![
                    <objc2_web_kit::WKWebpagePreferences as objc2::ClassType>::class(),
                    instancesRespondToSelector: gpc
                ]
            }
        }
        "privacy.clickIDs" => {
            let at_least = objc2_foundation::NSOperatingSystemVersion {
                majorVersion: 27,
                minorVersion: 0,
                patchVersion: 0,
            };
            feature("FilterLinkDecorationByDefaultEnabled").is_some()
                && objc2_foundation::NSProcessInfo::processInfo()
                    .isOperatingSystemAtLeastVersion(at_least)
        }
        // Pages past 60 need WebKit's near-60 flag to turn off; without it the
        // choice would promise what this WebKit can't do.
        "pages.120" => feature("PreferPageRenderingUpdatesNear60FPSEnabled").is_some(),
        // Preventing cross-site tracking needs the store's private statistics
        // switch; without it the row would move and nothing would follow.
        "sites.keep" => {
            let Some(mtm) = MainThreadMarker::new() else {
                return true;
            };
            // SAFETY: the default store, asked whether it answers the selector.
            unsafe {
                let store = WKWebsiteDataStore::defaultDataStore(mtm);
                msg_send![&*store, respondsToSelector: objc2::sel!(_setResourceLoadStatisticsEnabled:)]
            }
        }
        _ => true,
    }
}

/// The settings a view takes after it is made.
fn take_prefs(web: &WKWebView, pages: Pages) {
    // SAFETY: plain property calls on a live web view and its own preferences.
    unsafe {
        if (web.pageZoom() - pages.zoom).abs() > 0.004 {
            web.setPageZoom(pages.zoom);
        }
        set_feature(
            &web.configuration().preferences(),
            "FilterLinkDecorationByDefaultEnabled",
            pages.click_ids,
        );
        // WebKit holds a page near 60 frames a second unless told otherwise at
        // the preferences (Search's FrameRate): fast takes the hold off. "Never"
        // leaves the flag untouched, as Search does, until a page that was fast
        // needs WebKit's own rate back.
        if pages.fast || PAGES_WAS_FAST.get() {
            set_feature(
                &web.configuration().preferences(),
                "PreferPageRenderingUpdatesNear60FPSEnabled",
                !pages.fast,
            );
        }
    }
}

/// The settings a view has to be made with, put on the configuration it is made from.
fn make_with(configuration: &WKWebViewConfiguration, pages: Pages) {
    // SAFETY: plain property setters on a configuration not yet used to make a view.
    unsafe {
        configuration.setMediaTypesRequiringUserActionForPlayback(if pages.waits {
            WKAudiovisualMediaTypes::All
        } else {
            WKAudiovisualMediaTypes::Audio
        });
        let webpage = configuration.defaultWebpagePreferences();
        let gpc = objc2::sel!(setGlobalPrivacyControlEnabled:);
        // From macOS 27; on a WebKit without it nothing is sent.
        let answers: bool = msg_send![&*webpage, respondsToSelector: gpc];
        if answers {
            let _: () = msg_send![&*webpage, setGlobalPrivacyControlEnabled: Bool::new(pages.gpc)];
        }
    }
}

/// One of WebKit's feature flags, by its key, on `preferences` (Search's `ClickIDs.set`):
/// not in the public framework, so each step is asked first.
fn set_feature(preferences: &WKPreferences, key: &str, on: bool) {
    let Some(feature) = feature(key) else {
        return;
    };
    let set = objc2::sel!(_setEnabled:forFeature:);
    // SAFETY: asked first whether the preferences answer the selector, which takes a BOOL
    // and one of WebKit's own feature objects.
    unsafe {
        let answers: bool = msg_send![preferences, respondsToSelector: set];
        if answers {
            let _: () = msg_send![preferences, _setEnabled: Bool::new(on), forFeature: &*feature];
        }
    }
}

/// WebKit's feature object for a key, looked up once.
fn feature(key: &str) -> Option<Retained<AnyObject>> {
    thread_local! {
        static FEATURES: RefCell<HashMap<String, Option<Retained<AnyObject>>>> = RefCell::new(HashMap::new());
    }
    FEATURES.with_borrow_mut(|known| {
        known
            .entry(key.to_owned())
            .or_insert_with(|| {
                let list = objc2::sel!(_features);
                let class = <WKPreferences as objc2::ClassType>::class();
                // SAFETY: asked first whether the class answers `_features`, an array of
                // `_WKFeature`s, each with a string `key`.
                unsafe {
                    let answers: bool = msg_send![class, respondsToSelector: list];
                    if !answers {
                        return None;
                    }
                    let all: Option<Retained<NSArray<AnyObject>>> = msg_send![class, _features];
                    all?.iter().find(|f| {
                        let name: Option<Retained<NSString>> = msg_send![&**f, key];
                        name.is_some_and(|n| n.to_string() == key)
                    })
                }
            })
            .clone()
    })
}

struct Shared {
    configuration: Retained<WKWebViewConfiguration>,
    delegate: Retained<WebDelegate>,
    observer: Retained<Observer>,
}

fn shared<R>(mtm: MainThreadMarker, f: impl FnOnce(&Shared) -> R) -> R {
    SHARED.with_borrow_mut(|slot| {
        let shared = slot.get_or_insert_with(|| Shared {
            configuration: configuration(mtm),
            delegate: WebDelegate::new(mtm),
            observer: Observer::new(mtm),
        });
        f(shared)
    })
}

/// One configuration for every tab, as Search's `Web.configuration`. WebKit copies it
/// into each view it makes.
fn configuration(mtm: MainThreadMarker) -> Retained<WKWebViewConfiguration> {
    // SAFETY: plain property setters on a fresh configuration, on the main thread.
    unsafe {
        let configuration = WKWebViewConfiguration::new(mtm);
        // One pool for every tab: a configuration without it gets a pool of its own,
        // and every new tab then started a web process from cold (41-59 ms against
        // 9-10 ms, measured in Search, Tab.swift).
        // Deprecated, and said to do nothing now, but measured in Search to matter.
        #[allow(deprecated)]
        configuration.setProcessPool(&WKProcessPool::new(mtm));
        // Left alone, WKWebView names no browser and no version, and Google serves the
        // stripped-back page from a decade ago. The Safari this Mac has is the WebKit
        // every tab runs on, so its version is the honest one to give.
        configuration.setApplicationNameForUserAgent(Some(&NSString::from_str(&format!(
            "Version/{} Safari/605.1.15",
            safari_version()
        ))));
        configuration.setAllowsAirPlayForMediaPlayback(true);
        // Off by default on macOS: a video's full-screen button did nothing at all.
        configuration
            .preferences()
            .setElementFullscreenEnabled(true);
        // Inspect Element in a page's right-click menu, and the Web Inspector
        // the View menu opens (inspector).
        inspector::developer_extras(&configuration.preferences());
        // The sign-in script's ear, on the controller every page shares.
        forms::install(mtm, &configuration.userContentController());
        // The console's ear, in the page's world where its collector stands.
        console::install(mtm, &configuration.userContentController());
        // The agent verbs' ear, in Tap's world where the hello script stands.
        agent::install(mtm, &configuration.userContentController());
        configuration
    }
}

/// The installed Safari's version, or the one this macOS shipped with.
fn safari_version() -> String {
    for path in [
        "/System/Cryptexes/App/System/Applications/Safari.app",
        "/Applications/Safari.app",
    ] {
        let version = NSBundle::bundleWithPath(&NSString::from_str(path))
            .and_then(|bundle| {
                bundle.objectForInfoDictionaryKey(&NSString::from_str("CFBundleShortVersionString"))
            })
            .and_then(|value| value.downcast::<NSString>().ok());
        if let Some(version) = version {
            return version.to_string();
        }
    }
    "26.0".to_owned()
}

/// The tab's web view, made the first time it is asked for.
fn web_view(mtm: MainThreadMarker, tab: TabId) -> Retained<WKWebView> {
    if let Some(web) = existing(tab) {
        return web;
    }
    let web = shared(mtm, |shared| {
        make_with(&shared.configuration, PAGES.get());
        inspect::make(mtm, &shared.configuration)
    });
    register(mtm, tab, &web);
    web
}

/// Takes a web view into Tap's care: its delegates and observers, under its tab.
fn register(mtm: MainThreadMarker, tab: TabId, web: &Retained<WKWebView>) {
    shared(mtm, |shared| {
        // SAFETY: the delegate and the observer live for the app's whole life in
        // `SHARED`, longer than any web view; observers are removed in `discard`.
        unsafe {
            web.setNavigationDelegate(Some(ProtocolObject::from_ref(&*shared.delegate)));
            web.setUIDelegate(Some(ProtocolObject::from_ref(&*shared.delegate)));
            web.setAllowsBackForwardNavigationGestures(true);
            web.setAllowsMagnification(true);
            inspector::inspectable(web);
            for key in OBSERVED {
                web.addObserver_forKeyPath_options_context(
                    &shared.observer,
                    &NSString::from_str(key),
                    NSKeyValueObservingOptions::New,
                    // The key's own address is the context: a tick says what moved
                    // without first turning its name into a String.
                    key.as_ptr().cast_mut().cast(),
                );
            }
        }
    });
    take_prefs(web, PAGES.get());
    {
        use tap_core::settings_index as index;
        let kept = crate::prefs::Kept::new();
        let paused = paused_sites(&kept);
        // A page made after Settings moved still starts with what Settings says:
        // its scripts for its next document, and Shield for its first request.
        sync_scripts(
            mtm,
            web,
            index::flag(&kept, "pages.dusk"),
            index::flag(&kept, "shield"),
            &paused,
            index::flag(&kept, "autoscroll"),
        );
        shield::tune(&controller_of(web));
    }
    WEBS.with_borrow_mut(|webs| webs.insert(tab, web.clone()));
}

/// The user scripts a page carries into its next document, rebuilt whenever
/// Settings moves so a switch reaches pages already open at their next load and
/// new pages at their first. Tap puts no other user scripts on a tab, so the
/// controller's list is rebuilt whole rather than picked at.
fn sync_scripts(
    mtm: MainThreadMarker,
    web: &WKWebView,
    dusk: bool,
    shield_on: bool,
    paused: &[String],
    autoscroll: bool,
) {
    let controller = controller_of(web);
    // The paused sites as Shield keeps them, so that the same hosts in another
    // shape ("www.x.com" for "x.com") are the same list and do not rebuild the
    // scripts for nothing.
    let paused: Vec<String> = paused.iter().map(|site| shield::host_key(site)).collect();
    let already = SYNCED.with_borrow(|last| {
        last.as_ref().is_some_and(|kept| {
            std::ptr::from_ref(&*kept.controller) == std::ptr::from_ref(&*controller)
                && kept.dusk == dusk
                && kept.shield == shield_on
                && kept.paused.as_slice() == paused.as_slice()
                && kept.autoscroll == autoscroll
        })
    });
    if already {
        return;
    }
    // SAFETY: plain calls on a live page's own controller.
    unsafe {
        controller.removeAllUserScripts();
        // The console's collector, always: an error said before the menu opened
        // is still worth having.
        controller.addUserScript(&user_script(mtm, console::SCRIPT, true, false));
        if shield_on {
            controller.addUserScript(&user_script(
                mtm,
                &shield::youtube_page_script(&paused),
                true,
                false,
            ));
            controller.addUserScript(&user_script(
                mtm,
                &shield::youtube_skipper_script(&paused),
                true,
                true,
            ));
        }
        if dusk {
            controller.addUserScript(&user_script(mtm, DUSK_SCRIPT, false, false));
        }
        if autoscroll {
            controller.addUserScript(&user_script(mtm, AUTOSCROLL_SCRIPT, false, false));
        }
        controller.addUserScript(&user_script(mtm, sleep::TRACK_EDITS, true, true));
        // What a right-click was on, for Copy Element Details: Tap's world, main frame.
        controller.addUserScript(&user_script(mtm, inspect::RECORDER, false, true));
        // What introduces every frame to the agent verbs: Tap's world, every frame.
        controller.addUserScript(&user_script(mtm, agent::HELLO, true, true));
        // Sign-ins, always: Search's script at the document's end, in Tap's world, the
        // main frame only (Tab.swift).
        controller.addUserScript(
            &WKUserScript::initWithSource_injectionTime_forMainFrameOnly_inContentWorld(
                WKUserScript::alloc(mtm),
                &NSString::from_str(forms::SCRIPT),
                WKUserScriptInjectionTime::AtDocumentEnd,
                true,
                &world(mtm),
            ),
        );
    }
    SYNCED.with_borrow_mut(|last| {
        *last = Some(Synced {
            controller,
            dusk,
            shield: shield_on,
            paused,
            autoscroll,
        });
    });
}

/// One script: at the document's start, ahead of the page's own. Tap's own world
/// is where a page can't see or replace what runs (the YouTube skipper); the page
/// world is for the ones that must stand in the page's way (its player data, its
/// colours), visible there as Search's are.
fn user_script(
    mtm: MainThreadMarker,
    source: &str,
    all_frames: bool,
    own_world: bool,
) -> Retained<WKUserScript> {
    // SAFETY: a script body and WebKit's own injection choices.
    unsafe {
        if own_world {
            WKUserScript::initWithSource_injectionTime_forMainFrameOnly_inContentWorld(
                WKUserScript::alloc(mtm),
                &NSString::from_str(source),
                WKUserScriptInjectionTime::AtDocumentStart,
                !all_frames,
                &world(mtm),
            )
        } else {
            WKUserScript::initWithSource_injectionTime_forMainFrameOnly(
                WKUserScript::alloc(mtm),
                &NSString::from_str(source),
                WKUserScriptInjectionTime::AtDocumentStart,
                !all_frames,
            )
        }
    }
}

/// Runs a snippet in the page's own world and keeps the answer to itself: dusk
/// letting go, where the script's own `off` is the whole conversation.
fn evaluate(web: &WKWebView, source: &str) {
    let done = RcBlock::new(|_value: *mut AnyObject, _error: *mut NSError| {});
    // SAFETY: a live web view and a block that outlives the call.
    unsafe {
        web.evaluateJavaScript_completionHandler(&NSString::from_str(source), Some(&done));
    }
}

/// Dark pages for sites with no dark look of their own (Search's `Dusk.swift`, in
/// its smallest working shape): WebKit has no switch for it, so while the frame
/// is dark (`prefers-color-scheme: dark` in the page) and the page itself
/// measures light, its colours are turned over with the filter Search falls back
/// to, and its pictures are turned back. A site already dark, or a frame not
/// dark, is left exactly as its site made it. The measuring reads only the
/// grounds the page paints its root and body with; deeper sampling is Search's
/// full engine, not this.
///
/// Off (`off`) lets go of the style and of every listener; on again in the same
/// document (`on`, which the script's own first line is for) brings both back,
/// once, however many times the switch moves.
const DUSK_SCRIPT: &str = r"(function () {
  if (window.__tapDusk) { window.__tapDusk.on(); return; }
  var style = null;
  var enabled = true;
  var listening = false;
  var scheme = matchMedia('(prefers-color-scheme: dark)');
  function luminance(colour) {
    var m = /rgba?\((\d+),\s*(\d+),\s*(\d+)(?:,\s*([\d.]+))?\)/.exec(colour || '');
    if (!m || (m[4] !== undefined && parseFloat(m[4]) < 0.5)) return null;
    function lin(c) { c /= 255; return c <= 0.04045 ? c / 12.92 : Math.pow((c + 0.055) / 1.055, 2.4); }
    return 0.2126 * lin(+m[1]) + 0.7152 * lin(+m[2]) + 0.0722 * lin(+m[3]);
  }
  function light() {
    if (!document.body) return false;
    var top = luminance(getComputedStyle(document.documentElement).backgroundColor);
    if (top !== null) return top > 0.35;
    var body = luminance(getComputedStyle(document.body).backgroundColor);
    return body === null ? true : body > 0.35;
  }
  function apply() {
    if (!enabled) return;
    if (!scheme.matches || !document.body) { clear(); return; }
    if (!light()) { clear(); return; }
    if (style) return;
    style = document.createElement('style');
    style.textContent = '@media screen {'
      + 'html { filter: invert(1) hue-rotate(180deg) contrast(.85) !important; }'
      + 'img, video, picture, canvas, embed, object { filter: contrast(1.1765) hue-rotate(180deg) invert(1) !important; }'
      + 'html:has(:fullscreen), html:has(:fullscreen) img, html:has(:fullscreen) video { filter: none !important; }'
      + '}';
    (document.head || document.documentElement).appendChild(style);
  }
  function clear() { if (style) { style.remove(); style = null; } }
  function listen() {
    if (listening) return;
    listening = true;
    document.addEventListener('DOMContentLoaded', apply);
    addEventListener('load', apply);
    if (scheme.addEventListener) scheme.addEventListener('change', apply);
  }
  function unlisten() {
    if (!listening) return;
    listening = false;
    document.removeEventListener('DOMContentLoaded', apply);
    removeEventListener('load', apply);
    if (scheme.removeEventListener) scheme.removeEventListener('change', apply);
  }
  function off() { enabled = false; clear(); unlisten(); }
  function on() {
    enabled = true;
    listen();
    apply();
  }
  window.__tapDusk = { refresh: apply, off: off, on: on };
  listen();
  apply();
})();";

/// What turning Dusk off says to a page already up: the script's own `off`, nothing
/// said to a page that never had it.
const DUSK_OFF: &str = "if (window.__tapDusk) window.__tapDusk.off();";

/// Scroll with the middle button, as on Windows (Search's `AutoScroll.swift`,
/// renamed to Tap's mark): a click of the wheel on a page (not on a link, which
/// the middle button still opens beside this tab) leaves a mark, and the page
/// scrolls towards the pointer, faster the further away it is. Another click,
/// Escape or the wheel stops it; held down and dragged, it stops on release.
/// Done in the page, which knows what is under the pointer and what scrolls.
const AUTOSCROLL_SCRIPT: &str = r#"(() => {
  window.__tapAutoScrollOff = false;
  if (window.__tapAutoScrollEnable) { window.__tapAutoScrollEnable(); return; }
  window.__tapAutoScroll = true;
  let active = null;
  let installed = false;
  let swallow = -1;
  const scroller = (el) => {
    for (; el && el !== document.body && el !== document.documentElement; el = el.parentElement) {
      const s = getComputedStyle(el);
      if (/(auto|scroll|overlay)/.test(s.overflowY + s.overflowX) &&
          (el.scrollHeight > el.clientHeight + 1 || el.scrollWidth > el.clientWidth + 1)) return el;
    }
    return document.scrollingElement || document.documentElement;
  };
  const mark = (x, y) => {
    const host = document.createElement('div');
    host.style.cssText = 'all:initial;position:fixed;z-index:2147483647;pointer-events:none;' +
      `left:${x - 15}px;top:${y - 15}px;width:30px;height:30px;`;
    host.attachShadow({ mode: 'closed' }).innerHTML =
      '<svg viewBox="0 0 30 30" width="30" height="30" style="filter:drop-shadow(0 2px 6px rgba(0,0,0,.25))">' +
      '<circle cx="15" cy="15" r="13.5" fill="rgba(255,255,255,.94)" stroke="rgba(0,0,0,.18)"/>' +
      '<path d="M15 6.5l3.5 4.5h-7zM15 23.5l3.5-4.5h-7z" fill="rgba(0,0,0,.62)"/>' +
      '<circle cx="15" cy="15" r="1.6" fill="rgba(0,0,0,.62)"/></svg>';
    document.documentElement.appendChild(host);
    return host;
  };
  const speed = (d) => {
    const a = Math.abs(d) - 12;
    return a > 0 ? Math.sign(d) * Math.min(60, Math.pow(a / 10, 1.4)) : 0;
  };
  const tick = () => {
    if (!active) return;
    active.target.scrollBy(speed(active.dx), speed(active.dy));
    active.frame = requestAnimationFrame(tick);
  };
  const move = (e) => {
    if (!active) return;
    active.dx = e.clientX - active.x;
    active.dy = e.clientY - active.y;
  };
  const stop = () => {
    if (!active) return;
    cancelAnimationFrame(active.frame);
    active.badge.remove();
    document.documentElement.style.cursor = active.cursor;
    removeEventListener('mousemove', move, true);
    active = null;
  };
  const down = (e) => {
    swallow = -1;
    if (active) { e.preventDefault(); e.stopPropagation(); stop(); swallow = e.button; return; }
    if (e.button !== 1 || window.__tapAutoScrollOff) return;
    if (e.target.closest && e.target.closest('a[href], area[href], input, textarea, select, button, video, audio, iframe, [contenteditable=""], [contenteditable="true"]')) return;
    e.preventDefault();
    active = {
      x: e.clientX, y: e.clientY, dx: 0, dy: 0, since: performance.now(),
      target: scroller(e.target), badge: mark(e.clientX, e.clientY),
      cursor: document.documentElement.style.cursor,
    };
    document.documentElement.style.cursor = 'all-scroll';
    addEventListener('mousemove', move, true);
    active.frame = requestAnimationFrame(tick);
  };
  const up = (e) => {
    if (active && e.button === 1 && performance.now() - active.since > 250 &&
        (Math.abs(active.dx) > 12 || Math.abs(active.dy) > 12)) { stop(); swallow = 1; }
  };
  const eat = (e) => {
    if (e.button === swallow) { swallow = -1; e.preventDefault(); e.stopPropagation(); }
    else if (e.button === 1 && active) e.preventDefault();
  };
  const key = (e) => {
    if (active && e.key === 'Escape') { e.preventDefault(); stop(); }
  };
  const listen = () => {
    if (installed) return;
    installed = true;
    addEventListener('mousedown', down, true);
    addEventListener('mouseup', up, true);
    addEventListener('click', eat, true);
    addEventListener('auxclick', eat, true);
    addEventListener('keydown', key, true);
    addEventListener('wheel', stop, { capture: true, passive: true });
    addEventListener('blur', stop);
    document.addEventListener('visibilitychange', stop);
  };
  window.__tapAutoScrollEnable = () => {
    window.__tapAutoScrollOff = false;
    listen();
  };
  window.__tapAutoScrollDisable = () => {
    window.__tapAutoScrollOff = true;
    stop();
    if (!installed) return;
    installed = false;
    removeEventListener('mousedown', down, true);
    removeEventListener('mouseup', up, true);
    removeEventListener('click', eat, true);
    removeEventListener('auxclick', eat, true);
    removeEventListener('keydown', key, true);
    removeEventListener('wheel', stop, true);
    removeEventListener('blur', stop);
    document.removeEventListener('visibilitychange', stop);
  };
  listen();
})();"#;

/// What turning autoscroll off says to a page already up (Search's `AutoScroll.off`).
const AUTOSCROLL_OFF: &str = "if (window.__tapAutoScrollDisable) window.__tapAutoScrollDisable(); else window.__tapAutoScrollOff = true;";

/// The tab's web view, if it has been made.
pub fn existing(tab: TabId) -> Option<Retained<WKWebView>> {
    WEBS.with_borrow(|webs| webs.get(&tab).cloned())
}

/// The pages a tab can go back or forward to, nearest first, for the menu a held Back
/// or Forward shows.
pub fn history_steps(tab: TabId, back: bool) -> Vec<Retained<WKBackForwardListItem>> {
    let Some(web) = existing(tab) else {
        return Vec::new();
    };
    // SAFETY: plain calls on a live web view.
    let list = unsafe {
        let history = web.backForwardList();
        if back {
            history.backList()
        } else {
            history.forwardList()
        }
    };
    let mut items: Vec<Retained<WKBackForwardListItem>> = list.iter().collect();
    if back {
        items.reverse();
    }
    items
}

/// Goes straight to a page from the tab's back-forward list, as one step.
pub fn go_to_history_item(tab: TabId, item: &WKBackForwardListItem) {
    if let Some(web) = existing(tab) {
        // SAFETY: plain calls on a live web view, with an item from its own list.
        unsafe {
            note_navigation(&web);
            web.goToBackForwardListItem(item);
        }
    }
}

/// Tap's own content world: the page can't see into it, so it can't read the word looked
/// for or the list the count comes from, or swap the functions the search uses.
///
/// Kept for the app's life, as Search keeps its `Web.world`: WebKit lets a world go with
/// the last object naming it, and the next call got a fresh one, with none of the find's
/// state in it. Every Next then started again from the first match.
pub fn world(mtm: MainThreadMarker) -> Retained<WKContentWorld> {
    thread_local! {
        static WORLD: std::cell::OnceCell<Retained<WKContentWorld>> = const { std::cell::OnceCell::new() };
    }
    WORLD.with(|world| {
        world
            .get_or_init(|| {
                // SAFETY: a world named once and shared by every page.
                unsafe { WKContentWorld::worldWithName(&NSString::from_str(identity::NAME), mtm) }
            })
            .clone()
    })
}

/// Evaluates an expression in Tap's own content world, where the page can't see it: for
/// sleep's look at what is typed, and for the bench.
pub fn evaluate_in_world(
    web: &WKWebView,
    expression: &str,
    then: impl Fn(Option<Value>) + 'static,
) {
    let body = format!("return JSON.stringify(await (async () => ({expression}))());");
    let block = RcBlock::new(move |value: *mut AnyObject, _error: *mut NSError| {
        // SAFETY: WebKit hands a valid object or null, for the call's length.
        let text = unsafe { value.as_ref() }
            .and_then(|v| v.downcast_ref::<NSString>())
            .map(ToString::to_string);
        then(text.and_then(|t| serde_json::from_str(&t).ok()));
    });
    // SAFETY: a live web view, a script body, and a block that outlives the call.
    unsafe {
        web.callAsyncJavaScript_arguments_inFrame_inContentWorld_completionHandler(
            &NSString::from_str(&body),
            None,
            None,
            &world(MainThreadMarker::from(web)),
            Some(&block),
        );
    }
}

/// Runs a function body in Tap's own world with `arguments` as its named strings: a
/// value never spliced into the source, so a password with a quote in it is just a
/// password. The answer comes back as JSON.
pub fn call_in_world(
    web: &WKWebView,
    body: &str,
    arguments: &[(&str, &str)],
    then: impl Fn(Option<Value>) + 'static,
) {
    call_in_frame(web, None, body, arguments, then);
}

/// As [`call_in_world`], in one frame: the main frame when `frame` is none, or a
/// subframe that said hello, whose handle only reaches its own frame.
pub fn call_in_frame(
    web: &WKWebView,
    frame: Option<&WKFrameInfo>,
    body: &str,
    arguments: &[(&str, &str)],
    then: impl Fn(Option<Value>) + 'static,
) {
    let body = format!("return JSON.stringify(await (async () => ({body}))());");
    let keys: Vec<Retained<NSString>> = arguments.iter().map(|a| NSString::from_str(a.0)).collect();
    let values: Vec<Retained<NSString>> =
        arguments.iter().map(|a| NSString::from_str(a.1)).collect();
    let keys: Vec<&NSString> = keys.iter().map(|k| &**k).collect();
    let values: Vec<&AnyObject> = values.iter().map(AsRef::as_ref).collect();
    let arguments: Retained<NSDictionary<NSString, AnyObject>> =
        NSDictionary::from_slices(&keys, &values);
    let block = RcBlock::new(move |value: *mut AnyObject, _error: *mut NSError| {
        // SAFETY: WebKit hands a valid object or null, for the call's length.
        let text = unsafe { value.as_ref() }
            .and_then(|v| v.downcast_ref::<NSString>())
            .map(ToString::to_string);
        then(text.and_then(|t| serde_json::from_str(&t).ok()));
    });
    // SAFETY: a live web view, a script body, its arguments, and a block that outlives
    // the call.
    unsafe {
        web.callAsyncJavaScript_arguments_inFrame_inContentWorld_completionHandler(
            &NSString::from_str(&body),
            Some(&arguments),
            frame,
            &world(MainThreadMarker::from(web)),
            Some(&block),
        );
    }
}

/// Lets the tab's page go (sleep): the view, its observers and its delegates.
pub fn discard_page(tab: TabId) {
    if let Some(mtm) = MainThreadMarker::new() {
        discard(mtm, tab);
    }
}

/// The address a web view is on.
pub fn url_of(web: &WKWebView) -> Option<String> {
    // SAFETY: a plain property read on a live web view.
    unsafe { web.URL() }
        .and_then(|u| u.absoluteString())
        .map(|s| s.to_string())
}

/// The page's WebContent process, through WebKit's private `_webProcessIdentifier`; 0
/// when this WebKit doesn't say.
pub fn process_id(web: &WKWebView) -> i32 {
    let selector = objc2::sel!(_webProcessIdentifier);
    // SAFETY: asked first whether the web view answers the selector; it returns a pid_t.
    unsafe {
        let answers: bool = msg_send![web, respondsToSelector: selector];
        if answers {
            msg_send![web, _webProcessIdentifier]
        } else {
            0
        }
    }
}

pub(crate) fn tab_of(web: &WKWebView) -> Option<TabId> {
    WEBS.with_borrow(|webs| {
        webs.iter()
            .find(|(_, w)| ptr::eq(Retained::as_ptr(w), web))
            .map(|(id, _)| *id)
    })
}

fn discard(mtm: MainThreadMarker, tab: TabId) {
    NAVIGATIONS.with_borrow_mut(|all| all.remove(&tab));
    dialogs::drop_held(tab);
    agent::forget(tab);
    inspect::forget(tab);
    console::forget(tab);
    forms::forget_tab(tab);
    signin::lower_now(tab);
    let Some(web) = WEBS.with_borrow_mut(|webs| webs.remove(&tab)) else {
        return;
    };
    shared(mtm, |shared| {
        for key in OBSERVED {
            // SAFETY: each key was added exactly once, in `register`.
            unsafe { web.removeObserver_forKeyPath(&shared.observer, &NSString::from_str(key)) };
        }
    });
    // SAFETY: plain calls on a live web view; the delegates are cleared so a page
    // still unloading can't call into a tab that is gone.
    unsafe {
        web.stopLoading();
        web.setNavigationDelegate(None);
        web.setUIDelegate(None);
    }
    web.removeFromSuperview();
}

/// Carries out one thing the model asked for.
pub fn perform(effect: Effect) {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    match effect {
        Effect::Load { tab, url } => {
            let page = web_view(mtm, tab);
            // A tab that slept has its own history to go back to: the page, its back
            // list and its scroll position, in one. A file starts from its address, as
            // its history comes back without the folder it may read.
            match sleep::take_memory(tab).filter(|_| !url.starts_with("file:")) {
                // SAFETY: the state WebKit gave this tab's view as it slept.
                Some(state) => unsafe {
                    note_navigation(&page);
                    page.setInteractionState(Some(&state));
                },
                None => load(&page, &url),
            }
        }
        Effect::Reload(tab) => {
            if let Some(web) = existing(tab) {
                again(&web, tab, false);
            }
        }
        Effect::ReloadFromOrigin(tab) => {
            if let Some(web) = existing(tab) {
                again(&web, tab, true);
            }
        }
        Effect::LoadFromOrigin { tab, url } => {
            let page = web_view(mtm, tab);
            load_from_origin(&page, &url);
        }
        Effect::Back(tab) => {
            // SAFETY: plain call on a live web view.
            let _ = existing(tab).map(|web| unsafe {
                note_navigation(&web);
                web.goBack()
            });
        }
        Effect::Forward(tab) => {
            // SAFETY: plain call on a live web view.
            let _ = existing(tab).map(|web| unsafe {
                note_navigation(&web);
                web.goForward()
            });
        }
        Effect::Stop(tab) => {
            // SAFETY: plain call on a live web view.
            let _ = existing(tab).map(|web| unsafe {
                note_navigation(&web);
                web.stopLoading();
            });
        }
        Effect::Discard(tab) => {
            sleep::take_memory(tab);
            discard(mtm, tab);
        }
        // The only tab was already new: the window goes, as Search closes it.
        Effect::CloseWindow => {
            if let Some(window) = window::main_window() {
                window.performClose(None);
            }
        }
        Effect::Sleep(tab) => sleep::try_sleep(tab, |_| {}),
        Effect::Retire { tab, since } => sleep::try_retire(tab, since),
        Effect::FocusPage(tab) => window::focus_page(existing(tab).as_deref()),
        Effect::Save(shape) => store::save_session(shape),
        Effect::SaveHistory(history, now) => store::save_history(history, now),
        Effect::SaveBookmarks(bookmarks) => store::save_bookmarks(bookmarks),
        Effect::Find(ask) => page_find::ask(&ask),
        Effect::ClearFind { tab, generation } => page_find::clear(tab, generation),
    }
}

fn load(web: &WKWebView, address: &str) {
    note_navigation(web);
    let Some(url) = NSURL::URLWithString(&NSString::from_str(address)) else {
        return;
    };
    // SAFETY: plain calls on a live web view with a valid URL.
    unsafe {
        if url.isFileURL() {
            // A local file may read the folder it is in, as Safari lets it.
            let folder = url
                .URLByDeletingLastPathComponent()
                .unwrap_or_else(|| url.clone());
            web.loadFileURL_allowingReadAccessToURL(&url, &folder);
        } else {
            web.loadRequest(&NSURLRequest::requestWithURL(&url));
        }
    }
}

/// The page asked for again, bypassing cached content: a file is read again with the
/// folder it may read, anything else with the cache left out of the request.
fn load_from_origin(web: &WKWebView, address: &str) {
    note_navigation(web);
    let Some(target) = NSURL::URLWithString(&NSString::from_str(address)) else {
        return;
    };
    if target.isFileURL() {
        load(web, address);
        return;
    }
    let request = NSURLRequest::requestWithURL_cachePolicy_timeoutInterval(
        &target,
        NSURLRequestCachePolicy::ReloadIgnoringLocalCacheData,
        60.0,
    );
    // SAFETY: a valid request on a live web view.
    unsafe { web.loadRequest(&request) };
}

/// ⌘R: the page asked for again. A view holding nothing — its first load never
/// committed (the server was down when it was asked for), or emptied since — has
/// nothing to reload: WebKit's `reload` on about:blank does nothing, so the address
/// is asked for afresh, as Search's `Tab.reload` does for a hollow view. A file is
/// read again with the folder it may read (see `load`).
fn again(web: &WKWebView, tab: TabId, from_origin: bool) {
    let navigation = note_navigation_at(tab, std::ptr::from_ref(web) as usize);
    let address = rt::read(|browser| browser.tab(tab).map(|t| t.url().to_owned())).flatten();
    // SAFETY: plain property reads on a live web view.
    let held = unsafe {
        web.URL()
            .and_then(|url| url.absoluteString())
            .map(|url| url.to_string())
            .unwrap_or_default()
    };
    let hollow = held.is_empty() || held == "about:blank";
    if let Some(address) = address.filter(|a| hollow || a.starts_with("file:")) {
        if from_origin {
            load_from_origin(web, &address);
        } else {
            load(web, &address);
        }
        return;
    }
    if from_origin {
        // Hard reload clears first: Tap's own icon for the page goes (icons::evict),
        // so the finished load probes it again, and every cache WebKit keeps goes
        // too (drop_caches): the page, its files, its favicon, and what service
        // workers cached. The page is then asked for from its origin clean.
        icons::evict(web);
        let web = web.retain();
        drop_caches(move || {
            // Another navigation, reload, or a replacement view owns the tab now.
            if !navigation_current(tab, &web, navigation.generation) {
                return;
            }
            // SAFETY: the view is still this tab's live view, on the main thread.
            unsafe { web.reloadFromOrigin() };
        });
        return;
    }
    // SAFETY: a plain call on a live web view.
    unsafe { web.reload() };
}

/// A hard reload's clear: every cache WebKit keeps — the disk and the memory cache
/// (pages, files, favicons), the fetch cache service workers write to, and the
/// old offline web application cache. Stored page data and cookies stay as they
/// are: a hard reload clears caches, it does not sign anything out.
fn drop_caches(then: impl FnOnce() + 'static) {
    let Some(mtm) = MainThreadMarker::new() else {
        then();
        return;
    };
    // SAFETY: WebKit's own type names, read as the constants they are.
    let types = unsafe {
        NSSet::from_slice(&[
            WKWebsiteDataTypeDiskCache,
            WKWebsiteDataTypeMemoryCache,
            WKWebsiteDataTypeFetchCache,
            WKWebsiteDataTypeOfflineWebApplicationCache,
        ])
    };
    let then = RefCell::new(Some(then));
    let done = RcBlock::new(move || {
        if let Some(then) = then.borrow_mut().take() {
            then();
        }
    });
    // SAFETY: the data store Tap's pages use, every record since the beginning of time.
    unsafe {
        WKWebsiteDataStore::defaultDataStore(mtm)
            .removeDataOfTypes_modifiedSince_completionHandler(
                &types,
                &NSDate::distantPast(),
                &done,
            );
    }
}

/// Reads what the observer watches and hands it to the model. For callers without a
/// key to go by; the observer itself takes the cheaper road below.
fn sync(web: &WKWebView) {
    let Some(tab) = tab_of(web) else { return };
    // SAFETY: plain property reads on a live web view.
    let (title, url, loading, progress, back, forward, secure) = unsafe {
        (
            web.title().map(|t| t.to_string()).unwrap_or_default(),
            web.URL()
                .and_then(|u| u.absoluteString())
                .map(|u| u.to_string())
                .unwrap_or_default(),
            web.isLoading(),
            web.estimatedProgress(),
            web.canGoBack(),
            web.canGoForward(),
            web.hasOnlySecureContent(),
        )
    };
    rt::dispatch(move |browser| {
        browser.page_url(tab, &url);
        browser.page_security(tab, secure);
        browser.page_title(tab, &title);
        browser.page_loading(tab, loading, progress);
        browser.page_history(tab, back, forward);
    });
}

/// Reads one watched property and hands it to the model. A load fires the observer
/// many times over, and re-reading all seven properties — five model calls each time
/// — for every one of them cost the main thread dearly. Loading and progress are read
/// together: the model takes them as one.
fn sync_one(web: &WKWebView, key: &str) {
    let Some(tab) = tab_of(web) else { return };
    if key == "fullscreenState" {
        // WebKit still has view-parenting work after this notification.
        dispatch2::DispatchQueue::main().exec_async(window::fullscreen_changed);
        return;
    }
    // SAFETY: plain property reads on a live web view, whichever key moved.
    let reads = || unsafe {
        match key {
            "title" => Reads::Title(web.title().map(|t| t.to_string()).unwrap_or_default()),
            "URL" => Reads::Address(
                web.URL()
                    .and_then(|u| u.absoluteString())
                    .map(|u| u.to_string())
                    .unwrap_or_default(),
            ),
            "loading" | "estimatedProgress" => {
                Reads::Load(web.isLoading(), web.estimatedProgress())
            }
            "canGoBack" | "canGoForward" => Reads::History(web.canGoBack(), web.canGoForward()),
            "hasOnlySecureContent" => Reads::Secure(web.hasOnlySecureContent()),
            _ => Reads::All,
        }
    };
    match reads() {
        Reads::Title(title) => rt::dispatch(move |b| b.page_title(tab, &title)),
        Reads::Address(url) => rt::dispatch(move |b| b.page_url(tab, &url)),
        Reads::Load(loading, progress) => {
            rt::dispatch(move |b| b.page_loading(tab, loading, progress));
        }
        Reads::History(back, forward) => rt::dispatch(move |b| b.page_history(tab, back, forward)),
        Reads::Secure(secure) => rt::dispatch(move |b| b.page_security(tab, secure)),
        Reads::All => sync(web),
    }
}

/// What one key's read brought back.
enum Reads {
    Title(String),
    Address(String),
    Load(bool, f64),
    History(bool, bool),
    Secure(bool),
    All,
}

fn process_ended(web: &WKWebView, end: PageEnd) {
    let Some(tab) = tab_of(web) else { return };
    // Before the model is told: a hard reload waiting on its cache clear must not
    // come back over whatever the model decides (made again once, when shown, or
    // left for Try again).
    navigation_lapsed(tab);
    // What the page asked is answered as dismissed: there is no page left to answer.
    dialogs::drop_held(tab);
    rt::dispatch(move |browser| {
        let site = browser
            .tab(tab)
            .and_then(|t| Url::parse(t.url()))
            .and_then(|u| u.host())
            .unwrap_or_default();
        let done = browser.process_ended(tab, end, Instant::now());
        // The reason and what was done are public; the site is not (Search #849).
        oslog::page_ended(end.name(), &site, done.said());
    });
}

define_class!(
    /// Every web view's navigation and UI delegate.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "TapWebDelegate"]
    struct WebDelegate;

    unsafe impl NSObjectProtocol for WebDelegate {}

    unsafe impl NSWindowDelegate for WebDelegate {
        #[unsafe(method(windowWillClose:))]
        fn popup_closing(&self, note: &NSNotification) {
            let Some(window) = note.object().and_then(|o| o.downcast::<NSWindow>().ok()) else {
                return;
            };
            popup_window_closed(&window);
        }
    }

    unsafe impl WKNavigationDelegate for WebDelegate {
        #[unsafe(method(webView:decidePolicyForNavigationAction:decisionHandler:))]
        fn decide(
            &self,
            web: &WKWebView,
            action: &WKNavigationAction,
            handler: &DynBlock<dyn Fn(WKNavigationActionPolicy)>,
        ) {
            handler.call((decide(web, action),));
        }

        #[unsafe(method(webView:didReceiveAuthenticationChallenge:completionHandler:))]
        fn challenged(
            &self,
            web: &WKWebView,
            challenge: &NSURLAuthenticationChallenge,
            handler: &DynBlock<dyn Fn(NSURLSessionAuthChallengeDisposition, *mut NSURLCredential)>,
        ) {
            dialogs::challenge(web, tab_of(web), challenge, handler);
        }

        #[unsafe(method(webView:decidePolicyForNavigationResponse:decisionHandler:))]
        fn decide_response(
            &self,
            web: &WKWebView,
            response: &WKNavigationResponse,
            handler: &DynBlock<dyn Fn(WKNavigationResponsePolicy)>,
        ) {
            note_status(web, response);
            handler.call((decide_response(response),));
        }

        #[unsafe(method(webView:didCommitNavigation:))]
        fn committed(&self, web: &WKWebView, _navigation: Option<&WKNavigation>) {
            // Shield is tuned for the site this page is now on, before its
            // requests gather: off for this site means off for the whole page.
            shield::tune(&controller_of(web));
            if let Some(tab) = tab_of(web) {
                console::clear(tab);
                signin::committed(tab);
                rt::dispatch(move |browser| browser.page_committed(tab));
            }
        }

        #[unsafe(method(webView:navigationAction:didBecomeDownload:))]
        fn action_download(&self, web: &WKWebView, _action: &WKNavigationAction, download: &WKDownload) {
            became_download(web, download);
        }

        #[unsafe(method(webView:navigationResponse:didBecomeDownload:))]
        fn response_download(&self, web: &WKWebView, _response: &WKNavigationResponse, download: &WKDownload) {
            became_download(web, download);
        }

        #[unsafe(method(webView:didFinishNavigation:))]
        fn finished(&self, web: &WKWebView, _navigation: Option<&WKNavigation>) {
            if let Some(tab) = tab_of(web) {
                rt::dispatch(move |browser| browser.page_finished(tab));
                icons::fetch(tab, web);
                forms::page_finished(tab);
            }
        }

        #[unsafe(method(webView:didFailProvisionalNavigation:withError:))]
        fn failed_early(&self, web: &WKWebView, _navigation: Option<&WKNavigation>, error: &NSError) {
            failed(web, error);
        }

        #[unsafe(method(webView:didFailNavigation:withError:))]
        fn failed_late(&self, web: &WKWebView, _navigation: Option<&WKNavigation>, error: &NSError) {
            failed(web, error);
        }

        #[unsafe(method(webViewWebContentProcessDidTerminate:))]
        fn ended(&self, web: &WKWebView) {
            process_ended(web, PageEnd::Unknown);
        }
    }

    unsafe impl WKUIDelegate for WebDelegate {
        #[unsafe(method(webView:runJavaScriptAlertPanelWithMessage:initiatedByFrame:completionHandler:))]
        fn alert(&self, web: &WKWebView, message: &NSString, frame: &WKFrameInfo, handler: &DynBlock<dyn Fn()>) {
            dialogs::alert_panel(web, tab_of(web), message, frame, handler);
        }

        #[unsafe(method(webView:runJavaScriptConfirmPanelWithMessage:initiatedByFrame:completionHandler:))]
        fn confirm(&self, web: &WKWebView, message: &NSString, frame: &WKFrameInfo, handler: &DynBlock<dyn Fn(Bool)>) {
            dialogs::confirm_panel(web, tab_of(web), message, frame, handler);
        }

        #[unsafe(method(webView:runJavaScriptTextInputPanelWithPrompt:defaultText:initiatedByFrame:completionHandler:))]
        fn prompt(
            &self,
            web: &WKWebView,
            message: &NSString,
            default_text: Option<&NSString>,
            frame: &WKFrameInfo,
            handler: &DynBlock<dyn Fn(*mut NSString)>,
        ) {
            dialogs::prompt_panel(web, tab_of(web), message, default_text, frame, handler);
        }

        #[unsafe(method(webView:runOpenPanelWithParameters:initiatedByFrame:completionHandler:))]
        fn choose_file(
            &self,
            web: &WKWebView,
            parameters: &WKOpenPanelParameters,
            frame: &WKFrameInfo,
            handler: &DynBlock<dyn Fn(*mut NSArray<NSURL>)>,
        ) {
            dialogs::open_panel(web, tab_of(web), parameters, frame, handler);
        }

        #[unsafe(method_id(webView:createWebViewWithConfiguration:forNavigationAction:windowFeatures:))]
        fn create(
            &self,
            web: &WKWebView,
            configuration: &WKWebViewConfiguration,
            _action: &WKNavigationAction,
            features: &WKWindowFeatures,
        ) -> Option<Retained<WKWebView>> {
            // A page asking for a window at its own size — a call, a sign-in, a
            // chat — gets a small window of that size while Settings says so
            // (`tabs.popupWindows`, Search's sized pop-ups); every other new
            // window is a tab, as before.
            // SAFETY: plain property reads on the features WebKit hands us.
            let sized = unsafe { features.width().is_some() || features.height().is_some() };
            if sized && PAGES.get().popups {
                Some(create_popup(self.mtm(), configuration, features))
            } else {
                create_tab(self.mtm(), web, configuration)
            }
        }

        #[unsafe(method(webViewDidClose:))]
        fn closed(&self, web: &WKWebView) {
            if close_popup(web) {
                return;
            }
            if let Some(tab) = tab_of(web) {
                rt::dispatch(move |browser| browser.close(tab));
            }
        }
    }

    impl WebDelegate {
        /// WebKit's private reason for a process ending: implemented, WebKit calls this
        /// *instead of* the public callback (Search #849, Dialogs.swift).
        #[unsafe(method(_webView:webContentProcessDidTerminateWithReason:))]
        fn ended_with(&self, web: &WKWebView, reason: NSInteger) {
            process_ended(web, PageEnd::from_webkit(reason));
        }

        /// A page asking to send notifications (Search's `askedForNotifications`):
        /// not in the public delegate, so WebKit calls it by this name. Only while
        /// Settings lets sites ask, only for the page's own origin, and the answer
        /// is kept per origin under Search's `capture.` keys, so a site is asked
        /// about once. What a site may then *send* is WebKit's own posting; this
        /// is only ever the asking.
        #[unsafe(method(_webView:requestNotificationPermissionForSecurityOrigin:decisionHandler:))]
        fn notify_permission(
            &self,
            web: &WKWebView,
            origin: &WKSecurityOrigin,
            handler: &DynBlock<dyn Fn(Bool)>,
        ) {
            notify_permission(web, origin, handler);
        }

        /// The window a page is shown in, for its `outerWidth`, `outerHeight`,
        /// `screenX` and `screenY`: not in the public delegate, so WebKit asks by this
        /// name, and unanswered they read 0. Apple's store bot check calls a zero
        /// `outerHeight` headless and its server then refuses the store's sign-in
        /// (HTTP 541), so this answers as Safari does, with the window's frame.
        #[unsafe(method(_webView:getWindowFrameWithCompletionHandler:))]
        fn window_frame(&self, web: &WKWebView, handler: &DynBlock<dyn Fn(NSRect)>) {
            handler.call((window_frame(web),));
        }
    }
);

/// The frame of the window a page is in, in screen coordinates (WebKit flips it for
/// the page). A tab behind the user's isn't in a window: it answers with Tap's, the
/// window it shows in when it comes forward.
fn window_frame(web: &WKWebView) -> NSRect {
    web.window()
        .or_else(window::main_window)
        .map_or_else(|| web.frame(), |window| window.frame())
}

impl WebDelegate {
    fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(());
        // SAFETY: NSObject's designated initialiser.
        unsafe { msg_send![super(this), init] }
    }
}

/// A page asked for a new window: it becomes a tab in front, beside the page that asked,
/// with the web view WebKit configured for it.
fn create_tab(
    mtm: MainThreadMarker,
    web: &WKWebView,
    configuration: &WKWebViewConfiguration,
) -> Option<Retained<WKWebView>> {
    let opener = tab_of(web);
    // WebKit's own configuration for this window, used once, as it asks. Its copy
    // predates the latest creation-only playback and privacy settings.
    make_with(configuration, PAGES.get());
    let fresh = inspect::make(mtm, configuration);
    let id = rt::update(|browser| browser.adopt(opener, true))?;
    register(mtm, id, &fresh);
    rt::settle();
    Some(fresh)
}

thread_local! {
    /// Sized pop-up windows and the page in each, kept until the page closes
    /// itself (`window.close`, answered in `closed`) — a pop-up is no tab, so
    /// nothing else holds its window up.
    static POPUPS: RefCell<Vec<(Retained<WKWebView>, Retained<NSWindow>)>> = const { RefCell::new(Vec::new()) };
}

/// A sized pop-up's small window: WebKit's configured view in a plain window at
/// the size the page asked for, clamped to what a screen can hold. It is not a
/// tab — the model never hears of it — and it goes when the page closes itself
/// or the window is closed and its page with it.
fn create_popup(
    mtm: MainThreadMarker,
    configuration: &WKWebViewConfiguration,
    features: &WKWindowFeatures,
) -> Retained<WKWebView> {
    make_with(configuration, PAGES.get());
    // SAFETY: WebKit's own configuration for this window, used once, as it asks.
    let fresh = unsafe {
        WKWebView::initWithFrame_configuration(WKWebView::alloc(mtm), NSRect::ZERO, configuration)
    };
    shared(mtm, |shared| {
        // SAFETY: the delegates live for the app's whole life in `SHARED`, longer
        // than any pop-up's view.
        unsafe {
            fresh.setNavigationDelegate(Some(ProtocolObject::from_ref(&*shared.delegate)));
            fresh.setUIDelegate(Some(ProtocolObject::from_ref(&*shared.delegate)));
            fresh.setAllowsBackForwardNavigationGestures(true);
            inspector::inspectable(&fresh);
        }
    });
    take_prefs(&fresh, PAGES.get());
    shield::tune(&controller_of(&fresh));
    // SAFETY: plain property reads on the features WebKit hands us.
    let (width, height) = unsafe {
        (
            features.width().map_or(640.0, |n| n.doubleValue()),
            features.height().map_or(480.0, |n| n.doubleValue()),
        )
    };
    let frame = NSRect::new(
        NSPoint::new(80.0, 80.0),
        NSSize::new(width.clamp(280.0, 1280.0), height.clamp(200.0, 960.0)),
    );
    // SAFETY: a fresh window on the main thread, kept in `POPUPS` below.
    let window = unsafe {
        NSWindow::initWithContentRect_styleMask_backing_defer(
            NSWindow::alloc(mtm),
            frame,
            NSWindowStyleMask::Titled
                | NSWindowStyleMask::Closable
                | NSWindowStyleMask::Miniaturizable
                | NSWindowStyleMask::Resizable,
            objc2_app_kit::NSBackingStoreType::Buffered,
            false,
        )
    };
    shared(mtm, |shared| {
        // The shared delegate outlives every popup and retains no popup.
        window.setDelegate(Some(ProtocolObject::from_ref(&*shared.delegate)));
    });
    // SAFETY: a fresh window on the main thread, before it is shown.
    unsafe { window.setReleasedWhenClosed(false) };
    window.setContentView(Some(&fresh));
    window.center();
    window.makeKeyAndOrderFront(None);
    POPUPS.with_borrow_mut(|popups| popups.push((fresh.clone(), window)));
    fresh
}

/// A pop-up's page while its window is the key one, for the Web Inspector's
/// keys (inspector): a pop-up is no tab, so the tab in front behind it is
/// not the page being looked at.
pub fn key_popup() -> Option<Retained<WKWebView>> {
    POPUPS.with_borrow(|popups| {
        popups
            .iter()
            .find(|(_, window)| window.isKeyWindow())
            .map(|(page, _)| page.clone())
    })
}

fn take_popup<T>(popups: &mut Vec<T>, matches: impl Fn(&T) -> bool) -> Option<T> {
    let at = popups.iter().position(matches)?;
    Some(popups.remove(at))
}

/// Removing first makes window.close and WebKit's subsequent delegate calls
/// re-entrant: only the first path can own and tear down the popup.
fn detach_popup(page: &WKWebView, window: &NSWindow) {
    // SAFETY: plain calls on the popup's live view and window on the main thread.
    unsafe {
        page.setNavigationDelegate(None);
        page.setUIDelegate(None);
        window.setDelegate(None);
        page.stopLoading();
    }
}

/// A pop-up's page closed itself: its window goes with it.
fn close_popup(web: &WKWebView) -> bool {
    let found = POPUPS.with_borrow_mut(|popups| {
        take_popup(popups, |(page, _)| ptr::eq(Retained::as_ptr(page), web))
    });
    let Some((page, window)) = found else {
        return false;
    };
    detach_popup(&page, &window);
    window.close();
    true
}

/// The red close button (or ⌘W) closed the window rather than the page asking.
fn popup_window_closed(window: &NSWindow) {
    let found = POPUPS.with_borrow_mut(|popups| {
        take_popup(popups, |(_, popup)| {
            ptr::eq(Retained::as_ptr(popup), window)
        })
    });
    if let Some((page, _)) = found {
        detach_popup(&page, window);
    }
}

/// `"scheme://host[:port]"`, the way an origin is kept for its answers (Search's
/// `Browser.origin`): a standard port is left off.
fn origin_string(scheme: &str, host: &str, port: NSInteger) -> String {
    let scheme = scheme.to_lowercase();
    let host = host.to_lowercase();
    let standard = (scheme == "https" && port == 443) || (scheme == "http" && port == 80);
    if port == 0 || standard {
        format!("{scheme}://{host}")
    } else {
        format!("{scheme}://{host}:{port}")
    }
}

/// What a notification ask is answered without asking you: the switch off, or an
/// answer already kept for the origin. `None` means ask.
fn notification_decision(ask_on: bool, remembered: Option<bool>) -> Option<bool> {
    if !ask_on {
        return Some(false);
    }
    remembered
}

/// The asking itself: a sheet over the page's window, or Tap's main window when
/// the asking tab is in the background. It never starts an app-modal run loop.
fn notify_permission(web: &WKWebView, origin: &WKSecurityOrigin, handler: &DynBlock<dyn Fn(Bool)>) {
    use objc2::Message as _;
    use tap_core::settings_index::{self as index, Prefs as _};
    // SAFETY: plain reads of the origin and the address WebKit hands us.
    let (scheme, host, port) = unsafe {
        (
            origin.protocol().to_string(),
            origin.host().to_string(),
            origin.port(),
        )
    };
    let site = origin_string(&scheme, &host, port);
    // Only the page's own origin may ask: a frame asking for another site is
    // refused without a sheet, as in Search.
    // SAFETY: a plain property read on a live web view.
    let page_matches = unsafe { web.URL() }.is_some_and(|url| {
        let page = origin_string(
            &url.scheme().map(|s| s.to_string()).unwrap_or_default(),
            &url.host().map(|s| s.to_string()).unwrap_or_default(),
            url.port().map_or(0, |n| n.integerValue()),
        );
        page == site
    });
    let kept = crate::prefs::Kept::new();
    let key = format!("capture.{site}|notifications");
    let remembered = kept.get(&key).and_then(|v| v.as_bool());
    let decided = notification_decision(index::flag(&kept, "notifications.ask"), remembered);
    if host.is_empty() || !page_matches {
        handler.call((Bool::NO,));
        return;
    }
    if let Some(allowed) = decided {
        handler.call((Bool::new(allowed),));
        return;
    }
    if std::env::var_os(identity::PROBE_ENV).is_some() {
        handler.call((Bool::NO,));
        return;
    }
    let handler = handler.copy();
    let web = web.retain();
    let question = move || {
        let mtm = MainThreadMarker::from(&*web);
        let alert = objc2_app_kit::NSAlert::new(mtm);
        alert.setMessageText(&NSString::from_str(&format!(
            "{host} asks to send notifications"
        )));
        alert.setInformativeText(&NSString::from_str(
            "Only a site you allow reaches your Mac's notifications.",
        ));
        alert.addButtonWithTitle(&NSString::from_str("Allow"));
        alert.addButtonWithTitle(&NSString::from_str("Don't Allow"));
        let once = std::cell::Cell::new(Some(handler));
        let block = RcBlock::new(move |answer: objc2_app_kit::NSModalResponse| {
            let Some(handler) = once.take() else { return };
            let allowed = answer == objc2_app_kit::NSAlertFirstButtonReturn;
            if answer != objc2_app_kit::NSModalResponseCancel {
                crate::prefs::Kept::new().set(&key, allowed.into());
            }
            handler.call((Bool::new(allowed),));
        });
        match web.window().or_else(window::main_window) {
            Some(window) => alert.beginSheetModalForWindow_completionHandler(&window, Some(&block)),
            // No sheet can be shown: refuse this request without remembering a
            // choice the user never made.
            None => block.call((objc2_app_kit::NSModalResponseCancel,)),
        }
    };
    question();
}

/// ⌘-click opens a link behind the page; a link to another app (mailto:, an app's own
/// scheme) goes to that app.
fn decide(web: &WKWebView, action: &WKNavigationAction) -> WKNavigationActionPolicy {
    // SAFETY: plain property reads on the action WebKit hands us. A target-less
    // action belongs to the new view WebKit creates, not to this view. A link that
    // says it is a file to keep (`<a download>`) is a download: left to load, nothing
    // happens and nothing says why.
    let (main_frame, keeps_file) = unsafe {
        (
            action
                .targetFrame()
                .is_some_and(|frame| frame.isMainFrame()),
            action.shouldPerformDownload(),
        )
    };
    // SAFETY: plain property reads on the action WebKit hands us.
    let (request_url, kind, modifiers) = unsafe {
        (
            action.request().URL(),
            action.navigationType(),
            action.modifierFlags(),
        )
    };
    let verdict = match &request_url {
        Some(request_url) => verdict(
            keeps_file,
            &request_url
                .scheme()
                .map(|s| s.to_string().to_lowercase())
                .unwrap_or_default(),
            command_link(kind, modifiers),
        ),
        None if keeps_file => Verdict::Download,
        None => Verdict::Allow,
    };
    // Only a navigation this page takes moves it on. A download, a tab opened
    // beside it or another app leaves the page where it is, and a hard reload
    // waiting on its cache clear must still find it there.
    if moves_page(main_frame, verdict) {
        note_navigation(web);
    }
    if verdict == Verdict::Download {
        return WKNavigationActionPolicy::Download;
    }
    if verdict == Verdict::Allow {
        return WKNavigationActionPolicy::Allow;
    }
    // Another app or a new tab: the address is there, or the verdict would have
    // been another.
    let Some(request_url) = request_url else {
        return WKNavigationActionPolicy::Cancel;
    };
    if verdict == Verdict::OtherApp {
        NSWorkspace::sharedWorkspace().openURL(&request_url);
        return WKNavigationActionPolicy::Cancel;
    }
    let opener = tab_of(web);
    let address = request_url
        .absoluteString()
        .map(|s| s.to_string())
        .unwrap_or_default();
    let foreground = command_link_foreground(modifiers);
    rt::dispatch(move |browser| {
        if let Some(url) = Url::parse(&address) {
            browser.open(Some(&url), foreground, opener);
        }
    });
    WKNavigationActionPolicy::Cancel
}

/// What a navigation action comes to, before WebKit's policy names it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Verdict {
    /// The page takes the navigation.
    Allow,
    /// A file to keep.
    Download,
    /// A link to another app: that app opens it.
    OtherApp,
    /// ⌘-click: a tab opens beside this page.
    NewTab,
}

/// A link that says it is a file to keep is a download; an address WebKit can't
/// show goes to its app; a ⌘-click opens a tab; the page takes the rest.
fn verdict(keeps_file: bool, scheme: &str, command_link: bool) -> Verdict {
    if keeps_file {
        Verdict::Download
    } else if !matches!(
        scheme,
        "http" | "https" | "file" | "about" | "data" | "blob" | ""
    ) {
        Verdict::OtherApp
    } else if command_link {
        Verdict::NewTab
    } else {
        Verdict::Allow
    }
}

/// Whether the action moves this page to its address: only then does it own what
/// the tab shows next.
fn moves_page(main_frame: bool, verdict: Verdict) -> bool {
    main_frame && verdict == Verdict::Allow
}

/// A command-click opens a tab whether its target is the main frame, an iframe,
/// or a new window. Shift keeps the established foreground/background meaning.
fn command_link(kind: WKNavigationType, modifiers: NSEventModifierFlags) -> bool {
    kind == WKNavigationType::LinkActivated && modifiers.contains(NSEventModifierFlags::Command)
}

fn command_link_foreground(modifiers: NSEventModifierFlags) -> bool {
    modifiers.contains(NSEventModifierFlags::Shift)
}

/// The main document's HTTP status, for Copy Tab Details and `tap info`.
fn note_status(web: &WKWebView, response: &WKNavigationResponse) {
    // SAFETY: plain property reads on the response WebKit hands us.
    let (main, answer) = unsafe { (response.isForMainFrame(), response.response()) };
    if let (true, Some(tab), Ok(http)) = (main, tab_of(web), answer.downcast::<NSHTTPURLResponse>())
    {
        inspect::note_status(tab, http.statusCode() as i64);
    }
}

/// What arrives is shown if WebKit can show it, and kept as a file if not, or if the
/// server says it is an attachment (Search's response policy).
fn decide_response(response: &WKNavigationResponse) -> WKNavigationResponsePolicy {
    // SAFETY: plain property reads on the response WebKit hands us.
    let (showable, answer) = unsafe { (response.canShowMIMEType(), response.response()) };
    let attachment = answer
        .downcast::<NSHTTPURLResponse>()
        .ok()
        .and_then(|http| http.valueForHTTPHeaderField(&NSString::from_str("Content-Disposition")))
        .is_some_and(|disposition| fetching::is_attachment(&disposition.to_string()));
    if attachment || !showable {
        WKNavigationResponsePolicy::Download
    } else {
        WKNavigationResponsePolicy::Allow
    }
}

/// The navigation became a download: it is kept until it ends, and a tab opened for it
/// alone goes.
fn became_download(web: &WKWebView, download: &WKDownload) {
    downloads::keep(MainThreadMarker::from(web), download, tab_of(web));
    if let Some(tab) = tab_of(web) {
        rt::dispatch(move |browser| browser.drop_empty(tab));
    }
}

/// A load that never arrived is said in place of the page. A load stopped on purpose
/// (another one started, Esc) is not a failure.
fn failed(web: &WKWebView, error: &NSError) {
    const CANCELLED: NSInteger = -999;
    // WebKit's own "frame load interrupted", which a download or a policy change gives.
    const INTERRUPTED: NSInteger = 102;
    let code = error.code();
    if code == CANCELLED || code == INTERRUPTED {
        return;
    }
    let Some(tab) = tab_of(web) else { return };
    let message = error.localizedDescription().to_string();
    rt::dispatch(move |browser| browser.page_failed(tab, &message));
}

/// Press Esc twice to leave full screen (`fullscreen.escapeTwice`, Search's
/// `FullScreenEscape.swift`): WebKit leaves on the first Escape it is given, so
/// the first press in a full screen — a page's own, or the window's macOS full
/// screen — is kept from it and a reminder goes up; a second within two seconds
/// goes on and leaves. The count is by the keys' own clock, and a held key's
/// repeats count for nothing. Search counts a press in its key monitor once its
/// own Escape jobs have passed it over; here the monitor is installed from this
/// file and only ever speaks for a full screen holding a page, so a find field
/// or a text field keeps its Escape.
mod escape {
    use std::{cell::Cell, ptr};

    use block2::RcBlock;
    use objc2::{MainThreadMarker, MainThreadOnly, rc::Retained, runtime::AnyObject};
    use objc2_app_kit::{
        NSEvent, NSEventMask, NSPanel, NSTextField, NSTextView, NSWindow, NSWindowOrderingMode,
        NSWindowStyleMask,
    };
    use objc2_foundation::{NSPoint, NSRect, NSSize, NSString};
    use objc2_web_kit::WKFullscreenState;

    use super::{POPUPS, WEBS};

    /// How long after the first press a second one still leaves.
    const WITHIN: f64 = 2.0;
    /// Escape's key code, as every Mac keyboard gives it.
    const ESCAPE: u16 = 53;

    thread_local! {
        static ON: Cell<bool> = const { Cell::new(false) };
        static TOKEN: std::cell::RefCell<Option<Retained<AnyObject>>> = const { std::cell::RefCell::new(None) };
        /// The window waiting for its second press (by address), and when the
        /// wait ends, on the key events' own clock.
        static WAITING: Cell<(usize, f64)> = const { Cell::new((0, 0.0)) };
        static KEEPS_KEYUP: Cell<bool> = const { Cell::new(false) };
        static PANEL: std::cell::RefCell<Option<Retained<NSPanel>>> = const { std::cell::RefCell::new(None) };
        static ROUND: Cell<u64> = const { Cell::new(0) };
    }

    /// Settings moved: the monitor is put up with the switch, and taken down
    /// without it, so off costs a page nothing at all.
    pub fn apply(on: bool) {
        ON.set(on);
        let installed = TOKEN.with_borrow(Option::is_some);
        if on && !installed {
            let block = RcBlock::new(move |event: std::ptr::NonNull<NSEvent>| {
                // SAFETY: AppKit hands a live event, for the call's length.
                let event = unsafe { event.as_ref() };
                if decided(event) {
                    std::ptr::NonNull::from(event).as_ptr()
                } else {
                    ptr::null_mut()
                }
            });
            // SAFETY: a local monitor for this app's own key events; the token
            // is kept in `TOKEN` for as long as it should live.
            let token = unsafe {
                NSEvent::addLocalMonitorForEventsMatchingMask_handler(
                    NSEventMask::KeyDown | NSEventMask::KeyUp,
                    &block,
                )
            };
            TOKEN.with_borrow_mut(|slot| *slot = token);
        } else if !on && installed {
            disarm();
            TOKEN.with_borrow_mut(|slot| {
                if let Some(token) = slot.take() {
                    // SAFETY: the token this monitor was given, removed once.
                    unsafe { NSEvent::removeMonitor(&token) };
                }
            });
        }
    }

    /// True lets the event go on its way; false keeps it.
    fn decided(event: &NSEvent) -> bool {
        if !ON.get() {
            return true;
        }
        let (kind, code) = (event.r#type(), event.keyCode());
        if code != ESCAPE {
            return true;
        }
        if kind == objc2_app_kit::NSEventType::KeyUp {
            if KEEPS_KEYUP.get() {
                KEEPS_KEYUP.set(false);
                return false;
            }
            return true;
        }
        if kind != objc2_app_kit::NSEventType::KeyDown {
            return true;
        }
        let Some(mtm) = MainThreadMarker::new() else {
            return true;
        };
        let Some(window) = event.window(mtm) else {
            return true;
        };
        // A text field's Escape is its own (a find field closing, a form giving
        // up): only a page holding the keys is guarded. While a field edits, the
        // window's first responder is the field editor (an NSTextView), not the
        // field itself, so a field editor is let through too.
        if let Some(held) = window.firstResponder() {
            let field = held.downcast_ref::<NSTextField>().is_some()
                || held
                    .downcast_ref::<NSTextView>()
                    .is_some_and(NSTextView::isFieldEditor);
            if field {
                return true;
            }
        }
        let at = Retained::as_ptr(&window) as usize;
        // Which full screen, if any: a page WebKit has in its own window, or
        // this window itself in macOS full screen with a page in it.
        // (This page is in the event's window, it fills it full screen.)
        let look = |web: &objc2_web_kit::WKWebView| -> (bool, bool) {
            // SAFETY: plain property reads on a live web view.
            unsafe {
                if web
                    .window()
                    .is_some_and(|w| Retained::as_ptr(&w) as usize == at)
                {
                    let state = web.fullscreenState();
                    let full = state == WKFullscreenState::InFullscreen
                        || state == WKFullscreenState::EnteringFullscreen;
                    return (true, full);
                }
            }
            (false, false)
        };
        let mut page_full = false;
        let mut has_page = false;
        WEBS.with_borrow(|webs| {
            for web in webs.values() {
                let (has, full) = look(web);
                has_page |= has;
                page_full |= full;
            }
        });
        if !page_full {
            POPUPS.with_borrow(|popups| {
                for (web, _) in popups {
                    let (has, full) = look(web);
                    has_page |= has;
                    page_full |= full;
                }
            });
        }
        let window_full = window.styleMask().contains(NSWindowStyleMask::FullScreen);
        if !(page_full || (window_full && has_page)) {
            return true;
        }
        // The event's own timestamp: the clock the count is kept by.
        let now = event.timestamp();
        if event.isARepeat() {
            // A held first press repeating: kept, and counts for nothing.
            return WAITING.with(|w| w.get().0 != at);
        }
        let (waiting_at, deadline) = WAITING.get();
        if waiting_at == at && now < deadline {
            disarm();
            if page_full {
                // WebKit's own way out: the press goes on to it.
                return true;
            }
            window.toggleFullScreen(None);
            return false;
        }
        WAITING.set((at, now + WITHIN));
        KEEPS_KEYUP.set(true);
        show(&window);
        let round = ROUND.get() + 1;
        ROUND.set(round);
        // The wait, on the wall clock, for the reminder's sake; the count
        // itself is by the events' timestamps above.
        let _ = dispatch2::DispatchQueue::main().after(
            dispatch2::DispatchTime::NOW.time(2_000_000_000),
            move || {
                if ROUND.get() == round {
                    WAITING.set((0, 0.0));
                    hide();
                }
            },
        );
        false
    }

    fn disarm() {
        WAITING.set((0, 0.0));
        ROUND.set(ROUND.get() + 1);
        hide();
    }

    /// The reminder: a small pill over the full screen, never key, the pointer
    /// through it, saying what the second press does.
    fn show(window: &NSWindow) {
        let Some(mtm) = MainThreadMarker::new() else {
            return;
        };
        let panel = PANEL.with_borrow_mut(|slot| {
            if let Some(panel) = slot {
                return panel.clone();
            }
            let panel = {
                NSPanel::initWithContentRect_styleMask_backing_defer(
                    NSPanel::alloc(mtm),
                    NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(300.0, 36.0)),
                    NSWindowStyleMask::Borderless | NSWindowStyleMask::NonactivatingPanel,
                    objc2_app_kit::NSBackingStoreType::Buffered,
                    false,
                )
            };
            // SAFETY: a fresh panel on the main thread, before it is shown.
            unsafe { panel.setReleasedWhenClosed(false) };
            panel.setIgnoresMouseEvents(true);
            panel.setOpaque(false);
            let ground =
                objc2_app_kit::NSColor::colorWithSRGBRed_green_blue_alpha(0.0, 0.0, 0.0, 0.72);
            panel.setBackgroundColor(Some(&ground));
            let words = NSTextField::labelWithString(
                &NSString::from_str("Press Esc again to exit full screen"),
                mtm,
            );
            let ink = objc2_app_kit::NSColor::whiteColor();
            words.setTextColor(Some(&ink));
            words.setAlignment(objc2_app_kit::NSTextAlignment::Center);
            words.setFrame(NSRect::new(
                NSPoint::new(0.0, 9.0),
                NSSize::new(300.0, 18.0),
            ));
            panel.setContentView(Some(&words));
            *slot = Some(panel.clone());
            panel
        });
        if let Some(parent) = panel.parentWindow()
            && !ptr::eq(parent.as_ref(), window)
        {
            parent.removeChildWindow(&panel);
        }
        let over = window.frame();
        panel.setFrame_display(
            NSRect::new(
                NSPoint::new(
                    over.origin.x + (over.size.width - 300.0) / 2.0,
                    over.origin.y + over.size.height - 80.0,
                ),
                NSSize::new(300.0, 36.0),
            ),
            false,
        );
        if panel.parentWindow().is_none() {
            // SAFETY: both windows live, on the main thread.
            unsafe { window.addChildWindow_ordered(&panel, NSWindowOrderingMode::Above) };
        }
        panel.orderFront(None);
    }

    fn hide() {
        PANEL.with_borrow(|slot| {
            if let Some(panel) = slot {
                if let Some(parent) = panel.parentWindow() {
                    parent.removeChildWindow(panel);
                }
                panel.orderOut(None);
            }
        });
    }
}

/// Whether the Mac is on its adapter, and word when that changes (Search's
/// `FrameRate` power watch): `IOKit` is not among Tap's linked frameworks, so its
/// few functions are found by name at run time, and a Mac where they can't be
/// found is taken to be on power, as Search takes it.
mod power {
    use std::{
        cell::Cell,
        ffi::{CString, c_char, c_void},
    };

    type Info = unsafe extern "C" fn() -> *mut c_void;
    type Providing = unsafe extern "C" fn(*mut c_void) -> *mut c_void;
    type Release = unsafe extern "C" fn(*mut c_void);
    type Source = unsafe extern "C" fn(extern "C" fn(*mut c_void), *mut c_void) -> *mut c_void;
    type RunLoop = unsafe extern "C" fn() -> *mut c_void;
    type AddSource = unsafe extern "C" fn(*mut c_void, *mut c_void, *mut c_void);

    struct Fns {
        copy_info: Info,
        providing: Providing,
        release: Release,
        create_source: Source,
        run_loop: RunLoop,
        add_source: AddSource,
        /// `kCFRunLoopCommonModes`, by address: a `CFString` kept by CoreFoundation.
        common_modes: usize,
    }

    thread_local! {
        static WATCHING: Cell<bool> = const { Cell::new(false) };
    }

    fn fns() -> Option<&'static Fns> {
        static FNS: std::sync::OnceLock<Option<Fns>> = std::sync::OnceLock::new();
        FNS.get_or_init(||
            // SAFETY: `load` only finds framework entry points by name.
            unsafe { load() })
            .as_ref()
    }

    /// Finds `IOKit`'s and CoreFoundation's entry points by name.
    ///
    /// # Safety
    /// The names are `IOKit`'s and CoreFoundation's own, with the signatures
    /// their headers give; a missing one loads nothing.
    unsafe fn load() -> Option<Fns> {
        // SAFETY: framework paths that ship with macOS; handles kept for the
        // app's life by never being closed.
        let iokit = unsafe {
            libc::dlopen(
                c"/System/Library/Frameworks/IOKit.framework/IOKit".as_ptr(),
                libc::RTLD_NOW,
            )
        };
        // SAFETY: as above, for CoreFoundation's framework path.
        let core = unsafe {
            libc::dlopen(
                c"/System/Library/Frameworks/CoreFoundation.framework/CoreFoundation".as_ptr(),
                libc::RTLD_NOW,
            )
        };
        if iokit.is_null() || core.is_null() {
            return None;
        }
        // SAFETY: as `load` says; each symbol is asked for before it is used.
        unsafe {
            let sym = |handle: *mut c_void, name: &str| -> *mut c_void {
                let Ok(name) = CString::new(name) else {
                    return ptr_null();
                };
                libc::dlsym(handle, name.as_ptr().cast::<c_char>())
            };
            let copy_info = sym(iokit, "IOPSCopyPowerSourcesInfo");
            let providing = sym(iokit, "IOPSGetProvidingPowerSourceType");
            let create_source = sym(iokit, "IOPSNotificationCreateRunLoopSource");
            let release = sym(core, "CFRelease");
            let run_loop = sym(core, "CFRunLoopGetMain");
            let add_source = sym(core, "CFRunLoopAddSource");
            let modes = sym(core, "kCFRunLoopCommonModes");
            if [
                copy_info,
                providing,
                create_source,
                release,
                run_loop,
                add_source,
                modes,
            ]
            .iter()
            .any(|p| p.is_null())
            {
                return None;
            }
            // SAFETY: the global is a CFStringRef; its address is what was found.
            let common_modes = *(modes.cast::<*mut c_void>()) as usize;
            Some(Fns {
                copy_info: std::mem::transmute::<*mut c_void, Info>(copy_info),
                providing: std::mem::transmute::<*mut c_void, Providing>(providing),
                release: std::mem::transmute::<*mut c_void, Release>(release),
                create_source: std::mem::transmute::<*mut c_void, Source>(create_source),
                run_loop: std::mem::transmute::<*mut c_void, RunLoop>(run_loop),
                add_source: std::mem::transmute::<*mut c_void, AddSource>(add_source),
                common_modes,
            })
        }
    }

    fn ptr_null() -> *mut c_void {
        std::ptr::null_mut()
    }

    /// On the adapter, or no battery to spare: only a laptop running on its
    /// battery says otherwise.
    pub fn on_power() -> bool {
        let Some(f) = fns() else { return true };
        // SAFETY: IOKit's own calls with the signatures above; the info is
        // released with CoreFoundation's, as its header asks.
        unsafe {
            let info = (f.copy_info)();
            if info.is_null() {
                return true;
            }
            let kind = (f.providing)(info);
            let battery = if kind.is_null() {
                false
            } else {
                // A CFString and an NSString are the same object told two
                // ways; read, never kept.
                let text = &*kind.cast::<objc2_foundation::NSString>();
                text.to_string() == "Battery Power"
            };
            (f.release)(info);
            !battery
        }
    }

    extern "C" fn changed(_context: *mut c_void) {
        dispatch2::DispatchQueue::main().exec_async(|| {
            super::apply_prefs(&crate::prefs::Kept::new());
        });
    }

    /// Told when the adapter is plugged or pulled, from now on. Made once.
    pub fn watch() {
        if WATCHING.get() {
            return;
        }
        let Some(f) = fns() else { return };
        // SAFETY: IOKit's run-loop source for power changes, added to the main
        // run loop and kept for the app's life, as Search keeps its.
        unsafe {
            let source = (f.create_source)(changed, ptr_null());
            if source.is_null() {
                return;
            }
            (f.add_source)((f.run_loop)(), source, f.common_modes as *mut c_void);
        }
        WATCHING.set(true);
    }
}

define_class!(
    /// Hears every web view's title, address, loading, progress and history change.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "TapWebObserver"]
    struct Observer;

    impl Observer {
        #[unsafe(method(observeValueForKeyPath:ofObject:change:context:))]
        fn observe(
            &self,
            _key: Option<&NSString>,
            object: Option<&AnyObject>,
            _change: Option<&NSDictionary<NSKeyValueChangeKey, AnyObject>>,
            context: *mut c_void,
        ) {
            let Some(web) = object.and_then(|o| o.downcast_ref::<WKWebView>()) else {
                return;
            };
            // Each watched key registered with its own address as the context, so
            // what a tick means is read back without an allocated copy of its name.
            let watched = OBSERVED
                .iter()
                .find(|watched| watched.as_ptr().cast::<c_void>() == context.cast_const());
            match watched {
                Some(key) => sync_one(web, key),
                // Not one of ours (a growth of the watched list mid-flight): read the lot.
                None => sync(web),
            }
        }
    }
);

impl Observer {
    fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(());
        // SAFETY: NSObject's designated initialiser.
        unsafe { msg_send![super(this), init] }
    }
}

#[cfg(test)]
mod tests {
    use objc2_app_kit::NSEventModifierFlags;
    use objc2_web_kit::WKNavigationType;
    use tap_core::browser::TabId;

    use super::{
        AUTOSCROLL_OFF, AUTOSCROLL_SCRIPT, DUSK_OFF, DUSK_SCRIPT, Navigation, Verdict,
        command_link, command_link_foreground, moves_page, navigation_current_at,
        navigation_lapsed, note_navigation_at, notification_decision, origin_string, take_popup,
        verdict,
    };

    #[test]
    fn origins_leave_standard_ports_off() {
        assert_eq!(
            origin_string("HTTPS", "Example.COM", 443),
            "https://example.com"
        );
        assert_eq!(
            origin_string("http", "example.com", 80),
            "http://example.com"
        );
        assert_eq!(
            origin_string("https", "example.com", 8443),
            "https://example.com:8443"
        );
        assert_eq!(
            origin_string("https", "example.com", 0),
            "https://example.com"
        );
    }

    #[test]
    fn notifications_are_decided_only_when_they_can_be() {
        // The switch off refuses without asking, whatever was kept before.
        assert_eq!(notification_decision(false, Some(true)), Some(false));
        assert_eq!(notification_decision(false, None), Some(false));
        // A kept answer is the answer.
        assert_eq!(notification_decision(true, Some(true)), Some(true));
        assert_eq!(notification_decision(true, Some(false)), Some(false));
        // Nothing kept: ask.
        assert_eq!(notification_decision(true, None), None);
    }

    #[test]
    fn command_links_open_tabs_and_shift_chooses_the_front() {
        assert!(command_link(
            WKNavigationType::LinkActivated,
            NSEventModifierFlags::Command
        ));
        assert!(!command_link(
            WKNavigationType::LinkActivated,
            NSEventModifierFlags::empty()
        ));
        assert!(!command_link(
            WKNavigationType::Other,
            NSEventModifierFlags::Command
        ));
        assert!(!command_link_foreground(NSEventModifierFlags::Command));
        assert!(command_link_foreground(
            NSEventModifierFlags::Command | NSEventModifierFlags::Shift
        ));
    }

    #[test]
    fn a_cache_completion_must_own_the_latest_navigation_and_view() {
        let tab = TabId(41);
        let first = note_navigation_at(tab, 100);
        assert!(navigation_current_at(tab, first));
        let second = note_navigation_at(tab, 100);
        assert!(!navigation_current_at(tab, first));
        assert!(navigation_current_at(tab, second));
        assert!(!navigation_current_at(
            tab,
            Navigation {
                identity: 101,
                generation: second.generation,
            }
        ));
    }

    #[test]
    fn only_a_navigation_the_main_frame_takes_owns_the_page() {
        assert!(moves_page(true, Verdict::Allow));
        for left_where_it_is in [Verdict::Download, Verdict::NewTab, Verdict::OtherApp] {
            assert!(!moves_page(true, left_where_it_is));
        }
        // An iframe's navigation, or one for a window WebKit is yet to make.
        assert!(!moves_page(false, Verdict::Allow));
        assert_eq!(verdict(true, "https", false), Verdict::Download);
        assert_eq!(verdict(false, "mailto", false), Verdict::OtherApp);
        assert_eq!(verdict(false, "https", true), Verdict::NewTab);
        assert_eq!(verdict(false, "https", false), Verdict::Allow);
        assert_eq!(verdict(false, "", false), Verdict::Allow);
    }

    #[test]
    fn a_command_click_download_or_other_app_leaves_a_hard_reload_pending() {
        let tab = TabId(43);
        let reload = note_navigation_at(tab, 100);
        for action in [
            (true, Verdict::NewTab),
            (true, Verdict::Download),
            (true, Verdict::OtherApp),
            (false, Verdict::Allow),
        ] {
            if moves_page(action.0, action.1) {
                note_navigation_at(tab, 100);
            }
        }
        assert!(
            navigation_current_at(tab, reload),
            "nothing that leaves the page where it is may cancel its reload"
        );
        if moves_page(true, Verdict::Allow) {
            note_navigation_at(tab, 100);
        }
        assert!(
            !navigation_current_at(tab, reload),
            "a real navigation does"
        );
    }

    #[test]
    fn a_process_ending_lapses_a_hard_reload_waiting_on_its_cache_clear() {
        let tab = TabId(44);
        let reload = note_navigation_at(tab, 100);
        assert!(navigation_current_at(tab, reload));
        navigation_lapsed(tab);
        assert!(
            !navigation_current_at(tab, reload),
            "the clear may finish, but may not reload a page whose process went"
        );
        // The model's own answer (made again once) starts a navigation of its own,
        // and only that one is current.
        let again = note_navigation_at(tab, 100);
        assert!(navigation_current_at(tab, again));
        assert!(!navigation_current_at(tab, reload));
        // A tab with nothing pending is left alone: nothing is made for it.
        navigation_lapsed(TabId(45));
        assert_eq!(note_navigation_at(TabId(45), 100).generation, 1);
    }

    #[test]
    fn popup_removal_is_one_shot_under_reentry() {
        let mut popups = vec![(1, "first"), (2, "second")];
        let taken = take_popup(&mut popups, |(id, _)| *id == 1);
        assert_eq!(taken, Some((1, "first")));
        assert_eq!(take_popup(&mut popups, |(id, _)| *id == 1), None);
        assert_eq!(popups, vec![(2, "second")]);
    }

    #[test]
    fn dusk_off_disarms_every_listener_and_on_brings_them_back_once() {
        assert!(DUSK_SCRIPT.contains("if (window.__tapDusk) { window.__tapDusk.on(); return; }"));
        assert!(DUSK_OFF.contains("window.__tapDusk.off()"));
        assert!(DUSK_OFF.contains("if (window.__tapDusk)"));
        // Every listener is added in one place and taken off in one place, each
        // behind a flag, so off and on can't stack a second copy.
        for once in [
            "addEventListener('DOMContentLoaded', apply)",
            "addEventListener('load', apply)",
            "addEventListener('change', apply)",
        ] {
            let adds = DUSK_SCRIPT.matches(once).count();
            let removes = DUSK_SCRIPT
                .matches(&once.replacen("addEventListener", "removeEventListener", 1))
                .count();
            assert_eq!((adds, removes), (1, 1), "{once}");
        }
        assert!(DUSK_SCRIPT.contains("if (listening) return;"));
        assert!(DUSK_SCRIPT.contains("if (!listening) return;"));
        assert!(DUSK_SCRIPT.contains("function off() { enabled = false; clear(); unlisten(); }"));
        assert!(
            DUSK_SCRIPT
                .contains("function on() {\n    enabled = true;\n    listen();\n    apply();\n  }")
        );
        assert!(DUSK_SCRIPT.contains("if (!enabled) return;"));
    }

    /// The script run against a small stand-in for a page, as `node` sees it: a dark
    /// frame over a light page is turned over; off lets go of the style and of every
    /// listener; on, in the same document, brings both back, and toggling ten times
    /// leaves one of each.
    #[test]
    fn dusk_comes_back_whole_after_off_in_the_same_document() {
        let script = format!(
            "const duskSource = {};\n{}",
            serde_json::to_string(DUSK_SCRIPT).unwrap(),
            r"
const assert = require('assert');
let dark = true;
const listeners = [];
const listens = (target) => ({
  addEventListener(type, fn) { listeners.push([target, type, fn]); },
  removeEventListener(type, fn) {
    const at = listeners.findIndex(([t, k, f]) => t === target && k === type && f === fn);
    if (at < 0) throw new Error('removed a listener never added: ' + type);
    listeners.splice(at, 1);
  },
});
const head = { children: [], appendChild(node) { head.children.push(node); return node; } };
const body = {};
globalThis.document = Object.assign({
  body, documentElement: {}, head,
  createElement() { return { textContent: '', removed: false, remove() { this.removed = true; } }; },
}, listens('document'));
globalThis.addEventListener = listens('window').addEventListener;
globalThis.removeEventListener = listens('window').removeEventListener;
globalThis.getComputedStyle = () => ({ backgroundColor: 'rgb(255, 255, 255)' });
globalThis.matchMedia = () => Object.assign({ get matches() { return dark; } }, listens('scheme'));
globalThis.window = globalThis;
const run = () => (0, eval)(duskSource);
const styles = () => head.children.filter(s => !s.removed);
const fire = (type) => listeners.filter(([, k]) => k === type).forEach(([, , fn]) => fn());
run();
assert.equal(styles().length, 1, 'a light page in a dark frame is turned over');
assert.equal(listeners.length, 3, 'DOMContentLoaded, load and the scheme change');
globalThis.window.__tapDusk.off();
assert.equal(styles().length, 0, 'off lets go of the style');
assert.equal(listeners.length, 0, 'and of every listener');
// The scheme changes while off: nothing comes back on its own.
dark = false; fire('change'); dark = true;
assert.equal(styles().length, 0);
run();
assert.equal(styles().length, 1, 'on, in the same document, turns the page over again');
assert.equal(listeners.length, 3, 'with its listeners back, once each');
// Each listener is back at its post: the scheme changing, and a load.
dark = false; fire('change');
assert.equal(styles().length, 0, 'the scheme change reaches the page again');
dark = true; fire('load');
assert.equal(styles().length, 1, 'and so does a load');
for (let i = 0; i < 10; i++) { globalThis.window.__tapDusk.off(); run(); }
assert.equal(styles().length, 1);
assert.equal(listeners.length, 3, 'ten toggles leave one of each');
dark = false; fire('change');
assert.equal(styles().length, 0, 'a frame that is not dark is left as its site made it');
dark = true; fire('change');
assert.equal(styles().length, 1);
globalThis.window.__tapDusk.off(); globalThis.window.__tapDusk.off();
assert.equal(listeners.length, 0, 'off twice removes nothing twice');
console.log('dusk tests passed');
"
        );
        let output = std::process::Command::new("node")
            .arg("-e")
            .arg(&script)
            .output()
            .expect("run the dusk JavaScript fixture");
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success() && stdout.contains("dusk tests passed"),
            "stdout: {stdout}\nstderr: {stderr}"
        );
    }

    #[test]
    fn autoscroll_off_tears_down_the_active_session_and_listeners() {
        assert!(AUTOSCROLL_OFF.contains("window.__tapAutoScrollDisable()"));
        for teardown in [
            "cancelAnimationFrame(active.frame)",
            "active.badge.remove()",
            "document.documentElement.style.cursor = active.cursor",
            "removeEventListener('mousemove', move, true)",
            "removeEventListener('mousedown', down, true)",
            "removeEventListener('wheel', stop, true)",
            "document.removeEventListener('visibilitychange', stop)",
        ] {
            assert!(AUTOSCROLL_SCRIPT.contains(teardown), "missing {teardown}");
        }
    }
}
