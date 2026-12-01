//! Sign-ins on a page, the browser's half (Search's `hang`, `pick`, `onCredentials` and
//! the `PasswordOffer` bar): a found form fills itself in with the newest account kept
//! for the site, and with the caret in a sign-in box the accounts hang from the box, a
//! click switching to another. After a sign-in that took, the password is offered a place
//! in the keychain, in a bar at the bottom of the page.
//!
//! A deliberate departure from Search, which fills nothing on its own: opening a login
//! page signs you most of the way in, and the list is there to switch accounts.
//!
//! A page that came over plain http can have been written by anyone on the way; it is
//! offered only what was kept from plain http too.

use std::{cell::RefCell, collections::HashMap, time::Instant};

use objc2::{
    AllocAnyThread, MainThreadMarker, MainThreadOnly, define_class, msg_send,
    rc::Retained,
    runtime::{AnyObject, NSObject, NSObjectProtocol, Sel},
    sel,
};
use objc2_app_kit::{
    NSAutoresizingMaskOptions, NSBezierPath, NSButton, NSColor, NSControlSize, NSEvent,
    NSFontAttributeName, NSForegroundColorAttributeName, NSImage, NSImageView, NSResponder,
    NSTextField, NSTrackingArea, NSTrackingAreaOptions, NSView,
};
use objc2_foundation::{NSAttributedString, NSDictionary, NSPoint, NSRect, NSSize, NSString};
use objc2_web_kit::WKWebView;
use tap_core::browser::TabId;

use crate::{forms, palette, prefs, rt, vault, web, window};

/// A row's height, the card's padding, and the room left for its shadow.
const ROW: f64 = 38.0;
const PAD: f64 = 5.0;
const SHADOW: f64 = 16.0;
/// At most this many accounts hang from a box.
const MOST: usize = 5;
/// A page can put the caret in a sign-in box itself: a click already on its way is not a
/// choice, so the list takes none for its first half second, as Chrome's does.
const SETTLING: f64 = 0.5;

/// The list up under a box.
struct Up {
    tab: TabId,
    /// The page it was made for: a click fills only a page that still is that one.
    host: String,
    clear: bool,
    /// Hung from a first step's name box: a pick puts in the name alone.
    name_only: bool,
    logins: Vec<vault::Kept>,
    shown: Instant,
    hover: Option<usize>,
}

/// A name and password a page has just sent, waiting for an answer.
struct Offer {
    host: String,
    user: String,
    password: String,
    clear: bool,
    /// The same account is kept already, with another password.
    changed: bool,
}

#[derive(Clone, PartialEq)]
struct Looked {
    tab: TabId,
    host: String,
    clear: bool,
    name: bool,
    wide: bool,
}

#[derive(Default)]
struct Generations {
    field: u64,
    page: u64,
}

#[derive(Default)]
struct State {
    up: Option<Up>,
    /// The page whose accounts were looked up for the box the caret is in: the box says
    /// where it is on every frame of a scroll, and the keychain is asked once per box.
    looked: Option<Looked>,
    /// The latest position of `looked`, including while its keychain answer is in flight.
    looked_spot: Option<NSRect>,
    /// Async reads only land on the field and document that asked for them.
    generations: HashMap<TabId, Generations>,
    /// Where every field and document id comes from: one count for the whole process,
    /// never reused. A tab forgotten and a tab made since with the same id never share
    /// one, so no answer of the first lands on the second.
    serial: u64,
    /// Picked into: the list doesn't come straight back for the box still in use.
    picked_into: Option<TabId>,
    /// Filled on its own: the page the form was found on. Once per page — a refill
    /// would type over what was just typed — cleared for a new document.
    filled: HashMap<TabId, (String, bool)>,
    /// Counts lowerings asked for: one overtaken by the caret coming back does nothing.
    lowering: u64,
    offer: Option<Offer>,
    card: Option<Retained<Card>>,
    bar: Option<Bar>,
}

struct Bar {
    pill: Retained<Pill>,
    icon: Retained<NSImageView>,
    words: Retained<NSTextField>,
    save: Retained<NSButton>,
    later: Retained<NSButton>,
    never: Retained<NSButton>,
    _target: Retained<Target>,
    /// Counts what the bar has said: a word that has had its time goes only if nothing
    /// came after it.
    said: u64,
}

thread_local! {
    static STATE: RefCell<State> = RefCell::new(State::default());
}

fn fills() -> bool {
    use tap_core::settings_index as index;
    index::flag(&prefs::Kept::new(), "passwords.fill")
}

fn saves() -> bool {
    use tap_core::settings_index as index;
    index::flag(&prefs::Kept::new(), "passwords.save")
}

fn active() -> Option<TabId> {
    rt::read(tap_core::browser::Browser::active).flatten()
}

fn next_id(state: &mut State) -> u64 {
    state.serial = state.serial.wrapping_add(1);
    state.serial
}

fn next_field_generation(state: &mut State, tab: TabId) -> u64 {
    let id = next_id(state);
    state.generations.entry(tab).or_default().field = id;
    id
}

/// The committed document's id; a fresh one for a tab that has none yet.
fn page_generation(state: &mut State, tab: TabId) -> u64 {
    if state.generations.get(&tab).is_none_or(|g| g.page == 0) {
        let id = next_id(state);
        state.generations.entry(tab).or_default().page = id;
    }
    state.generations[&tab].page
}

fn next_page_generation(state: &mut State, tab: TabId) -> u64 {
    let id = next_id(state);
    state.generations.entry(tab).or_default().page = id;
    id
}

fn field_answer_current(
    state: &State,
    tab: TabId,
    field: u64,
    page: u64,
    looked: &Looked,
) -> Option<NSRect> {
    let generations = state.generations.get(&tab)?;
    (generations.field == field
        && generations.page == page
        && state.looked.as_ref() == Some(looked))
    .then_some(state.looked_spot?)
}

fn autofill_answer_current(state: &State, tab: TabId, page: u64, host: &str, clear: bool) -> bool {
    state.generations.get(&tab).is_some_and(|g| g.page == page)
        && state
            .filled
            .get(&tab)
            .is_some_and(|(h, c)| h == host && *c == clear)
}

fn field_accounts(
    mut kept: Vec<vault::Kept>,
    clear: bool,
    given: Option<&str>,
) -> Vec<vault::Kept> {
    kept.retain(|k| !clear || k.clear);
    // The account whose name the step before was sent with comes first.
    if let Some(given) = given
        && let Some(at) = kept.iter().position(|k| k.user.eq_ignore_ascii_case(given))
    {
        let first = kept.remove(at);
        kept.insert(0, first);
    }
    kept.truncate(MOST);
    kept
}

// MARK: - the list under a box

/// The caret moved into a sign-in box (`rect`, in the page's CSS pixels), or out of one
/// (`None`).
pub fn field(
    tab: TabId,
    web: &WKWebView,
    rect: Option<NSRect>,
    passwords: bool,
    name: bool,
    wide: bool,
) {
    let Some(rect) = rect else {
        let mine = STATE.with_borrow_mut(|s| {
            next_field_generation(s, tab);
            if s.looked.as_ref().is_some_and(|l| l.tab == tab) {
                s.looked = None;
                s.looked_spot = None;
            }
            if s.picked_into == Some(tab) {
                s.picked_into = None;
            }
            s.up.as_ref().is_some_and(|u| u.tab == tab)
        });
        if mine {
            lower_soon(tab);
        }
        return;
    };
    STATE.with_borrow_mut(|s| s.lowering += 1);
    if active() != Some(tab) || STATE.with_borrow(|s| s.picked_into == Some(tab)) {
        return;
    }
    let Some((scheme, host)) = forms::page(web) else {
        return;
    };
    if scheme != "https" && scheme != "http" {
        return;
    }
    let clear = scheme == "http";
    let spot = spot(web, rect);
    let looked = Looked {
        tab,
        host: host.clone(),
        clear,
        name,
        wide,
    };
    // The same box, moved by a scroll: the list follows it and keeps the moment it came
    // up; a box with no accounts stays without until the caret leaves. A pending answer
    // uses this latest position too.
    if STATE.with_borrow_mut(|s| {
        if s.looked.as_ref() == Some(&looked) {
            s.looked_spot = Some(spot);
            true
        } else {
            false
        }
    }) {
        if STATE.with_borrow(|s| s.up.as_ref().is_some_and(|u| u.tab == tab)) {
            place(spot);
        }
        return;
    }
    let (field_generation, page_generation) = STATE.with_borrow_mut(|s| {
        let field = next_field_generation(s, tab);
        let page = page_generation(s, tab);
        s.looked = Some(looked.clone());
        s.looked_spot = Some(spot);
        (field, page)
    });
    // Never leave the previous box's accounts clickable while this box is looked up.
    lower_now(tab);
    if !fills() || !passwords {
        return;
    }
    // Passwords only for a box that goes with one, and Search's rule for a box that
    // only might be a sign-in's: this host's own accounts, never the rest of the site's.
    let bare = host.strip_prefix("www.").unwrap_or(&host).to_owned();
    let given = forms::given_name(tab, &host);
    // Keychain matching can prompt or block; only plain values cross to the worker.
    std::thread::spawn(move || {
        let kept = field_accounts(vault::kept_matching(&bare, wide), clear, given.as_deref());
        dispatch2::DispatchQueue::main().exec_async(move || {
            show_field_accounts(tab, &looked, field_generation, page_generation, kept);
        });
    });
}

/// Lands a field's background read on the main thread, if that field and page still own
/// the list. The latest scroll position is read here rather than captured by the worker.
fn show_field_accounts(
    tab: TabId,
    looked: &Looked,
    field_generation: u64,
    page_generation: u64,
    kept: Vec<vault::Kept>,
) {
    let Some(spot) = STATE
        .with_borrow(|s| field_answer_current(s, tab, field_generation, page_generation, looked))
    else {
        return;
    };
    if active() != Some(tab) {
        STATE.with_borrow_mut(|s| {
            if field_answer_current(s, tab, field_generation, page_generation, looked).is_some() {
                s.looked = None;
                s.looked_spot = None;
            }
        });
        return;
    }
    let Some(web) = web::existing(tab) else {
        return;
    };
    let Some((scheme, host)) = forms::page(&web) else {
        return;
    };
    if host != looked.host
        || (scheme == "http") != looked.clear
        || (scheme != "https" && scheme != "http")
    {
        return;
    }
    if kept.is_empty() {
        lower_now(tab);
        return;
    }
    let rows = kept.len();
    STATE.with_borrow_mut(|s| {
        s.up = Some(Up {
            tab,
            host: looked.host.clone(),
            clear: looked.clear,
            name_only: looked.name,
            logins: kept,
            shown: Instant::now(),
            hover: None,
        });
    });
    show(spot, rows);
}

/// A sign-in form found on the page: the newest account kept for the site goes in on
/// its own, without waiting for the caret. The list still hangs from a box when the
/// caret goes in, to switch accounts. Once per page: the page tells again a moment
/// later, and a refill would type over what was just typed.
pub fn autofill(tab: TabId, web: &WKWebView) {
    if !fills() {
        return;
    }
    let Some((scheme, host)) = forms::page(web) else {
        return;
    };
    if scheme != "https" && scheme != "http" {
        return;
    }
    let clear = scheme == "http";
    let done = STATE.with_borrow(|s| {
        s.filled
            .get(&tab)
            .is_some_and(|(h, c)| *h == host && *c == clear)
    });
    if done {
        return;
    }
    // Marked before matching: the page tells again a moment later, and one page has only
    // one lookup and fill in flight. Cleared if there is no account or the boxes refuse it.
    let page_generation = STATE.with_borrow_mut(|s| {
        let page = page_generation(s, tab);
        s.filled.insert(tab, (host.clone(), clear));
        page
    });
    // A password form's accounts: the site's other hosts' too, as a focused box beside
    // a password is offered. A page over plain http only what was kept in the clear.
    let bare = host.strip_prefix("www.").unwrap_or(&host).to_owned();
    let given = forms::given_name(tab, &host);
    std::thread::spawn(move || {
        let kept: Vec<vault::Kept> = vault::kept_matching(&bare, true)
            .into_iter()
            .filter(|k| !clear || k.clear)
            .collect();
        let login = pick_for_autofill(&kept, given.as_deref())
            .as_ref()
            .and_then(vault::login);
        dispatch2::DispatchQueue::main().exec_async(move || {
            if !STATE
                .with_borrow(|s| autofill_answer_current(s, tab, page_generation, &host, clear))
            {
                return;
            }
            let Some(login) = login else {
                STATE.with_borrow_mut(|s| s.filled.remove(&tab));
                return;
            };
            let Some(web) = web::existing(tab) else {
                return;
            };
            // The tab may have gone somewhere else while the secret was read: what was
            // looked up for one site is never put into another's page.
            let Some((now, now_host)) = forms::page(&web) else {
                return;
            };
            if now_host != host || (now == "http") != clear {
                return;
            }
            let user = login.user.clone();
            let password = login.password.clone();
            let expected_host = host.clone();
            forms::autofill(&web, &user, &password, &now, &now_host, move |worked| {
                let current = STATE.with_borrow(|s| {
                    autofill_answer_current(s, tab, page_generation, &expected_host, clear)
                });
                if !current {
                    return;
                }
                if worked {
                    vault::touch(&login);
                } else {
                    // Typed into or gone: a later form may still take it.
                    STATE.with_borrow_mut(|s| s.filled.remove(&tab));
                }
            });
        });
    });
}

/// The account a found form fills itself in with: `kept`, newest first as
/// `vault::kept_matching` answers, or the name the step before was sent with when it is
/// among them. Pure, so it can be tested without the keychain.
fn pick_for_autofill(kept: &[vault::Kept], given: Option<&str>) -> Option<vault::Kept> {
    if kept.is_empty() {
        return None;
    }
    if let Some(given) = given
        && let Some(found) = kept.iter().find(|k| k.user.eq_ignore_ascii_case(given))
    {
        return Some(found.clone());
    }
    Some(kept[0].clone())
}

/// A new document is committed in the tab: it may fill itself in, and the reads the
/// last document started — its form's, a box's — are inert from here, whenever their
/// answers come.
///
/// This is the document's boundary, not the load finishing: a form the page's script
/// found and is still reading for when the load finishes fills in after all, and a box
/// the page focused itself keeps the list its read brings. The load finishing only
/// judges a sign-in sent before it (`forms::page_finished`).
pub fn committed(tab: TabId) {
    STATE.with_borrow_mut(|s| commit(s, tab));
    lower_now(tab);
}

fn commit(state: &mut State, tab: TabId) {
    next_field_generation(state, tab);
    next_page_generation(state, tab);
    if state
        .looked
        .as_ref()
        .is_some_and(|looked| looked.tab == tab)
    {
        state.looked = None;
        state.looked_spot = None;
    }
    state.filled.remove(&tab);
}

/// A tab gone: its filled mark and answers go with it.
pub fn forget_tab(tab: TabId) {
    STATE.with_borrow_mut(|s| forget(s, tab));
}

fn forget(state: &mut State, tab: TabId) {
    state.filled.remove(&tab);
    state.generations.remove(&tab);
    if state
        .looked
        .as_ref()
        .is_some_and(|looked| looked.tab == tab)
    {
        state.looked = None;
        state.looked_spot = None;
    }
}

/// The box's rect in the stage's points: CSS pixels times the page's zoom and
/// magnification, from the page's top-left origin into the web view's own
/// (unflipped, bottom-left) space, then the stage's.
fn spot(web: &WKWebView, rect: NSRect) -> NSRect {
    // SAFETY: plain property reads on a live web view.
    let (scale, flipped, height) = unsafe {
        let view: &NSView = web.as_ref();
        let scale = web.pageZoom() * web.magnification();
        (
            if scale > 0.0 { scale } else { 1.0 },
            view.isFlipped(),
            view.bounds().size.height,
        )
    };
    let y = if flipped {
        rect.origin.y * scale
    } else {
        height - (rect.origin.y + rect.size.height) * scale
    };
    let local = NSRect::new(
        NSPoint::new(rect.origin.x * scale, y),
        NSSize::new(rect.size.width * scale, rect.size.height * scale),
    );
    match window::stage() {
        Some(stage) => web.convertRect_toView(local, Some(&stage)),
        None => local,
    }
}

fn card_size(rows: usize, spot: NSRect) -> NSSize {
    #[allow(clippy::cast_precision_loss)] // a handful of rows
    let height = rows as f64 * ROW + 2.0 * PAD;
    NSSize::new(spot.size.width.clamp(260.0, 380.0), height)
}

fn show(spot: NSRect, rows: usize) {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let Some(stage) = window::stage() else { return };
    let card = STATE.with_borrow_mut(|s| s.card.get_or_insert_with(|| Card::new(mtm)).clone());
    // SAFETY: a plain read of a live view's superview.
    if unsafe { card.superview() }.as_deref() != Some(&*stage) {
        card.removeFromSuperview();
        stage.addSubview(&card);
    }
    let size = card_size(rows, spot);
    card.setFrameSize(NSSize::new(
        size.width + 2.0 * SHADOW,
        size.height + 2.0 * SHADOW,
    ));
    place(spot);
    card.setHidden(false);
    card.setNeedsDisplay(true);
}

/// Under the box, or over it when there is no room below; inside the stage either way.
fn place(spot: NSRect) {
    let Some(stage) = window::stage() else { return };
    let Some(card) = STATE.with_borrow(|s| s.card.clone()) else {
        return;
    };
    let bounds = stage.bounds();
    let size = card.frame().size;
    let inner = size.height - 2.0 * SHADOW;
    let below = spot.origin.y + spot.size.height + 4.0;
    let top = if below + inner > bounds.size.height && spot.origin.y - 4.0 - inner > 0.0 {
        spot.origin.y - 4.0 - inner
    } else {
        below
    };
    let x = spot
        .origin
        .x
        .min(bounds.size.width - (size.width - 2.0 * SHADOW) - 8.0)
        .max(8.0);
    card.setFrameOrigin(NSPoint::new(x - SHADOW, top - SHADOW));
}

/// Taken down a beat after the caret leaves, not the same instant: clicking a row can
/// take the caret out of the page first, and a list gone on the way down is never
/// clicked.
fn lower_soon(tab: TabId) {
    let ticket = STATE.with_borrow_mut(|s| {
        s.lowering += 1;
        s.lowering
    });
    let later = dispatch2::DispatchTime::NOW.time(200_000_000);
    let _ = dispatch2::DispatchQueue::main().after(later, move || {
        if STATE.with_borrow(|s| s.lowering == ticket) {
            lower_now(tab);
        }
    });
}

/// Takes the list down at once, if it is `tab`'s.
pub fn lower_now(tab: TabId) {
    let card = STATE.with_borrow_mut(|s| {
        if s.up.as_ref().is_some_and(|u| u.tab == tab) {
            s.up = None;
            s.card.clone()
        } else {
            None
        }
    });
    if let Some(card) = card {
        card.setHidden(true);
    }
}

/// Another tab came to the front, or none: the list goes and its pending field answer
/// may not reopen it. The next focus message looks the box up afresh.
pub fn tab_changed() {
    let front = active();
    let up = STATE.with_borrow_mut(|s| {
        if let Some(tab) = s.looked.as_ref().map(|looked| looked.tab)
            && front != Some(tab)
        {
            next_field_generation(s, tab);
            s.looked = None;
            s.looked_spot = None;
        }
        s.up.as_ref().map(|u| u.tab)
    });
    if let Some(tab) = up
        && front != Some(tab)
    {
        lower_now(tab);
    }
}

/// One of the accounts in the list, picked.
fn pick(row: usize) {
    let Some(up) = STATE.with_borrow_mut(|s| {
        let up = s.up.as_ref()?;
        if up.shown.elapsed().as_secs_f64() < SETTLING || row >= up.logins.len() {
            return None;
        }
        s.up.take()
    }) else {
        return;
    };
    lower_hidden();
    let Some(web) = web::existing(up.tab) else {
        return;
    };
    // The tab may have gone somewhere else while the list was up: what was offered for
    // one site is never put into another's page.
    let Some((scheme, host)) = forms::page(&web) else {
        return;
    };
    if host != up.host || (scheme == "http") != up.clear {
        return;
    }
    STATE.with_borrow_mut(|s| s.picked_into = Some(up.tab));
    let kept = up.logins[row].clone();
    if up.name_only {
        forms::fill(&web, &kept.user, None, &scheme, &host, |_| {});
        return;
    }
    // Read the selected secret off the main thread.
    let tab = up.tab;
    std::thread::spawn(move || {
        let login = vault::login(&kept);
        dispatch2::DispatchQueue::main().exec_async(move || {
            let Some(login) = login else {
                return say("The keychain didn't hand that password over");
            };
            let Some(web) = web::existing(tab) else {
                return;
            };
            forms::fill(
                &web,
                &login.user,
                Some(&login.password),
                &scheme,
                &host,
                |worked| {
                    if !worked {
                        say("Couldn't find the sign-in fields anymore");
                    }
                },
            );
            vault::touch(&login);
        });
    });
}

fn lower_hidden() {
    if let Some(card) = STATE.with_borrow(|s| s.card.clone()) {
        card.setHidden(true);
    }
}

define_class!(
    /// The accounts under a sign-in box: a card like the field's, one row each.
    #[unsafe(super(NSView, NSResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "TapSignInCard"]
    struct Card;

    impl Card {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }

        #[unsafe(method(drawRect:))]
        fn draw_rect(&self, _dirty: NSRect) {
            self.draw();
        }

        #[unsafe(method(acceptsFirstMouse:))]
        fn accepts_first_mouse(&self, _event: Option<&NSEvent>) -> bool {
            true
        }

        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, event: &NSEvent) {
            if let Some(row) = self.row_at(event) {
                pick(row);
            }
        }

        #[unsafe(method(mouseMoved:))]
        fn mouse_moved(&self, event: &NSEvent) {
            let row = self.row_at(event);
            let changed = STATE.with_borrow_mut(|s| {
                s.up.as_mut()
                    .is_some_and(|u| std::mem::replace(&mut u.hover, row) != row)
            });
            if changed {
                self.setNeedsDisplay(true);
            }
        }

        #[unsafe(method(mouseExited:))]
        fn mouse_exited(&self, _event: &NSEvent) {
            STATE.with_borrow_mut(|s| {
                if let Some(up) = s.up.as_mut() {
                    up.hover = None;
                }
            });
            self.setNeedsDisplay(true);
        }

        /// Only the card takes clicks; its shadow's room lets them through.
        #[unsafe(method_id(hitTest:))]
        fn hit_test(&self, point: NSPoint) -> Option<Retained<NSView>> {
            // SAFETY: a plain read of a live view's superview.
            let holder = unsafe { self.superview() };
            let local = self.convertPoint_fromView(point, holder.as_deref());
            let card = self.card();
            let inside = local.x >= card.origin.x
                && local.x < card.origin.x + card.size.width
                && local.y >= card.origin.y
                && local.y < card.origin.y + card.size.height;
            // SAFETY: the superclass's own hit test, for a point inside the card.
            inside.then(|| unsafe { msg_send![super(self), hitTest: point] }).flatten()
        }
    }
);

impl Card {
    fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(());
        // SAFETY: NSView's designated initialiser.
        let card: Retained<Self> = unsafe { msg_send![super(this), initWithFrame: NSRect::ZERO] };
        // SAFETY: a tracking area owned by the view it tracks, for its whole visible rect.
        let area = unsafe {
            NSTrackingArea::initWithRect_options_owner_userInfo(
                NSTrackingArea::alloc(),
                NSRect::ZERO,
                NSTrackingAreaOptions::MouseMoved
                    | NSTrackingAreaOptions::MouseEnteredAndExited
                    | NSTrackingAreaOptions::ActiveInKeyWindow
                    | NSTrackingAreaOptions::InVisibleRect,
                Some(&card),
                None,
            )
        };
        card.addTrackingArea(&area);
        card.setHidden(true);
        card
    }

    fn card(&self) -> NSRect {
        let bounds = self.bounds();
        NSRect::new(
            NSPoint::new(SHADOW, SHADOW),
            NSSize::new(
                bounds.size.width - 2.0 * SHADOW,
                bounds.size.height - 2.0 * SHADOW,
            ),
        )
    }

    fn row_rect(&self, row: usize) -> NSRect {
        let card = self.card();
        #[allow(clippy::cast_precision_loss)] // a handful of rows
        let top = card.origin.y + PAD + row as f64 * ROW;
        NSRect::new(
            NSPoint::new(card.origin.x + PAD, top),
            NSSize::new(card.size.width - 2.0 * PAD, ROW),
        )
    }

    fn row_at(&self, event: &NSEvent) -> Option<usize> {
        let point = self.convertPoint_fromView(event.locationInWindow(), None);
        let count = STATE.with_borrow(|s| s.up.as_ref().map_or(0, |u| u.logins.len()));
        (0..count).find(|&row| {
            let r = self.row_rect(row);
            point.y >= r.origin.y
                && point.y < r.origin.y + r.size.height
                && point.x >= r.origin.x
                && point.x < r.origin.x + r.size.width
        })
    }

    fn draw(&self) {
        let dark = palette::is_dark(self);
        let Some((logins, hover)) =
            STATE.with_borrow(|s| s.up.as_ref().map(|u| (u.logins.clone(), u.hover)))
        else {
            return;
        };
        palette::shadowed(&palette::float_shadow(dark), || {
            palette::GROUND.resolve(dark).setFill();
            palette::card_path(self.card()).fill();
        });
        for (row, kept) in logins.iter().enumerate() {
            let rect = self.row_rect(row);
            if hover == Some(row) {
                palette::WASH.resolve(dark).setFill();
                let plate = palette::pill_path(rect);
                plate.fill();
                palette::stroke_hairline(&plate, dark);
            }
            let left = rect.origin.x + 12.0;
            let width = rect.size.width - 24.0;
            let user = if kept.user.is_empty() {
                "No name"
            } else {
                &kept.user
            };
            palette::draw_text(
                user,
                NSRect::new(
                    NSPoint::new(left, rect.origin.y + 3.0),
                    NSSize::new(width, 17.0),
                ),
                &palette::INK.resolve(dark),
            );
            palette::draw_text(
                &kept.host,
                NSRect::new(
                    NSPoint::new(left, rect.origin.y + 19.0),
                    NSSize::new(width, 17.0),
                ),
                &palette::MUTED.resolve(dark),
            );
        }
    }
}

// MARK: - offering to keep one

/// A sign-in took (`forms::settle`): its password is offered a place in the keychain,
/// unless it is kept already, saving is off, or the site said never.
pub fn credentials(tab: TabId, host: String, user: String, password: String, clear: bool) {
    let _ = tab;
    if !saves() || password.is_empty() || vault::is_never(&host) {
        return;
    }
    // Off the main thread: reading a kept password is the keychain's to allow, and a
    // window never waits on it.
    std::thread::spawn(move || {
        let ours: Vec<vault::Kept> = vault::kept_for(&host)
            .into_iter()
            .filter(|k| k.user == user)
            .collect();
        if let Some(same) = ours.first()
            && let Some(mut login) = vault::login(same)
            && login.password == password
        {
            // Where it was last used is where it is offered from now on.
            login.clear = clear;
            vault::touch(&login);
            return;
        }
        let changed = !ours.is_empty();
        dispatch2::DispatchQueue::main().exec_async(move || {
            STATE.with_borrow_mut(|s| {
                s.offer = Some(Offer {
                    host,
                    user,
                    password,
                    clear,
                    changed,
                });
            });
            show_offer();
        });
    });
}

fn question(offer: &Offer) -> String {
    if offer.changed {
        format!("Update the password for {} on {}?", offer.user, offer.host)
    } else if offer.user.is_empty() {
        format!("Save this password for {}?", offer.host)
    } else {
        format!("Save the password for {} on {}?", offer.user, offer.host)
    }
}

fn show_offer() {
    let Some(words) = STATE.with_borrow(|s| s.offer.as_ref().map(question)) else {
        return;
    };
    let changed = STATE.with_borrow(|s| s.offer.as_ref().is_some_and(|o| o.changed));
    bar_show(&words, true, changed);
}

#[derive(Clone, Copy)]
enum Answer {
    Keep,
    Later,
    Never,
}

fn answered(answer: Answer) {
    let Some(offer) = STATE.with_borrow_mut(|s| s.offer.take()) else {
        return bar_hide();
    };
    match answer {
        Answer::Keep => {
            if vault::save(
                &offer.host,
                &offer.user,
                &offer.password,
                Some(tap_core::history::now()),
                offer.clear,
            ) {
                say(&if offer.changed {
                    format!("Password updated for {}", offer.host)
                } else {
                    format!("Password saved for {}", offer.host)
                });
            } else {
                say("The keychain refused it");
            }
        }
        Answer::Later => bar_hide(),
        Answer::Never => {
            vault::add_never([offer.host.clone()]);
            say(&format!("Never for {}", offer.host));
        }
    }
}

/// A word in the bar, gone after a moment.
pub fn say(words: &str) {
    if STATE.with_borrow(|s| s.offer.is_some()) {
        return;
    }
    bar_show(words, false, false);
    let ticket = STATE.with_borrow(|s| s.bar.as_ref().map_or(0, |b| b.said));
    let later = dispatch2::DispatchTime::NOW.time(2_500_000_000);
    let _ = dispatch2::DispatchQueue::main().after(later, move || {
        let same = STATE
            .with_borrow(|s| s.offer.is_none() && s.bar.as_ref().is_some_and(|b| b.said == ticket));
        if same {
            bar_hide();
        }
    });
}

fn bar_hide() {
    STATE.with_borrow(|s| {
        if let Some(bar) = &s.bar {
            bar.pill.setHidden(true);
        }
    });
}

const BAR_HEIGHT: f64 = 56.0;
const BAR_SHADOW: f64 = 18.0;
/// The key at the bar's left, and the air from the stage's top.
const BAR_ICON: f64 = 20.0;
const BAR_TOP: f64 = 12.0;

fn bar_show(words: &str, asking: bool, changed: bool) {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let Some(stage) = window::stage() else { return };
    STATE.with_borrow_mut(|s| {
        let bar = s.bar.get_or_insert_with(|| make_bar(mtm));
        bar.said += 1;
        // SAFETY: a plain read of a live view's superview.
        if unsafe { bar.pill.superview() }.as_deref() != Some(&*stage) {
            bar.pill.removeFromSuperview();
            stage.addSubview(&bar.pill);
        }
        bar.words.setStringValue(&NSString::from_str(words));
        bar.words.sizeToFit();
        primary_title(&bar.save, if changed { "Update" } else { "Save" });
        for button in [&bar.save, &bar.later, &bar.never] {
            button.sizeToFit();
        }
        bar.save.setHidden(!asking);
        bar.later.setHidden(!asking);
        bar.never.setHidden(!asking || changed);
        let mut x = BAR_SHADOW + 16.0;
        bar.icon.setFrame(NSRect::new(
            NSPoint::new(x, BAR_SHADOW + (BAR_HEIGHT - BAR_ICON) / 2.0),
            NSSize::new(BAR_ICON, BAR_ICON),
        ));
        x += BAR_ICON + 10.0;
        let text = bar.words.frame().size;
        bar.words.setFrameOrigin(NSPoint::new(
            x,
            BAR_SHADOW + (BAR_HEIGHT - text.height) / 2.0,
        ));
        x += text.width + 16.0;
        for button in [&bar.save, &bar.later, &bar.never] {
            if button.isHidden() {
                continue;
            }
            let size = button.frame().size;
            button.setFrameOrigin(NSPoint::new(
                x,
                BAR_SHADOW + (BAR_HEIGHT - size.height) / 2.0,
            ));
            x += size.width + 6.0;
        }
        let width = x + 16.0 - BAR_SHADOW;
        let bounds = stage.bounds();
        // Top centre, under the address bar: where the eye already is after a
        // sign-in, not the page's bottom corner where a small pill went unseen.
        bar.pill.setFrame(NSRect::new(
            NSPoint::new(
                (bounds.size.width - width) / 2.0 - BAR_SHADOW,
                BAR_TOP - BAR_SHADOW,
            ),
            NSSize::new(width + 2.0 * BAR_SHADOW, BAR_HEIGHT + 2.0 * BAR_SHADOW),
        ));
        bar.pill.setHidden(false);
        bar.pill.setNeedsDisplay(true);
    });
}

/// The primary answer's title in white, in the button's own face: a push button's
/// `contentTintColor` leaves its title alone, which read black on the accent fill.
fn primary_title(button: &NSButton, text: &str) {
    let font = button.font().unwrap_or_else(palette::font);
    let white = NSColor::whiteColor();
    // SAFETY: AppKit's own attribute names, read as the constants they are.
    let (font_key, color_key) = unsafe { (NSFontAttributeName, NSForegroundColorAttributeName) };
    let attrs = NSDictionary::from_slices(&[font_key, color_key], &[font.as_ref(), white.as_ref()]);
    // SAFETY: the dictionary holds the type AppKit expects for each name.
    let rich = unsafe {
        NSAttributedString::initWithString_attributes(
            NSAttributedString::alloc(),
            &NSString::from_str(text),
            Some(&attrs),
        )
    };
    button.setAttributedTitle(&rich);
}

fn make_bar(mtm: MainThreadMarker) -> Bar {
    let pill = Pill::new(mtm);
    pill.setAutoresizingMask(
        NSAutoresizingMaskOptions::ViewMinXMargin
            | NSAutoresizingMaskOptions::ViewMaxXMargin
            | NSAutoresizingMaskOptions::ViewMaxYMargin,
    );
    let image = NSImage::imageWithSystemSymbolName_accessibilityDescription(
        &NSString::from_str("key.fill"),
        None,
    )
    .or_else(|| {
        NSImage::imageWithSystemSymbolName_accessibilityDescription(
            &NSString::from_str("lock.fill"),
            None,
        )
    })
    .unwrap_or_default();
    let icon = NSImageView::imageViewWithImage(&image, mtm);
    icon.setContentTintColor(Some(&NSColor::controlAccentColor()));
    pill.addSubview(&icon);
    let words = NSTextField::labelWithString(&NSString::from_str(""), mtm);
    words.setFont(Some(&palette::font()));
    words.setTextColor(Some(&palette::INK.dynamic()));
    pill.addSubview(&words);
    let target = Target::new(mtm);
    let button = |title: &str, action: Sel| {
        // SAFETY: the target lives as long as the bar, and the action takes the sender.
        let button = unsafe {
            NSButton::buttonWithTitle_target_action(
                &NSString::from_str(title),
                Some(&target),
                Some(action),
                mtm,
            )
        };
        button.setControlSize(NSControlSize::Small);
        pill.addSubview(&button);
        button
    };
    let save = button("Save", sel!(keep:));
    // The primary answer, filled with the accent: no Return key equivalent, which
    // would fire from anywhere in the window and steal the page's own key.
    save.setBezelColor(Some(&NSColor::controlAccentColor()));
    primary_title(&save, "Save");
    let later = button("Not now", sel!(later:));
    let never = button("Never here", sel!(never:));
    pill.setHidden(true);
    Bar {
        pill,
        icon,
        words,
        save,
        later,
        never,
        _target: target,
        said: 0,
    }
}

define_class!(
    /// The bar's buttons' target.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "TapSignInTarget"]
    struct Target;

    unsafe impl NSObjectProtocol for Target {}

    impl Target {
        #[unsafe(method(keep:))]
        fn keep(&self, _sender: Option<&AnyObject>) {
            answered(Answer::Keep);
        }

        #[unsafe(method(later:))]
        fn later(&self, _sender: Option<&AnyObject>) {
            answered(Answer::Later);
        }

        #[unsafe(method(never:))]
        fn never(&self, _sender: Option<&AnyObject>) {
            answered(Answer::Never);
        }
    }
);

impl Target {
    fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(());
        // SAFETY: NSObject's designated initialiser.
        unsafe { msg_send![super(this), init] }
    }
}

define_class!(
    /// The bar's ground: a rounded pill with a hairline and a shadow, as Search's.
    #[unsafe(super(NSView, NSResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "TapSignInPill"]
    struct Pill;

    impl Pill {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }

        #[unsafe(method(drawRect:))]
        fn draw_rect(&self, _dirty: NSRect) {
            let dark = palette::is_dark(self);
            let bounds = self.bounds();
            let rect = NSRect::new(
                NSPoint::new(BAR_SHADOW, BAR_SHADOW),
                NSSize::new(
                    bounds.size.width - 2.0 * BAR_SHADOW,
                    bounds.size.height - 2.0 * BAR_SHADOW,
                ),
            );
            let path = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(rect, 20.0, 20.0);
            palette::shadowed(&palette::shadow(16.0, -4.0, 0.12, 0.45, dark), || {
                palette::GROUND.resolve(dark).setFill();
                path.fill();
            });
            palette::stroke_hairline(&path, dark);
        }
    }
);

impl Pill {
    fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(());
        // SAFETY: NSView's designated initialiser.
        unsafe { msg_send![super(this), initWithFrame: NSRect::ZERO] }
    }
}

/// For the bench: what the list under a box shows, and what the bar says.
pub fn snapshot() -> serde_json::Value {
    STATE.with_borrow(|s| {
        serde_json::json!({
            "list": s.up.as_ref().map(|u| u.logins.iter().map(|k| serde_json::json!({
                "host": k.host, "user": k.user,
            })).collect::<Vec<_>>()),
            "nameOnly": s.up.as_ref().map(|u| u.name_only),
            "offer": s.offer.as_ref().map(|o| serde_json::json!({
                "host": o.host, "user": o.user, "changed": o.changed,
            })),
            "bar": s.bar.as_ref().filter(|b| !b.pill.isHidden()).map(|b| b.words.stringValue().to_string()),
        })
    })
}

/// For the bench: a row picked as a click would, past the half second.
pub fn bench_pick(row: usize) {
    STATE.with_borrow_mut(|s| {
        if let Some(up) = s.up.as_mut() {
            up.shown = Instant::now()
                .checked_sub(std::time::Duration::from_secs(1))
                .unwrap_or(up.shown);
        }
    });
    pick(row);
}

/// For the bench: the bar's buttons, pressed.
pub fn bench_answer(answer: &str) {
    answered(match answer {
        "save" => Answer::Keep,
        "never" => Answer::Never,
        _ => Answer::Later,
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kept(user: &str) -> vault::Kept {
        vault::Kept {
            host: "example.com".to_owned(),
            user: user.to_owned(),
            used: None,
            clear: false,
        }
    }

    #[test]
    fn autofill_takes_the_newest_or_the_named_one() {
        assert!(pick_for_autofill(&[], None).is_none());
        let kept = vec![kept("bob"), kept("alice")];
        assert_eq!(pick_for_autofill(&kept, None).unwrap().user, "bob");
        assert_eq!(
            pick_for_autofill(&kept, Some("ALICE")).unwrap().user,
            "alice"
        );
        assert_eq!(pick_for_autofill(&kept, Some("carol")).unwrap().user, "bob");
    }

    #[test]
    fn field_accounts_keep_vault_order_except_for_the_given_name() {
        let mut many: Vec<vault::Kept> = (0..7).map(|n| kept(&format!("user{n}"))).collect();
        many[1].clear = true;
        let ordered = field_accounts(many.clone(), false, Some("USER4"));
        assert_eq!(ordered.len(), MOST);
        assert_eq!(ordered[0].user, "user4");
        assert_eq!(ordered[1].user, "user0");
        assert_eq!(ordered[2].user, "user1");

        let clear = field_accounts(many, true, None);
        assert_eq!(clear.len(), 1);
        assert_eq!(clear[0].user, "user1");
    }

    #[test]
    fn only_the_latest_field_on_the_same_page_accepts_an_answer() {
        let tab = TabId(987_601);
        let looked = Looked {
            tab,
            host: "example.com".to_owned(),
            clear: false,
            name: false,
            wide: true,
        };
        let first_spot = NSRect::new(NSPoint::new(1.0, 2.0), NSSize::new(3.0, 4.0));
        let latest_spot = NSRect::new(NSPoint::new(5.0, 6.0), NSSize::new(3.0, 4.0));
        let mut state = State::default();
        state
            .generations
            .insert(tab, Generations { field: 7, page: 11 });
        state.looked = Some(looked.clone());
        state.looked_spot = Some(latest_spot);

        assert_eq!(
            field_answer_current(&state, tab, 7, 11, &looked),
            Some(latest_spot)
        );
        assert_ne!(first_spot, latest_spot);
        assert!(field_answer_current(&state, tab, 6, 11, &looked).is_none());
        assert!(field_answer_current(&state, tab, 7, 10, &looked).is_none());
        assert!(field_answer_current(&state, TabId(987_602), 7, 11, &looked).is_none());
        state.looked = None;
        assert!(field_answer_current(&state, tab, 7, 11, &looked).is_none());
    }

    #[test]
    fn an_old_autofill_callback_cannot_clear_or_touch_a_newer_page() {
        let tab = TabId(987_603);
        let mut state = State::default();
        state
            .generations
            .insert(tab, Generations { field: 0, page: 4 });
        state.filled.insert(tab, ("example.com".to_owned(), false));
        assert!(autofill_answer_current(
            &state,
            tab,
            4,
            "example.com",
            false
        ));
        assert!(!autofill_answer_current(
            &state,
            tab,
            3,
            "example.com",
            false
        ));
        assert!(!autofill_answer_current(
            &state,
            tab,
            4,
            "other.example",
            false
        ));
        assert!(!autofill_answer_current(
            &state,
            tab,
            4,
            "example.com",
            true
        ));
    }

    fn example(tab: TabId) -> Looked {
        Looked {
            tab,
            host: "example.com".to_owned(),
            clear: false,
            name: false,
            wide: true,
        }
    }

    #[test]
    fn a_committed_document_keeps_its_reads_in_flight_until_the_next_commit() {
        let tab = TabId(987_604);
        let spot = NSRect::new(NSPoint::new(1.0, 2.0), NSSize::new(3.0, 4.0));
        let mut state = State::default();
        commit(&mut state, tab);
        let page = page_generation(&mut state, tab);
        // The page's script found a form, and the page focused a box itself: both
        // keychain reads are in flight.
        state.filled.insert(tab, ("example.com".to_owned(), false));
        let field = next_field_generation(&mut state, tab);
        let looked = example(tab);
        state.looked = Some(looked.clone());
        state.looked_spot = Some(spot);
        let live = |state: &State| {
            (
                field_answer_current(state, tab, field, page, &looked),
                autofill_answer_current(state, tab, page, "example.com", false),
            )
        };
        // An answer before the load has finished lands. So does one after: the load
        // finishing judges a sign-in in forms, and changes nothing here — no id moves,
        // the fill mark stays, the box is still the one looked up.
        assert_eq!(live(&state), (Some(spot), true));
        assert_eq!(page_generation(&mut state, tab), page);
        assert_eq!(live(&state), (Some(spot), true));
        // The next document committed is where they stop.
        commit(&mut state, tab);
        assert_eq!(live(&state), (None, false));
        assert!(state.looked.is_none() && state.looked_spot.is_none());
        assert!(!state.filled.contains_key(&tab));
        assert_ne!(page_generation(&mut state, tab), page);
    }

    #[test]
    fn a_forgotten_tabs_ids_are_never_given_to_its_successor() {
        let tab = TabId(987_605);
        let old_spot = NSRect::new(NSPoint::new(1.0, 2.0), NSSize::new(3.0, 4.0));
        let new_spot = NSRect::new(NSPoint::new(5.0, 6.0), NSSize::new(3.0, 4.0));
        let mut state = State::default();
        commit(&mut state, tab);
        let old_page = page_generation(&mut state, tab);
        let old_field = next_field_generation(&mut state, tab);
        state.filled.insert(tab, ("example.com".to_owned(), false));
        state.looked = Some(example(tab));
        state.looked_spot = Some(old_spot);

        // The tab goes with its answers in flight, and one with the same id comes:
        // same site, same box, a first document like the old one's.
        forget(&mut state, tab);
        assert!(!state.generations.contains_key(&tab));
        commit(&mut state, tab);
        let new_page = page_generation(&mut state, tab);
        let new_field = next_field_generation(&mut state, tab);
        state.filled.insert(tab, ("example.com".to_owned(), false));
        let looked = example(tab);
        state.looked = Some(looked.clone());
        state.looked_spot = Some(new_spot);
        assert_ne!(new_page, old_page);
        assert_ne!(new_field, old_field);

        // The old answers find nothing of theirs to land on; the new ones do.
        assert!(
            field_answer_current(&state, tab, old_field, old_page, &looked).is_none()
                && field_answer_current(&state, tab, new_field, old_page, &looked).is_none()
                && field_answer_current(&state, tab, old_field, new_page, &looked).is_none()
        );
        assert_eq!(
            field_answer_current(&state, tab, new_field, new_page, &looked),
            Some(new_spot)
        );
        assert!(
            !autofill_answer_current(&state, tab, old_page, "example.com", false)
                && autofill_answer_current(&state, tab, new_page, "example.com", false)
        );

        // Documents and fields in other tabs never share an id either.
        let other = TabId(987_606);
        commit(&mut state, other);
        assert_ne!(page_generation(&mut state, other), new_page);
        assert_ne!(next_field_generation(&mut state, other), new_field);
    }
}
