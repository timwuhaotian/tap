//! The row of tabs at the top of the window (Search's `TabBar.swift`). Titles, the live
//! one on a grey pill, a cross on every tab wide enough to hold one, the plus after
//! the last, and the field in place of the live tab while you type (unless the address
//! bar holds it). A tab group's name heads its tabs on a chip of the group's colour, a
//! line of it under them; a click on it folds the group to its name (and the tab in
//! front, if it is one of its own) or opens it again. Drawn as one view: a row of three
//! hundred tabs is one draw, not three hundred views.
//!
//! Every slot (tab, heading, plus) is followed by what it is, not where it stands, and
//! springs to where the layout puts it (`motion.rs`): opened, closed, moved, folded,
//! the row glides there. A tab, or a group by its heading, carried by the hand reorders
//! the row (Search's `Carried`).

use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, HashSet},
    hash::Hash,
    ptr::NonNull,
};

use block2::{DynBlock, RcBlock};
use objc2::{
    AllocAnyThread, DefinedClass, MainThreadMarker, MainThreadOnly, Message, define_class,
    msg_send,
    rc::Retained,
    runtime::{AnyObject, NSObject},
    sel,
};
use objc2_app_kit::{
    NSAccessibility, NSAccessibilityButtonRole, NSAccessibilityRadioButtonRole,
    NSApplicationDidBecomeActiveNotification, NSApplicationDidHideNotification,
    NSApplicationDidResignActiveNotification, NSApplicationDidUnhideNotification, NSBezierPath,
    NSColor, NSCompositingOperation, NSEvent, NSEventMask, NSEventModifierFlags, NSGraphicsContext,
    NSResponder, NSTrackingArea, NSTrackingAreaOptions, NSView, NSWindow,
};
use objc2_core_graphics::CGContext;
use objc2_foundation::{
    NSArray, NSNotification, NSNotificationCenter, NSPoint, NSRect, NSSize, NSString,
    NSUserDefaults,
};
use objc2_quartz_core::CADisplayLink;
use tap_core::{
    browser::{Browser, Tab, TabId},
    fnd::{Parts, Url},
    groups::{self, GroupDrop, GroupSpans, Item},
    location::{is_address, is_loopback},
    settings_index,
};

use crate::{
    ax, downloads, icons,
    menu::Commands,
    motion::{self, Aim, Curve, Flock, Follow, Frames, Glide, Loading, Reveal},
    palette, prefs, rt,
    tabmenu::{self, TabState},
};

/// The strip's look, read from Kept on every draw (and on every tick), so a Settings
/// change shows at once without anyone having to tell the strip (Search reads its
/// observable `Preferences` the same way). Keys and defaults are Search's, but for the
/// address bar's, which is Tap's own.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[allow(clippy::struct_excessive_bools)] // independent Settings switches, read together
struct Look {
    icons: bool,
    reading: bool,
    give: bool,
    shortcuts: bool,
    address: bool,
    /// The address bar is up: it says where the page is and holds the field, so the
    /// live tab keeps its title and the helm leaves this row.
    bar: bool,
    /// Settings › Motion, while the Mac saves power: the give below lands at
    /// once instead of easing (Search's `Motion.light`).
    light: bool,
}

fn look() -> Look {
    let kept = prefs::Kept::new();
    Look {
        icons: settings_index::text(&kept, "glyph") == "icons",
        reading: settings_index::flag(&kept, "tabs.reading"),
        give: settings_index::flag(&kept, "tabs.give"),
        shortcuts: settings_index::flag(&kept, "tabs.shortcuts"),
        address: settings_index::flag(&kept, "tabs.address"),
        bar: settings_index::flag(&kept, "toolbar.address"),
        light: motion::light(),
    }
}

thread_local! {
    /// How far each tab's page has been read, reported by the page below.
    /// The model has no such field and `web.rs` is not the strip's to change, so the
    /// numbers live here, keyed by tab, and only the live tab's is ever drawn.
    static READING: RefCell<HashMap<TabId, f64>> = RefCell::new(HashMap::new());
    /// How many tabs there were at the last report: fewer now means one of them
    /// went, and its number is the only thing left behind.
    static SEEN: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// The one strip, so events and reading reports can ask it to draw again.
    static LIVE_STRIP: RefCell<Option<Retained<Strip>>> = const { RefCell::new(None) };
    static WATCHING: Cell<bool> = const { Cell::new(false) };
    static PRESENT: Cell<bool> = const { Cell::new(true) };
}

/// Update only the event-driven chrome state. Answers whether it changed and needs
/// a draw; identical events and an idle row request nothing.
fn sync_chrome(
    last_look: &Cell<Option<Look>>,
    cmd_held: &Cell<bool>,
    look: Look,
    command: bool,
) -> bool {
    let held = look.shortcuts && command;
    let changed = last_look.get() != Some(look) || cmd_held.get() != held;
    last_look.set(Some(look));
    cmd_held.set(held);
    changed
}

fn sync_flags(command: Option<bool>) {
    LIVE_STRIP.with_borrow(|slot| {
        if let Some(strip) = slot {
            strip.refresh(command);
        }
    });
}
/// Held-⌘ follows modifier events, including its reset while Tap is away or hidden.
/// Settings already redraw through `prefs::apply`/`window::bar_changed`; a draw also
/// synchronizes this state. Nothing polls while the row is idle.
fn install_events() {
    if WATCHING.replace(true) {
        return;
    }
    let block: RcBlock<dyn Fn(NonNull<NSEvent>) -> *mut NSEvent> =
        RcBlock::new(|event: NonNull<NSEvent>| {
            // SAFETY: AppKit hands a live event to the monitor for this call.
            let event = unsafe { event.as_ref() };
            sync_flags(Some(
                event
                    .modifierFlags()
                    .contains(NSEventModifierFlags::Command),
            ));
            std::ptr::from_ref(event).cast_mut()
        });
    let block: &DynBlock<dyn Fn(NonNull<NSEvent>) -> *mut NSEvent> = &block;
    // SAFETY: a flags-changed monitor for this app's own events, alive for the app.
    let monitor = unsafe {
        NSEvent::addLocalMonitorForEventsMatchingMask_handler(NSEventMask::FlagsChanged, block)
    };
    std::mem::forget(monitor);

    let center = NSNotificationCenter::defaultCenter();
    // SAFETY: AppKit's own notification names, read as the constants they are.
    for (name, present) in unsafe {
        [
            (NSApplicationDidBecomeActiveNotification, true),
            (NSApplicationDidUnhideNotification, true),
            (NSApplicationDidResignActiveNotification, false),
            (NSApplicationDidHideNotification, false),
        ]
    } {
        let block = RcBlock::new(move |_note: NonNull<NSNotification>| {
            PRESENT.set(present);
            sync_flags((!present).then_some(false));
        });
        // SAFETY: the centre keeps the observer for the app's life; the block holds
        // no view, finding the app-lifetime strip only when the notification arrives.
        let token = unsafe {
            center.addObserverForName_object_queue_usingBlock(Some(name), None, None, &block)
        };
        std::mem::forget(token);
    }
}

/// Where the row lays out each of its slots, as the bench aims a hand at them: left,
/// top, width and height in the strip's points, which are the window's from its top
/// left (the strip sits at the window's top edge).
pub fn slot_rects() -> Vec<[f64; 4]> {
    LIVE_STRIP.with_borrow(|slot| {
        slot.as_ref()
            .and_then(|strip| {
                strip.with_layout(|_, _, layout| {
                    layout
                        .tabs
                        .iter()
                        .map(|r| [r.origin.x, r.origin.y, r.size.width, r.size.height])
                        .collect()
                })
            })
            .unwrap_or_default()
    })
}

/// One slot of the tab row as laid out: a tab or a group's heading.
pub struct SlotBox {
    pub kind: &'static str,
    pub tab: Option<TabId>,
    pub group: Option<String>,
    pub title: String,
    pub url: String,
    pub active: bool,
    pub folded: Option<bool>,
    pub colour: Option<String>,
    pub rect: [f64; 4],
    pub close: Option<[f64; 4]>,
}

/// The row as laid out now: each tab and group heading with its rectangle, and where
/// the plus stands, in the strip's points from its top left.
pub fn layout_slots() -> (Vec<SlotBox>, Option<[f64; 4]>) {
    LIVE_STRIP.with_borrow(|slot| {
        let Some(strip) = slot.as_ref() else {
            return (Vec::new(), None);
        };
        let bar = strip.look_now().bar;
        let width = strip.bounds().size.width;
        rt::read(|browser| {
            let (row, _, layout) = strip.row_layout(browser, width, trailing(bar));
            let boxes = row
                .iter()
                .enumerate()
                .filter_map(|(index, item)| {
                    let rect = layout.tabs.get(index).copied().unwrap_or_default();
                    let rect = [
                        rect.origin.x,
                        rect.origin.y,
                        rect.size.width,
                        rect.size.height,
                    ];
                    match item {
                        Item::Heading(place) => {
                            let group = browser.groups().get(*place);
                            Some(SlotBox {
                                kind: "group",
                                tab: None,
                                group: group.map(|g| g.id.clone()),
                                title: group.map(|g| g.name.clone()).unwrap_or_default(),
                                url: String::new(),
                                active: false,
                                folded: group.map(|g| g.collapsed),
                                colour: group.and_then(|g| g.colour.clone()),
                                rect,
                                close: None,
                            })
                        }
                        Item::Tab(index) => {
                            let tab = browser.tabs().get(*index)?;
                            let target = NSRect::new(
                                NSPoint::new(rect[0], rect[1]),
                                NSSize::new(rect[2], rect[3]),
                            );
                            Some(SlotBox {
                                kind: "tab",
                                tab: Some(tab.id),
                                group: None,
                                title: tab.label(),
                                url: tab.url().to_owned(),
                                active: browser.active() == Some(tab.id),
                                folded: None,
                                colour: None,
                                rect,
                                close: titled(target).then(|| {
                                    let close = close_rect(target);
                                    [
                                        close.origin.x,
                                        close.origin.y,
                                        close.size.width,
                                        close.size.height,
                                    ]
                                }),
                            })
                        }
                    }
                })
                .collect();
            let plus = [
                layout.plus.origin.x,
                layout.plus.origin.y,
                layout.plus.size.width,
                layout.plus.size.height,
            ];
            (boxes, Some(plus))
        })
        .unwrap_or((Vec::new(), None))
    })
}

/// The row as accessibility elements: one radio button per tab, a button per group
/// heading and for the plus, each in screen coordinates and pressable.
fn ax_children(strip: &Strip, mine: Option<Retained<NSArray>>) -> *mut NSArray {
    let mtm = MainThreadMarker::from(strip);
    let parent: Retained<AnyObject> = Retained::from(strip.retain());
    let (slots, plus) = layout_slots();
    let screen = |r: [f64; 4]| {
        crate::window::screen_rect(
            strip,
            NSRect::new(NSPoint::new(r[0], r[1]), NSSize::new(r[2], r[3])),
        )
    };
    let mut children: Vec<Retained<AnyObject>> = Vec::new();
    for slot in slots {
        if let Some(id) = slot.tab {
            let press = Box::new(move || {
                rt::dispatch(move |browser| browser.select(id));
            });
            // SAFETY: AppKit's own accessibility role constant.
            let role = unsafe { NSAccessibilityRadioButtonRole };
            let value = if slot.active { "1" } else { "0" };
            let help = (!slot.url.is_empty()).then_some(slot.url.as_str());
            let element = ax::element(
                mtm,
                &format!("tab:{}", id.0),
                role,
                &slot.title,
                Some(value),
                help,
                screen(slot.rect),
                &parent,
                Some(press),
            );
            element.setAccessibilitySelected(slot.active);
            children.push(Retained::from(element));
        } else {
            let Some(group) = slot.group else {
                continue;
            };
            let key = format!("group:{group}");
            let press = Box::new(move || {
                let group = group.clone();
                rt::dispatch(move |browser| {
                    if let Some(place) = browser.groups().iter().position(|g| g.id == group) {
                        browser.toggle_group(place);
                    }
                });
            });
            // SAFETY: AppKit's own accessibility role constant.
            // SAFETY: AppKit's own accessibility role constant.
            let role = unsafe { NSAccessibilityButtonRole };
            let label = format!("Group {}", slot.title);
            let help = if slot.folded == Some(true) {
                "Group, folded. Press to open."
            } else {
                "Group. Press to fold."
            };
            let element = ax::element(
                mtm,
                &key,
                role,
                &label,
                None,
                Some(help),
                screen(slot.rect),
                &parent,
                Some(press),
            );
            children.push(Retained::from(element));
        }
    }
    if let Some(plus) = plus {
        let press = Box::new(|| {
            rt::dispatch(|browser| browser.begin_editing(true));
        });
        // SAFETY: AppKit's own accessibility role constant.
        let role = unsafe { NSAccessibilityButtonRole };
        let element = ax::element(
            mtm,
            "plus",
            role,
            "New Tab",
            None,
            Some("Open a new tab"),
            screen(plus),
            &parent,
            Some(press),
        );
        children.push(Retained::from(element));
    }
    if let Some(mine) = mine {
        for object in &mine {
            children.push(object);
        }
    }
    ax::array(&children)
}

fn redraw_strip() {
    LIVE_STRIP.with_borrow(|slot| {
        if let Some(strip) = slot {
            // What a tab's page has been read paints inside its live pill and
            // nowhere else, so only the pill it last drew is redrawn.
            match strip.ivars().pill_rect.get() {
                Some(rect) => strip.setNeedsDisplayInRect(rect),
                None => strip.setNeedsDisplay(true),
            }
        }
    });
}

/// How far a tab's page has been read, as its page reports it while it scrolls
/// (Search's `ScrollRelay`, through `forms.js`), kept in hundredths as Search's
/// `Tab.scrolled` does, so a report that changes nothing redraws nothing.
///
/// Pushed by the page, never asked for: asking ran a script in the live page four
/// times a second, and each script run from the app ends the page's user
/// activation, so a click on a video's full-screen button was refused ("without
/// transient activation") whenever one landed between the press and the player's
/// handler.
pub fn page_read(tab: TabId, y: f64, ceiling: f64) {
    let fraction = if ceiling > 0.0 {
        ((y / ceiling).clamp(0.0, 1.0) * 100.0).round() / 100.0
    } else {
        0.0
    };
    // Tabs that are gone leave no number behind. The sweep collects every tab's
    // id, so it runs only when a tab has gone since the last report — fewer tabs
    // than last time — not on every report of every scroll.
    let tabs = rt::read(|browser| browser.tabs().len()).unwrap_or(0);
    let fewer = tabs < SEEN.get();
    SEEN.set(tabs);
    if fewer
        && let Some(ids) =
            rt::read(|browser| browser.tabs().iter().map(|t| t.id).collect::<Vec<_>>())
    {
        READING.with_borrow_mut(|map| map.retain(|id, _| ids.contains(id)));
    }
    let changed = READING.with_borrow_mut(|map| map.insert(tab, fraction) != Some(fraction));
    if changed && rt::read(Browser::active).flatten() == Some(tab) {
        redraw_strip();
    }
}

/// A site icon's side, in points.
const ICON: f64 = 16.0;
/// A mark narrower than this is not drawn: a tab squeezed to a sliver shows only its pill.
const MARK_MIN: f64 = 6.0;

/// How far the hand goes before a press becomes a carry (Search's drag, which starts
/// at 5).
const CARRY: f64 = 5.0;

/// What the pointer is over. Tabs by their place among the tabs, headings by their
/// group's place among the groups.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Spot {
    #[default]
    Nothing,
    Tab(usize),
    Close(usize),
    Heading(usize),
    Plus,
}

/// A thing in the row, as the layout sees it: a tab, or a heading as wide as its name.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Slot {
    Tab,
    Heading(f64),
}

/// What a slot is, wherever it stands: the row's springs follow it by this.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum Key {
    Tab(TabId),
    /// A group's heading, by the group's identity.
    Heading(String),
    Plus,
}

/// What the hand carries: tabs side by side (one, or the picked ones gathered round
/// the one pressed, `lead`), or a group by its heading.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Carried {
    Tabs { lead: TabId, run: Vec<TabId> },
    Group(String),
}

/// A press that may become a carry.
#[derive(Clone, Debug)]
struct Grab {
    what: Carried,
    /// Where the pointer went down, and where the slot stood then.
    start: f64,
    origin: f64,
    travel: f64,
    /// How far down the strip the pointer is now, set by every drag: off the row,
    /// over the page, the carried tabs join no group.
    down: f64,
    /// Past `CARRY`: the slot is in the hand.
    carrying: bool,
}

/// A reorder the hand asked for: a tab to a place among its block's, or a group from
/// one place among the groups to another.
enum Move {
    Tabs(Vec<TabId>, usize),
    Group(usize, usize),
}

/// A click whose meaning waits for the release, so the press can still become a carry.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Click {
    /// Any tab plainly clicked: the field opens on the tab in front.
    Edit,
    /// A heading: its group folds or opens.
    Fold(String),
    /// One of several picked tabs, pressed and let go without a carry: the others
    /// are let go and it is the tab in front, as a plain click would have it. Not
    /// on the press: picking a tab gives the page the keys, and the row losing them
    /// would let the picked tabs go before a carry could take them along.
    Unpick(TabId),
}

/// Where everything in the row goes for a width, one rectangle per slot.
struct Layout {
    tabs: Vec<NSRect>,
    plus: NSRect,
    /// How far right the tabs may be drawn: the doors' edge.
    end: f64,
}

impl Layout {
    fn shows_tabs_at(&self, x: f64) -> bool {
        (palette::LIGHTS..self.end).contains(&x)
    }
}

/// What the row's right end must keep clear: the helm while it is up here (with the
/// address bar up it stands on the bar), and the downloads door while that door is
/// shown (the same call the window makes to show it), so the plus can never run under
/// either.
fn trailing(bar: bool) -> f64 {
    let kept = prefs::Kept::new();
    let fetch = downloads::shows_button(settings_index::flag(&kept, "downloads.button"));
    let door = if fetch { palette::DOOR + 4.0 } else { 0.0 };
    if bar {
        door + 8.0
    } else {
        palette::HELM + door
    }
}

/// A heading's width: its name, with air on both sides.
fn heading_width(name: &str) -> f64 {
    (palette::text_width(name) + 20.0)
        .ceil()
        .min(palette::TAB_WIDTH)
}

/// The row's geometry: headings keep their width while there is room, and never take
/// what the live tab keeps for its cross, or the field while editing: they scale down
/// to that first. The plus stays before the trailing doors. The tabs share what is
/// left and narrow without limit, as Chrome's do, so the row always fits: it never
/// scrolls.
fn layout(
    width: f64,
    slots: &[Slot],
    editing: Option<usize>,
    trailing: f64,
    active: Option<usize>,
) -> Layout {
    let count = slots.len();
    let top = (palette::STRIP - palette::ROW) / 2.0;
    let end = (width - trailing).max(0.0);
    let start = palette::LIGHTS.min(end);
    let room = (end - start - palette::PLUS - 12.0).max(0.0);
    #[allow(clippy::cast_precision_loss)] // a row never holds 2^52 slots
    let gap_count = count.saturating_sub(1) as f64;
    let full_headings: f64 = slots
        .iter()
        .map(|s| match s {
            Slot::Heading(w) => *w,
            Slot::Tab => 0.0,
        })
        .sum();
    let tabs_count = slots.iter().filter(|s| **s == Slot::Tab).count();
    let active = active.filter(|&i| slots.get(i) == Some(&Slot::Tab));
    // The most each tab could get before anything gives way, headings at full width
    // and every gap in place. The live tab is kept `TAB_TITLED` (so it stays titled and
    // clickable) once that is less, whatever the headings and gaps then give up.
    #[allow(clippy::cast_precision_loss)] // a row never holds 2^52 slots
    let widest = (room - full_headings - palette::TAB_GAP * gap_count) / tabs_count.max(1) as f64;
    let special = editing.or(active.filter(|_| widest < palette::TAB_TITLED));
    // What the special tab keeps before the headings take any: the headings scale
    // down to it, rather than swallowing the live tab or the field in a narrow window.
    let keep = if editing.is_some() {
        palette::FIELD.min(room * 0.6)
    } else if special.is_some() {
        palette::TAB_TITLED
    } else {
        0.0
    };
    let heading_room = (room - keep).max(0.0);
    // Gaps give way first, then headings, both short of what the special tab keeps.
    // Beyond that the tabs are zero-width rather than spilling under the doors; the
    // plus keeps its own reserved room. A heading's width is the scale on its own name,
    // so the headings together are the room they got, to the point.
    let headings = if full_headings > heading_room && full_headings > 0.0 {
        heading_room
    } else {
        full_headings
    };
    let heading_scale = if full_headings > 0.0 {
        headings / full_headings
    } else {
        1.0
    };
    let gap = if gap_count == 0.0 {
        palette::TAB_GAP
    } else {
        palette::TAB_GAP.min(((room - headings - keep) / gap_count).max(0.0))
    };
    let gaps = gap * gap_count;
    let avail = (room - gaps - headings).max(0.0);
    let reserved = keep.min(avail);
    let others = tabs_count.saturating_sub(usize::from(special.is_some()));
    #[allow(clippy::cast_precision_loss)]
    let each = if others == 0 {
        avail.min(palette::TAB_WIDTH)
    } else {
        ((avail - reserved) / others as f64).min(palette::TAB_WIDTH)
    };
    let mut x = start;
    let mut tabs = Vec::with_capacity(count);
    for (index, slot) in slots.iter().enumerate() {
        let w = match slot {
            Slot::Heading(w) => *w * heading_scale,
            Slot::Tab if special == Some(index) => reserved.max(each),
            Slot::Tab => each,
        };
        tabs.push(NSRect::new(
            NSPoint::new(x, top),
            NSSize::new(w, palette::ROW),
        ));
        x += w + gap;
    }
    let plus_x = (x + 2.0).min(end);
    let plus = NSRect::new(
        NSPoint::new(plus_x, top),
        NSSize::new(palette::PLUS.min(end - plus_x), palette::ROW),
    );
    Layout { tabs, plus, end }
}

/// Where a carried slot lands among its peers (`spans`, each a peer's left and right
/// edge, the carried one at `at`), drawn from `left` to `right`: past a neighbour once
/// its leading edge crosses the neighbour's middle, and back the same way. Search's
/// `Carried` rounds the travel by one tab's step; this is the same for tabs of one
/// width and holds for groups, which are not.
fn place_among(spans: &[(f64, f64)], at: usize, left: f64, right: f64) -> usize {
    spans
        .iter()
        .enumerate()
        .filter(|(i, (start, end))| {
            let middle = (start + end) / 2.0;
            match (*i).cmp(&at) {
                std::cmp::Ordering::Less => left >= middle,
                std::cmp::Ordering::Greater => right > middle,
                std::cmp::Ordering::Equal => false,
            }
        })
        .count()
}

/// The cross's square, at the tab's right end.
fn close_rect(tab: NSRect) -> NSRect {
    let size = 18.0;
    NSRect::new(
        NSPoint::new(
            tab.origin.x + tab.size.width - size - 6.0,
            tab.origin.y + (tab.size.height - size) / 2.0,
        ),
        NSSize::new(size, size),
    )
}

/// Whether a tab is wide enough to say its title — and so to wear a cross, which
/// stands where the title keeps clear. Drawn and hit-tested by the one rule, so a
/// cross is always where a click on it closes its tab.
fn titled(rect: NSRect) -> bool {
    titled_width(rect.size.width)
}

fn titled_width(width: f64) -> bool {
    width >= palette::TAB_TITLED
}

/// What a press takes a slot by: its whole column, the strip's height and the gap to
/// its right. Above, below or between the pills is still the tab, not title bar, so
/// a press meant for a tab never moves the window instead.
fn column(rect: NSRect, height: f64) -> NSRect {
    NSRect::new(
        NSPoint::new(rect.origin.x, 0.0),
        NSSize::new(rect.size.width + palette::TAB_GAP, height),
    )
}

/// The slot a press at `point` takes, by its column. Only what the row shows: the end
/// past the plus stays title bar.
fn slot_at(layout: &Layout, point: NSPoint, height: f64) -> Option<usize> {
    if !layout.shows_tabs_at(point.x) {
        return None;
    }
    layout
        .tabs
        .iter()
        .rposition(|rect| contains(column(*rect, height), point))
}

/// Aims the row's springs. Slots that came, went or moved glide on `curve`, and so
/// does a switch of the live tab: in a crowded row it is the one wide enough for its
/// cross, so the widths trade places between the tab it left and the one it took.
/// The field, once `opened`, is framed where its tab is going, so the row is there at
/// once rather than leaving the field over a tab, or a neighbour, still on its way.
fn settle_row(
    flock: &mut Flock<Key>,
    aims: &[Aim<Key>],
    moved: bool,
    switched: bool,
    opened: bool,
    curve: Curve,
    to: impl Fn(&Key) -> Option<f64>,
) {
    flock.aim(aims, moved || switched, curve, to);
    if opened {
        flock.arrive();
    }
}

/// Aims each tab's face at the width the layout gives it, `fade` being how it
/// crossfades there: a tab widening past `TAB_TITLED` brings its title and cross in
/// as it goes, one narrowing below it takes them out. Once the field has `opened`,
/// every face is there at once, as the row is. Answers whether a fade set off.
fn reveal_row(reveal: &mut Reveal<TabId>, aims: &[Aim<Key>], opened: bool, fade: Curve) -> bool {
    let mut fading = false;
    for aim in aims {
        if let Key::Tab(id) = aim.key {
            fading |= reveal.aim(&id, titled_width(aim.width), fade);
        }
    }
    if opened {
        reveal.arrive();
        fading = false;
    }
    fading
}

fn drawn_rect(flock: &Flock<Key>, key: &Key, rect: NSRect) -> NSRect {
    flock.place(key).map_or(rect, |place| {
        NSRect::new(
            NSPoint::new(place.x, rect.origin.y),
            NSSize::new(place.width, rect.size.height),
        )
    })
}

fn contains(rect: NSRect, point: NSPoint) -> bool {
    point.x >= rect.origin.x
        && point.x < rect.origin.x + rect.size.width
        && point.y >= rect.origin.y
        && point.y < rect.origin.y + rect.size.height
}

/// One membership index per drag/draw pass, rather than a scan of the run per row slot.
fn id_set<T: Eq + Hash + Copy>(ids: &[T]) -> HashSet<T> {
    ids.iter().copied().collect()
}

/// The live pill's actual starting rectangle, its destination tab, and its progress.
type Live = (Option<NSRect>, Option<TabId>, Glide);

/// Retarget from the pill visible now, not from the destination of an interrupted trip.
fn retarget_live(
    live: &mut Live,
    active: Option<TabId>,
    current: Option<NSRect>,
    curve: Curve,
) -> bool {
    if live.1 == active {
        return false;
    }
    let previous = live.1;
    live.0 = previous.and(current);
    live.1 = active;
    if previous.is_some() {
        live.2.restart(curve);
    }
    previous.is_some()
}

fn glide_pill(start: Option<NSRect>, target: NSRect, progress: f64) -> NSRect {
    let Some(start) = start else { return target };
    let lerp = |a: f64, b: f64| a + (b - a) * progress;
    NSRect::new(
        NSPoint::new(lerp(start.origin.x, target.origin.x), target.origin.y),
        NSSize::new(
            lerp(start.size.width, target.size.width),
            target.size.height,
        ),
    )
}

/// The window's answer to a double click on its title bar, as System Settings ›
/// Desktop & Dock sets it (`AppleActionOnDoubleClick` in the global domain): Minimize
/// puts it in the Dock, None leaves it, anything else (Zoom, Fill, unset) zooms it to
/// the screen and back. The strip covers the title bar, so AppKit never sees the click.
fn title_bar_double_click(window: &NSWindow) {
    let action = NSUserDefaults::standardUserDefaults()
        .stringForKey(&NSString::from_str("AppleActionOnDoubleClick"))
        .map(|a| a.to_string());
    match action.as_deref() {
        Some("Minimize") => window.miniaturize(None),
        Some("None") => {}
        _ => window.zoom(None),
    }
}

fn tab_at(index: usize) -> Option<TabId> {
    rt::read(|browser| browser.tabs().get(index).map(|t| t.id)).flatten()
}

/// The row as drawn: what each slot is, and the slots for layout.
fn slots(browser: &Browser) -> (Vec<Item>, Vec<Slot>) {
    let row = browser.row();
    let slots = row
        .iter()
        .map(|item| match item {
            Item::Heading(place) => Slot::Heading(heading_width(
                browser.groups().get(*place).map_or("", |g| g.name.as_str()),
            )),
            Item::Tab(_) => Slot::Tab,
        })
        .collect();
    (row, slots)
}

/// What a slot of the row is.
fn key_of(browser: &Browser, item: &Item) -> Key {
    match item {
        Item::Heading(place) => Key::Heading(
            browser
                .groups()
                .get(*place)
                .map(|g| g.id.clone())
                .unwrap_or_default(),
        ),
        Item::Tab(index) => Key::Tab(browser.tabs()[*index].id),
    }
}

/// The group a tab stands in in the row: none for a pin.
fn group_of(tab: &Tab) -> Option<&str> {
    tab.group().filter(|_| !tab.is_pinned())
}

/// Whether a slot of the row belongs to the group: its heading, or one of its tabs.
fn in_group(browser: &Browser, item: &Item, group: &str) -> bool {
    match item {
        Item::Heading(place) => browser.groups().get(*place).is_some_and(|g| g.id == group),
        Item::Tab(index) => group_of(&browser.tabs()[*index]) == Some(group),
    }
}

fn active_slot(browser: &Browser, row: &[Item]) -> Option<usize> {
    let active = browser.active()?;
    let index = browser.tabs().iter().position(|t| t.id == active)?;
    row.iter().position(|item| *item == Item::Tab(index))
}

/// The live tab's slot, while the field is open on it in the row (not in the address
/// bar, nor floating for ⌘T).
fn editing_slot(browser: &Browser, row: &[Item], bar: bool) -> Option<usize> {
    if bar {
        return None;
    }
    let editing = browser.editing()?;
    if editing.launching {
        return None;
    }
    active_slot(browser, row)
}

thread_local! {
    /// The alpha of the `faded` draws now under way, multiplied: the context's alpha
    /// is set, not multiplied, so a fade inside a fade (a tab's face crossfading
    /// while the tab itself fades out) has to be told the one around it.
    static FADED: Cell<f64> = const { Cell::new(1.0) };
}

/// Draws with everything at `alpha`, within any fade it is drawn in: a slot fading in
/// or out.
fn faded(alpha: f64, draw: impl FnOnce()) {
    if alpha >= 0.999 {
        draw();
        return;
    }
    if alpha <= 0.001 {
        return;
    }
    let outer = FADED.get();
    let inner = outer * alpha;
    NSGraphicsContext::saveGraphicsState_class();
    if let Some(context) = NSGraphicsContext::currentContext() {
        CGContext::set_alpha(Some(&context.CGContext()), inner);
    }
    FADED.set(inner);
    draw();
    FADED.set(outer);
    NSGraphicsContext::restoreGraphicsState_class();
}

/// Search's lift for a carried tab: a soft shadow under it while the hand has it.
fn lifted(draw: impl FnOnce()) {
    NSGraphicsContext::saveGraphicsState_class();
    palette::lift_shadow().set();
    draw();
    NSGraphicsContext::restoreGraphicsState_class();
}

/// What a draw of the row reads once.
#[derive(Clone, Copy)]
struct Paint<'a> {
    dark: bool,
    look: Look,
    spot: Spot,
    /// The tab drawn sunk, by its place among the tabs, and how far: 1 up, 0.97 down.
    giving: Option<usize>,
    give: f64,
    /// Each hover wash still showing, coming or going, and how strongly.
    wash: &'a [(TabId, Follow)],
    /// Each tab's titled face, coming or going.
    reveal: &'a Reveal<TabId>,
    /// The live tab's load line: how far along, and how strongly.
    line: Option<(f64, f64)>,
    cmd_held: bool,
    active: Option<TabId>,
    editing: Option<usize>,
    /// The group carried tabs would join if let go now, by its place.
    drop: Option<usize>,
}

impl Paint<'_> {
    /// How strongly `tab`'s hover wash shows this frame.
    fn wash_of(&self, tab: TabId) -> f64 {
        self.wash
            .iter()
            .find(|(id, _)| *id == tab)
            .map_or(0.0, |(_, wash)| wash.value().clamp(0.0, 1.0))
    }

    /// How far `tab`, drawn in `rect`, wears its titled face this frame; one not yet
    /// aimed is as wide as it is drawn.
    fn reveal_of(&self, tab: TabId, rect: NSRect) -> f64 {
        self.reveal
            .value(&tab)
            .unwrap_or(if titled(rect) { 1.0 } else { 0.0 })
    }
}

pub struct Ivars {
    /// Every menu item's target, the app delegate: the tab menu's items send
    /// their commands to it, as the find bar's do.
    commands: Retained<Commands>,
    spot: Cell<Spot>,
    inside: Cell<bool>,
    tracking: RefCell<Option<Retained<NSTrackingArea>>>,
    /// The tab under a press still down, by its place among the tabs.
    pressed: Cell<Option<usize>>,
    /// The tab drawn sunk (Search's `Give`), by its place: from the press until it
    /// has come back up, which is after the press is over.
    giving: Cell<Option<usize>>,
    /// How far it has sunk, 1 down to Search's 0.97, on the strip's frames.
    give: RefCell<Follow>,
    /// The hover washes on their way in or out: one coming under the pointer, the
    /// one it left fading, so a sweep along the row reads as one light moving.
    wash: RefCell<Vec<(TabId, Follow)>>,
    /// The live tab's load line, while the address bar is away and the strip says it.
    line: RefCell<Loading>,
    /// Where it is drawn, so a frame that moves only it redraws only there.
    line_rect: Cell<Option<NSRect>>,
    /// The live tab's pill as last drawn: what its page has been read paints inside
    /// it, and nothing of it shows outside, so a scroll report redraws only here.
    pill_rect: Cell<Option<NSRect>>,
    cmd_held: Cell<bool>,
    last_look: Cell<Option<Look>>,
    /// Every slot's springs.
    flock: RefCell<Flock<Key>>,
    /// The row's slots as last aimed, in order: a change in them is what moves.
    shown: RefCell<Vec<Key>>,
    /// Each group's fold as last aimed, to tell a group unfolding from a tab opening.
    folded: RefCell<HashMap<String, bool>>,
    /// The tab the field stood in as last aimed, to tell the field opening.
    field: RefCell<Option<Key>>,
    /// Each tab's titled face, fading with its width past `TAB_TITLED`.
    reveal: RefCell<Reveal<TabId>>,
    /// What each slot last said, to draw it while it fades once gone.
    faces: RefCell<HashMap<Key, String>>,
    grab: RefCell<Option<Grab>>,
    /// Where the carried tabs land if let go now: another group, under the hand.
    drop: RefCell<Option<GroupDrop>>,
    click: RefCell<Option<Click>>,
    /// Frames while something moves, paused when nothing does.
    frames: Frames,
    /// The live tab's pill on its way from the rectangle actually showing when the
    /// destination changed (Search's `matchedGeometryEffect("live")` on `glide`).
    live: RefCell<Live>,
}

define_class!(
    #[unsafe(super(NSView, NSResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "TapStrip"]
    #[ivars = Ivars]
    pub struct Strip;

    impl Strip {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }

        #[unsafe(method(acceptsFirstMouse:))]
        fn accepts_first_mouse(&self, _event: Option<&NSEvent>) -> bool {
            true
        }

        #[unsafe(method(accessibilityChildren))]
        fn accessibility_children(&self) -> *mut NSArray {
            // SAFETY: NSView's own children (the buttons and the field, when it is here).
            let mine: Option<Retained<NSArray>> =
                unsafe { msg_send![super(self), accessibilityChildren] };
            ax_children(self, mine)
        }

        #[unsafe(method(mouseDownCanMoveWindow))]
        fn can_move_window(&self) -> bool {
            false
        }

        #[unsafe(method(drawRect:))]
        fn draw_rect(&self, dirty: NSRect) {
            self.draw(dirty);
        }

        #[unsafe(method(viewDidChangeEffectiveAppearance))]
        fn appearance_changed(&self) {
            self.setNeedsDisplay(true);
        }

        #[unsafe(method(updateTrackingAreas))]
        fn update_tracking_areas(&self) {
            self.track();
            // SAFETY: the superclass's own implementation, as AppKit requires.
            let _: () = unsafe { msg_send![super(self), updateTrackingAreas] };
        }

        #[unsafe(method(mouseMoved:))]
        fn mouse_moved(&self, event: &NSEvent) {
            self.hover(Some(event));
        }

        #[unsafe(method(mouseEntered:))]
        fn mouse_entered(&self, event: &NSEvent) {
            self.hover(Some(event));
        }

        #[unsafe(method(mouseExited:))]
        fn mouse_exited(&self, _event: &NSEvent) {
            self.hover(None);
        }

        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, event: &NSEvent) {
            self.press(event);
        }

        #[unsafe(method(mouseDragged:))]
        fn mouse_dragged(&self, event: &NSEvent) {
            self.drag(event);
        }

        #[unsafe(method(mouseUp:))]
        fn mouse_up(&self, _event: &NSEvent) {
            self.release();
        }

        /// The row takes the keys only while tabs are picked, so ⌘C and Esc are
        /// theirs; any other time a click on a tab leaves the keys where they were.
        #[unsafe(method(acceptsFirstResponder))]
        fn accepts_first_responder(&self) -> bool {
            rt::read(|browser| browser.selection_count() > 0).unwrap_or(false)
        }

        /// The keys went elsewhere (the page, the field): the picked tabs are let
        /// go, so ⌘C copies whatever the keys are on now.
        #[unsafe(method(resignFirstResponder))]
        fn resign_first_responder(&self) -> bool {
            rt::dispatch(Browser::clear_selection);
            true
        }

        #[unsafe(method(keyDown:))]
        fn key_down(&self, event: &NSEvent) {
            // Esc lets the picked tabs go and gives the page the keys back.
            if event.keyCode() == 53 {
                rt::dispatch(|browser| {
                    browser.clear_selection();
                    browser.focus_page();
                });
                return;
            }
            // SAFETY: the superclass's own, passing the key on up the chain.
            let _: () = unsafe { msg_send![super(self), keyDown: event] };
        }

        /// ⌘C while tabs are picked: their addresses, one to a line.
        #[unsafe(method(copy:))]
        fn copy(&self, _sender: Option<&AnyObject>) {
            tabmenu::copy_selected();
        }

        #[unsafe(method(rightMouseDown:))]
        fn right_mouse_down(&self, event: &NSEvent) {
            self.context_menu(event);
        }

        #[unsafe(method(otherMouseDown:))]
        fn other_mouse_down(&self, event: &NSEvent) {
            // The wheel closes a tab, as everywhere.
            if let Spot::Tab(index) | Spot::Close(index) = self.spot_at(event)
                && let Some(id) = tab_at(index)
            {
                rt::dispatch(move |browser| browser.close(id));
            }
        }

        /// One frame of motion, from the display link.
        #[unsafe(method(stripFrame:))]
        fn strip_frame(&self, _link: &CADisplayLink) {
            self.frame_tick();
        }
    }
);

impl Strip {
    pub fn new(mtm: MainThreadMarker, frame: NSRect, commands: &Commands) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(Ivars {
            commands: commands.retain(),
            spot: Cell::new(Spot::Nothing),
            inside: Cell::new(false),
            tracking: RefCell::new(None),
            pressed: Cell::new(None),
            giving: Cell::new(None),
            give: RefCell::new(Follow::at(1.0)),
            wash: RefCell::new(Vec::new()),
            line: RefCell::new(Loading::default()),
            line_rect: Cell::new(None),
            pill_rect: Cell::new(None),
            cmd_held: Cell::new(false),
            last_look: Cell::new(None),
            flock: RefCell::new(Flock::default()),
            shown: RefCell::new(Vec::new()),
            folded: RefCell::new(HashMap::new()),
            field: RefCell::new(None),
            reveal: RefCell::new(Reveal::default()),
            faces: RefCell::new(HashMap::new()),
            grab: RefCell::new(None),
            drop: RefCell::new(None),
            click: RefCell::new(None),
            frames: Frames::default(),
            live: RefCell::new((None, None, Glide::default())),
        });
        // SAFETY: NSView's designated initialiser.
        let view: Retained<Self> = unsafe { msg_send![super(this), initWithFrame: frame] };
        LIVE_STRIP.with_borrow_mut(|slot| *slot = Some(view.clone()));
        install_events();
        view.refresh(None);
        view
    }

    /// Synchronize event-driven state; `None` reads the current modifier flags.
    fn refresh(&self, command: Option<bool>) {
        let command = command.unwrap_or_else(|| {
            NSEvent::modifierFlags_class().contains(NSEventModifierFlags::Command)
        });
        if sync_chrome(
            &self.ivars().last_look,
            &self.ivars().cmd_held,
            look(),
            command,
        ) {
            self.setNeedsDisplay(true);
        }
    }

    /// The look as last read, for the many questions a pointer asks.
    fn look_now(&self) -> Look {
        self.ivars().last_look.get().unwrap_or_else(look)
    }

    /// The row laid out for `width`: the slots, the field's slot if it stands
    /// in the row, and where everything goes.
    fn row_layout(
        &self,
        browser: &Browser,
        width: f64,
        trailing: f64,
    ) -> (Vec<Item>, Option<usize>, Layout) {
        let bar = self.look_now().bar;
        let (row, slots) = slots(browser);
        let editing = editing_slot(browser, &row, bar);
        let layout = layout(width, &slots, editing, trailing, active_slot(browser, &row));
        (row, editing, layout)
    }

    /// The row's target geometry now, with what each slot is.
    fn with_layout<R>(&self, f: impl FnOnce(&Browser, &[Item], &Layout) -> R) -> Option<R> {
        let bar = self.look_now().bar;
        let width = self.bounds().size.width;
        rt::read(|browser| {
            let (row, _, layout) = self.row_layout(browser, width, trailing(bar));
            f(browser, &row, &layout)
        })
    }

    /// Where the live tab is drawn, for the field to sit in while it is edited there.
    pub fn field_rect(&self) -> Option<NSRect> {
        self.with_layout(|browser, row, layout| {
            let index = editing_slot(browser, row, self.look_now().bar)?;
            let rect = layout.tabs.get(index).copied()?;
            let right = if titled(rect) { 30.0 } else { 12.0 };
            Some(palette::field_frame(palette::text_line(rect, 12.0, right)))
        })
        .flatten()
    }

    /// Right-click: a tab's, heading's or the empty row's menu.
    fn context_menu(&self, event: &NSEvent) {
        match self.spot_at(event) {
            Spot::Tab(index) | Spot::Close(index) => {
                let Some(id) = tab_at(index) else { return };
                let Some(state) = rt::read(|browser| {
                    let tab = browser.tab(id)?;
                    let among = browser.is_selected(id);
                    Some(TabState {
                        has_page: !tab.is_blank() && !tab.is_internal(),
                        can_reopen: browser.can_reopen(),
                        pinned: tab.is_pinned(),
                        group: tab
                            .group()
                            .and_then(|g| browser.groups().iter().position(|x| x.id == g)),
                        groups: browser.groups().iter().map(|g| g.name.clone()).collect(),
                        can_sleep: browser.awake_because(id).is_none(),
                        picked: if among { browser.selection_count() } else { 0 },
                        picked_groups: if among && browser.selection_count() > 1 {
                            browser
                                .tabs()
                                .iter()
                                .filter(|t| browser.is_selected(t.id))
                                .map(|t| {
                                    t.group().and_then(|g| {
                                        browser.groups().iter().position(|x| x.id == g)
                                    })
                                })
                                .collect()
                        } else {
                            Vec::new()
                        },
                    })
                })
                .flatten() else {
                    return;
                };
                tabmenu::show_tab(
                    self.mtm(),
                    &self.ivars().commands,
                    event,
                    self.as_ref(),
                    id,
                    &state,
                );
            }
            Spot::Heading(place) => {
                let Some((collapsed, colour)) = rt::read(|browser| {
                    browser
                        .groups()
                        .get(place)
                        .map(|g| (g.collapsed, g.colour.clone()))
                })
                .flatten() else {
                    return;
                };
                tabmenu::show_group(
                    self.mtm(),
                    &self.ivars().commands,
                    event,
                    self.as_ref(),
                    place,
                    collapsed,
                    colour.as_deref(),
                );
            }
            Spot::Nothing => {
                let can_reopen = rt::read(Browser::can_reopen).unwrap_or(false);
                tabmenu::show_empty(self.mtm(), &self.ivars().commands, event, self, can_reopen);
            }
            Spot::Plus => {}
        }
    }

    fn spot_at(&self, event: &NSEvent) -> Spot {
        let point = self.convertPoint_fromView(event.locationInWindow(), None);
        let height = self.bounds().size.height;
        self.with_layout(|browser, row, layout| {
            let flock = self.ivars().flock.borrow();
            let layout = Layout {
                tabs: row
                    .iter()
                    .zip(&layout.tabs)
                    .map(|(item, rect)| drawn_rect(&flock, &key_of(browser, item), *rect))
                    .collect(),
                plus: drawn_rect(&flock, &Key::Plus, layout.plus),
                end: layout.end,
            };
            // The plus first, so it, not a tab, takes the click.
            if contains(column(layout.plus, height), point) {
                return Spot::Plus;
            }
            let Some(slot) = slot_at(&layout, point, height) else {
                return Spot::Nothing;
            };
            let (Some(item), Some(rect)) = (row.get(slot), layout.tabs.get(slot)) else {
                return Spot::Nothing;
            };
            let index = match item {
                Item::Heading(place) => return Spot::Heading(*place),
                Item::Tab(index) => *index,
            };
            if titled(*rect) && contains(close_rect(*rect), point) {
                Spot::Close(index)
            } else {
                Spot::Tab(index)
            }
        })
        .unwrap_or_default()
    }

    fn carrying(&self) -> bool {
        self.ivars()
            .grab
            .borrow()
            .as_ref()
            .is_some_and(|g| g.carrying)
    }

    fn hover(&self, event: Option<&NSEvent>) {
        if self.carrying() {
            return;
        }
        let spot = event.map_or(Spot::Nothing, |e| self.spot_at(e));
        let inside = event.is_some();
        if spot != self.ivars().spot.get() || inside != self.ivars().inside.get() {
            self.ivars().spot.set(spot);
            self.ivars().inside.set(inside);
            // The draw moves the wash onto whichever tab is now under the pointer.
            self.setNeedsDisplay(true);
        }
    }

    /// The hover wash onto `under` (none: off the tabs), and off every other tab.
    /// Asked on every draw, by what is under the pointer's place now: a tab that
    /// slides in under a still pointer (its neighbour closed by its cross) takes the
    /// wash and its cross at once, ready for the next click.
    fn wash_to(&self, under: Option<TabId>) {
        let settled = {
            let wash = self.ivars().wash.borrow();
            wash.iter()
                .all(|(id, follow)| (follow.target() > 0.0) == (Some(*id) == under))
                && under.is_none_or(|id| wash.iter().any(|(t, _)| *t == id))
        };
        if settled {
            return;
        }
        let curve = Curve::QUICK.now();
        let mut wash = self.ivars().wash.borrow_mut();
        let mut moved = false;
        for (id, follow) in wash.iter_mut() {
            let target = if Some(*id) == under { 1.0 } else { 0.0 };
            if (follow.target() - target).abs() > f64::EPSILON {
                follow.aim(target, curve);
                moved = true;
            }
        }
        if let Some(id) = under
            && !wash.iter().any(|(t, _)| *t == id)
        {
            let mut follow = Follow::at(0.0);
            follow.aim(1.0, curve);
            wash.push((id, follow));
            moved = true;
        }
        if curve == Curve::Instant {
            wash.retain(|(_, follow)| follow.target() > 0.0);
        }
        drop(wash);
        if moved {
            self.animate();
        }
    }

    /// The give: the tab at `down` sinks, or (none) the one sunk comes back up.
    /// `at_once`: a carry took it into the hand, which has no give.
    fn give(&self, down: Option<usize>, at_once: bool) {
        let mut give = self.ivars().give.borrow_mut();
        match down {
            Some(index) => {
                self.ivars().giving.set(Some(index));
                give.aim(0.97, Curve::QUICK.now());
            }
            None if at_once => {
                self.ivars().giving.set(None);
                give.set(1.0);
            }
            // Down answers at once, back up settles, as Search's `Give` has it.
            None => give.aim(1.0, Curve::SETTLE.now()),
        }
        if (give.value() - give.target()).abs() < 1e-9 && give.target() >= 1.0 {
            self.ivars().giving.set(None);
        }
        drop(give);
        self.animate();
        self.setNeedsDisplay(true);
    }

    fn press(&self, event: &NSEvent) {
        let spot = self.spot_at(event);
        let x = self.convertPoint_fromView(event.locationInWindow(), None).x;
        // ⌘-click and ⇧-click pick tabs rather than going to one (Search's
        // `extendTabSelection`); the row takes the keys while any are picked.
        let flags = event.modifierFlags();
        let (shift, command) = (
            flags.contains(NSEventModifierFlags::Shift),
            flags.contains(NSEventModifierFlags::Command),
        );
        if (shift || command)
            && let Spot::Tab(index) = spot
        {
            let Some(id) = tab_at(index) else { return };
            rt::dispatch(move |browser| {
                browser.extend_selection(id, shift, command);
                if browser.selection_count() == 0 {
                    browser.focus_page();
                }
            });
            if rt::read(|browser| browser.selection_count() > 0).unwrap_or(false)
                && let Some(window) = self.window()
            {
                window.makeFirstResponder(Some(self));
            }
            return;
        }
        // A tab (or its cross) goes down under the press, and sinks if Settings says
        // tabs give; `mouseUp:` lets it back up.
        if let Spot::Tab(index) | Spot::Close(index) = spot {
            self.ivars().pressed.set(Some(index));
            if self.look_now().give {
                self.give(Some(index), false);
            }
            self.setNeedsDisplay(true);
        }
        self.ivars().grab.replace(None);
        self.ivars().drop.replace(None);
        self.ivars().click.replace(None);
        match spot {
            Spot::Close(index) => {
                if let Some(id) = tab_at(index) {
                    rt::dispatch(move |browser| browser.close(id));
                }
            }
            Spot::Tab(index) => {
                let Some(id) = tab_at(index) else { return };
                let live = rt::read(|browser| browser.active() == Some(id)).unwrap_or(false);
                // Any other tab is picked at once, as it goes into the hand; any tab
                // becomes the field on release, unless the press became a carry. Tap
                // departs from Search's `DragStrip` here, which opens the field on the
                // live tab alone and only while the address bar is away (docs/PLAN.md).
                // A plain click lets any picked tabs go, and the page has the keys
                // until the field opens on release; on one of several picked, only
                // once it is let go without a carry, since a carry takes them all
                // along.
                let (picked, among) = rt::read(|browser| {
                    let count = browser.selection_count();
                    (count > 0, count > 1 && browser.is_selected(id))
                })
                .unwrap_or_default();
                if picked && !among {
                    rt::dispatch(|browser| {
                        browser.clear_selection();
                        browser.focus_page();
                    });
                }
                if among {
                    self.ivars().click.replace(Some(Click::Unpick(id)));
                } else {
                    self.ivars().click.replace(Some(Click::Edit));
                }
                if !live && !among {
                    rt::dispatch(move |browser| browser.select(id));
                }
                self.grab(
                    Carried::Tabs {
                        lead: id,
                        run: vec![id],
                    },
                    &Key::Tab(id),
                    x,
                );
            }
            Spot::Heading(place) => {
                let Some(group) =
                    rt::read(|browser| browser.groups().get(place).map(|g| g.id.clone())).flatten()
                else {
                    return;
                };
                self.ivars().click.replace(Some(Click::Fold(group.clone())));
                self.grab(Carried::Group(group.clone()), &Key::Heading(group), x);
            }
            Spot::Plus => rt::dispatch(|browser| browser.begin_editing(true)),
            Spot::Nothing => {
                // The empty row is the titlebar: a press moves the window, wherever
                // it came from, and a double click does what the system's title-bar
                // double click does (zoom by default). Not Search's double-click new
                // tab: a blank tab is one ⌘T away, and the empty row is nobody's
                // button.
                let Some(window) = self.window() else { return };
                if event.clickCount() == 2 {
                    title_bar_double_click(&window);
                } else {
                    window.performWindowDragWithEvent(event);
                }
            }
        }
    }

    /// A press on a slot that may become a carry, from where it stands now.
    fn grab(&self, what: Carried, key: &Key, x: f64) {
        let origin = self
            .with_layout(|browser, row, layout| {
                row.iter()
                    .zip(&layout.tabs)
                    .find(|(item, _)| key_of(browser, item) == *key)
                    .map(|(_, rect)| {
                        drawn_rect(&self.ivars().flock.borrow(), key, *rect)
                            .origin
                            .x
                    })
            })
            .flatten();
        let Some(origin) = origin else { return };
        self.ivars().grab.replace(Some(Grab {
            what,
            start: x,
            origin,
            travel: 0.0,
            down: 0.0,
            carrying: false,
        }));
    }

    fn drag(&self, event: &NSEvent) {
        let point = self.convertPoint_fromView(event.locationInWindow(), None);
        {
            let mut grab = self.ivars().grab.borrow_mut();
            let Some(grab) = grab.as_mut() else { return };
            grab.travel = point.x - grab.start;
            grab.down = point.y;
            if !grab.carrying {
                if grab.travel.abs() < CARRY {
                    return;
                }
                // In the hand now: no click on release, and no give under it.
                grab.carrying = true;
                self.ivars().click.replace(None);
                if self.ivars().pressed.take().is_some() {
                    self.give(None, true);
                }
                // One of several picked: the others of its block gather beside it
                // and go along.
                if let Carried::Tabs { lead, run } = &mut grab.what {
                    let lead = *lead;
                    let gathered = rt::update(|browser| browser.gather(lead)).unwrap_or_default();
                    if !gathered.is_empty() {
                        *run = gathered;
                    }
                }
            }
        }
        rt::settle();
        self.carry();
        self.animate();
        self.setNeedsDisplay(true);
    }

    fn release(&self) {
        // The press is over wherever it lands; the tab springs back up.
        if self.ivars().pressed.take().is_some() {
            self.give(None, false);
        }
        let grab = self.ivars().grab.take();
        let click = self.ivars().click.take();
        let drop = self.ivars().drop.take();
        if let Some(grab) = grab.filter(|g| g.carrying) {
            // Let go over another group: the carried tabs join it there.
            if let (Some(to), Carried::Tabs { run, .. }) = (drop, grab.what) {
                rt::dispatch(move |browser| browser.drop_into_group(&run, &to));
            }
            // Let go: use the current motion preference even if the row never reordered.
            self.ivars().flock.borrow_mut().release(Curve::settle_now());
            self.animate();
            self.setNeedsDisplay(true);
            return;
        }
        match click {
            Some(Click::Edit) => rt::dispatch(|browser| {
                if browser.editing().is_none() {
                    browser.begin_editing(false);
                }
            }),
            Some(Click::Fold(group)) => rt::dispatch(move |browser| {
                if let Some(place) = browser.groups().iter().position(|g| g.id == group) {
                    browser.toggle_group(place);
                }
            }),
            Some(Click::Unpick(id)) => rt::dispatch(move |browser| {
                browser.clear_selection();
                browser.select(id);
                browser.focus_page();
            }),
            None => {}
        }
    }

    /// The carried slot past a neighbour: the model reorders, and the row glides.
    fn carry(&self) {
        let Some(grab) = self.ivars().grab.borrow().clone().filter(|g| g.carrying) else {
            return;
        };
        let left = grab.origin + grab.travel;
        // Over another group, the tabs wait to join it on release (Search's
        // `groupDestination`) rather than moving along their own block.
        let height = self.bounds().size.height;
        let drop = self
            .with_layout(|browser, row, layout| {
                let Carried::Tabs { lead, run } = &grab.what else {
                    return None;
                };
                let me = browser.tab(*lead).filter(|t| !t.is_pinned())?;
                let spans = drop_spans(browser, row, &layout.tabs);
                let hand = NSPoint::new(grab.start + grab.travel, grab.down);
                drop_at(hand, height, layout, &spans, run)
                    .filter(|to| Some(to.group.as_str()) != group_of(me))
            })
            .flatten();
        let over = drop.is_some();
        self.ivars().drop.replace(drop);
        if over {
            return;
        }
        let wanted = self
            .with_layout(|browser, row, layout| match &grab.what {
                Carried::Tabs { lead, run } => {
                    let me = browser.tab(*lead)?;
                    let block = (me.is_pinned(), group_of(me));
                    let carried = id_set(run);
                    // Each tab of the block on its own, the carried run as one.
                    let mut spans: Vec<(f64, f64)> = Vec::new();
                    let mut at: Option<usize> = None;
                    let mut lead_x = None;
                    for (item, rect) in row.iter().zip(&layout.tabs) {
                        let Item::Tab(index) = item else { continue };
                        let tab = &browser.tabs()[*index];
                        if (tab.is_pinned(), group_of(tab)) != block {
                            continue;
                        }
                        let span = (rect.origin.x, rect.origin.x + rect.size.width);
                        if tab.id == *lead {
                            lead_x = Some(rect.origin.x);
                        }
                        if !carried.contains(&tab.id) {
                            spans.push(span);
                        } else if let Some(open) = at {
                            spans[open].1 = span.1;
                        } else {
                            at = Some(spans.len());
                            spans.push(span);
                        }
                    }
                    let (at, lead_x) = (at?, lead_x?);
                    let (start, end) = spans[at];
                    // The run's left edge where the hand has it: the pressed tab is
                    // under the hand, the rest of the run beside it.
                    let left = left - (lead_x - start);
                    let to = place_among(&spans, at, left, left + (end - start));
                    (to != at).then_some(Move::Tabs(run.clone(), to))
                }
                Carried::Group(group) => {
                    let spans = group_spans(browser, row, &layout.tabs);
                    let at = spans.iter().position(|(id, _)| id == group)?;
                    let (start, end) = spans[at].1;
                    let edges: Vec<(f64, f64)> = spans.iter().map(|(_, span)| *span).collect();
                    let to = place_among(&edges, at, left, left + (end - start));
                    (to != at).then_some(Move::Group(at, to))
                }
            })
            .flatten();
        match wanted {
            Some(Move::Tabs(run, to)) => rt::dispatch(move |browser| browser.move_tabs(&run, to)),
            Some(Move::Group(from, to)) => {
                rt::dispatch(move |browser| browser.move_group(from, to));
            }
            None => {}
        }
    }

    /// Frames from now on, until nothing moves.
    fn animate(&self) {
        self.ivars().frames.run(self, sel!(stripFrame:));
    }

    /// A tick of the load in front, while the row says where it has got to: the
    /// line's target moved, began or ended, and only its foot redraws. The row's
    /// slots stand as they were — a load's own progress draws no other pixel here.
    pub fn load_changed(&self) {
        let Some((tab, loading, progress)) = rt::read(|browser| {
            let tab = browser.active_tab();
            (
                tab.map(|t| t.id),
                tab.is_some_and(Tab::loading),
                tab.map_or(0.0, Tab::progress),
            )
        }) else {
            return;
        };
        let wants = self
            .ivars()
            .line
            .borrow_mut()
            .update(tab, loading, progress);
        if wants {
            self.animate();
        }
        match self.ivars().line_rect.get() {
            Some(rect) => self.setNeedsDisplayInRect(rect),
            None => self.setNeedsDisplay(true),
        }
    }

    fn frame_tick(&self) {
        let ivars = self.ivars();
        let dt = ivars.frames.dt();
        let moving = ivars.flock.borrow_mut().step(dt);
        let gliding = ivars.live.borrow_mut().2.step(dt);
        let washing = {
            let mut wash = ivars.wash.borrow_mut();
            let mut any = false;
            wash.retain_mut(|(_, follow)| {
                let on = follow.step(dt);
                any |= on;
                on || follow.target() > 0.0
            });
            any
        };
        let giving = {
            let mut give = ivars.give.borrow_mut();
            let on = give.step(dt);
            if !on && give.target() >= 1.0 {
                ivars.giving.set(None);
            }
            on
        };
        let lining = ivars.line.borrow_mut().step(dt);
        let revealing = ivars.reveal.borrow_mut().step(dt);
        let row = moving || gliding || washing || giving || revealing;
        match ivars.line_rect.get() {
            // Only the load's line moved: only it is drawn again, not every tab.
            Some(rect) if lining && !row && !self.carrying() => self.setNeedsDisplayInRect(rect),
            _ => self.setNeedsDisplay(true),
        }
        if !row && !lining {
            ivars.frames.pause();
            // What the gone slots said is no longer wanted.
            let flock = ivars.flock.borrow();
            ivars
                .faces
                .borrow_mut()
                .retain(|key, _| flock.place(key).is_some());
            ivars
                .reveal
                .borrow_mut()
                .retain(|id| flock.place(&Key::Tab(*id)).is_some());
        }
    }

    fn track(&self) {
        if let Some(old) = self.ivars().tracking.borrow_mut().take() {
            self.removeTrackingArea(&old);
        }
        let options = NSTrackingAreaOptions::MouseMoved
            | NSTrackingAreaOptions::MouseEnteredAndExited
            | NSTrackingAreaOptions::ActiveAlways
            | NSTrackingAreaOptions::InVisibleRect;
        // SAFETY: a fresh allocation; the owner is this view, which outlives the area
        // (the area is removed above before a new one replaces it).
        let area = unsafe {
            NSTrackingArea::initWithRect_options_owner_userInfo(
                NSTrackingArea::alloc(),
                self.bounds(),
                options,
                Some(self.as_ref()),
                None,
            )
        };
        self.addTrackingArea(&area);
        *self.ivars().tracking.borrow_mut() = Some(area);
    }

    /// Tells the springs where the row now wants every slot. A change in the slots
    /// themselves (opened, closed, moved, folded) glides there, and so does another
    /// tab going live (see `settle_row`); anything else (a resize, the field widening
    /// the live tab) is there at once. A group that unfolds sends its tabs out from
    /// under its heading; one that folds takes them back under it. `editing` is the
    /// slot the field stands in.
    fn aim(&self, browser: &Browser, row: &[Item], layout: &Layout, editing: Option<usize>) {
        let keys: Vec<Key> = row
            .iter()
            .map(|item| key_of(browser, item))
            .chain([Key::Plus])
            .collect();
        let field = editing.and_then(|index| keys.get(index).cloned());
        let opened = field.is_some() && *self.ivars().field.borrow() != field;
        self.ivars().field.replace(field);
        let moved = {
            let shown = self.ivars().shown.borrow();
            !shown.is_empty() && *shown != keys
        };
        let now: HashMap<String, bool> = browser
            .groups()
            .iter()
            .map(|g| (g.id.clone(), g.collapsed))
            .collect();
        let before = self.ivars().folded.replace(now.clone());
        let turned = |group: &str, folded: bool| {
            before.get(group) == Some(&!folded) && now.get(group) == Some(&folded)
        };
        let headings: HashMap<&str, f64> = row
            .iter()
            .zip(&layout.tabs)
            .filter_map(|(item, rect)| match item {
                Item::Heading(place) => browser
                    .groups()
                    .get(*place)
                    .map(|g| (g.id.as_str(), rect.origin.x)),
                Item::Tab(_) => None,
            })
            .collect();
        let mut aims: Vec<Aim<Key>> = row
            .iter()
            .zip(&layout.tabs)
            .zip(&keys)
            .map(|((item, rect), key)| Aim {
                key: key.clone(),
                x: rect.origin.x,
                width: rect.size.width,
                from: match item {
                    Item::Tab(index) => group_of(&browser.tabs()[*index])
                        .filter(|g| turned(g, false))
                        .and_then(|g| headings.get(g).copied()),
                    Item::Heading(_) => None,
                },
            })
            .collect();
        aims.push(Aim {
            key: Key::Plus,
            x: layout.plus.origin.x,
            width: layout.plus.size.width,
            from: None,
        });
        let switched = self.switch_live(browser, row, layout, browser.active());
        let curve = if moved || switched {
            Curve::settle_now()
        } else {
            Curve::SETTLE
        };
        settle_row(
            &mut self.ivars().flock.borrow_mut(),
            &aims,
            moved,
            switched,
            opened,
            curve,
            |key| match key {
                Key::Tab(id) => browser
                    .tab(*id)
                    .and_then(group_of)
                    .filter(|g| turned(g, true))
                    .and_then(|g| headings.get(g).copied()),
                Key::Heading(_) | Key::Plus => None,
            },
        );
        let fading = reveal_row(
            &mut self.ivars().reveal.borrow_mut(),
            &aims,
            opened,
            Curve::FADE.now(),
        );
        if *self.ivars().shown.borrow() != keys {
            self.ivars().shown.replace(keys);
        }
        if moved || switched || fading {
            self.animate();
        }
    }

    /// Another tab is live: the pill sets off from what is actually drawn, including
    /// partway through an earlier trip. Answers whether it did.
    fn switch_live(
        &self,
        browser: &Browser,
        row: &[Item],
        layout: &Layout,
        active: Option<TabId>,
    ) -> bool {
        if self.ivars().live.borrow().1 == active {
            return false;
        }
        let current = {
            let flock = self.ivars().flock.borrow();
            let at = |key: &Key, rect: NSRect| {
                (
                    drawn_rect(&flock, key, rect),
                    flock.place(key).map_or(1.0, |p| p.alpha),
                )
            };
            self.live_pill(browser, row, layout, &at)
        };
        retarget_live(
            &mut self.ivars().live.borrow_mut(),
            active,
            current,
            Curve::glide_now(),
        )
    }

    /// The live tab's pill where it is this frame: from the rectangle where its latest
    /// trip began to the destination where that tab is drawn now.
    fn live_pill(
        &self,
        browser: &Browser,
        row: &[Item],
        layout: &Layout,
        at: &dyn Fn(&Key, NSRect) -> (NSRect, f64),
    ) -> Option<NSRect> {
        let (from, to, glide) = *self.ivars().live.borrow();
        let drawn = |id: TabId| {
            row.iter()
                .zip(&layout.tabs)
                .find(
                    |(item, _)| matches!(item, Item::Tab(index) if browser.tabs()[*index].id == id),
                )
                .map(|(_, rect)| at(&Key::Tab(id), *rect).0)
        };
        let target = drawn(to?)?;
        Some(glide_pill(from, target, glide.progress()))
    }

    /// The carried slot (or group) where the hand has it.
    fn hold_carried(&self, browser: &Browser, row: &[Item], layout: &Layout) -> HashSet<Key> {
        let Some(grab) = self.ivars().grab.borrow().clone().filter(|g| g.carrying) else {
            return HashSet::new();
        };
        let x = grab.origin + grab.travel;
        let mut flock = self.ivars().flock.borrow_mut();
        match &grab.what {
            Carried::Tabs { lead, run } => {
                let Some(lead_x) = row
                    .iter()
                    .zip(&layout.tabs)
                    .find(|(item, _)| matches!(item, Item::Tab(index) if browser.tabs()[*index].id == *lead))
                    .map(|(_, rect)| rect.origin.x)
                else {
                    return HashSet::new();
                };
                let run = id_set(run);
                let mut held = HashSet::new();
                for (item, rect) in row.iter().zip(&layout.tabs) {
                    if let Item::Tab(index) = item
                        && run.contains(&browser.tabs()[*index].id)
                    {
                        let key = Key::Tab(browser.tabs()[*index].id);
                        flock.hold(&key, rect.origin.x + (x - lead_x));
                        held.insert(key);
                    }
                }
                held
            }
            Carried::Group(group) => {
                let Some(heading_x) = row
                    .iter()
                    .zip(&layout.tabs)
                    .find(|(item, _)| {
                        matches!(item, Item::Heading(_)) && in_group(browser, item, group)
                    })
                    .map(|(_, rect)| rect.origin.x)
                else {
                    return HashSet::new();
                };
                let mut held = HashSet::new();
                for (item, rect) in row.iter().zip(&layout.tabs) {
                    if in_group(browser, item, group) {
                        let key = key_of(browser, item);
                        flock.hold(&key, rect.origin.x + (x - heading_x));
                        held.insert(key);
                    }
                }
                held
            }
        }
    }

    #[allow(clippy::too_many_lines)] // the row, gone slots, carried ones, then the plus
    fn draw(&self, dirty: NSRect) {
        let dark = palette::is_dark(self);
        let bounds = self.bounds();
        // What AppKit will show of this draw, widened past a shadow's spill: the
        // load line's frames dirty only its sliver under the live tab, and a slot
        // outside the shown ground can put no pixel in it, so its drawing is
        // skipped below (what it said is still kept). Everything else here (the
        // springs' aim, the line's own state) still runs, as it did when every
        // slot was drawn.
        let shown = NSRect::new(
            NSPoint::new(dirty.origin.x - 24.0, dirty.origin.y - 24.0),
            NSSize::new(dirty.size.width + 48.0, dirty.size.height + 48.0),
        );
        // Read on every draw, so a Settings change is in the next frame (see `Look`).
        // This also keeps the cached state event-driven: no idle settings poll.
        let look = look();
        sync_chrome(
            &self.ivars().last_look,
            &self.ivars().cmd_held,
            look,
            PRESENT.get() && NSEvent::modifierFlags_class().contains(NSEventModifierFlags::Command),
        );
        palette::GROUND.resolve(dark).setFill();
        NSBezierPath::fillRect(bounds);
        if !look.bar {
            // The line between the row and the page; the address bar draws its own.
            palette::HAIRLINE.resolve(dark).setFill();
            NSBezierPath::fillRect(NSRect::new(
                NSPoint::new(0.0, bounds.size.height - 1.0),
                NSSize::new(bounds.size.width, 1.0),
            ));
        }
        let inside = self.ivars().inside.get();
        let trailing = trailing(look.bar);
        // A row too long for the window stops at the doors rather than running under them.
        NSBezierPath::clipRect(NSRect::new(
            NSPoint::new(0.0, 0.0),
            NSSize::new((bounds.size.width - trailing).max(0.0), bounds.size.height),
        ));
        let _ = rt::read(|browser| {
            let (row, editing, layout) = self.row_layout(browser, bounds.size.width, trailing);
            self.aim(browser, &row, &layout, editing);
            let carried = self.hold_carried(browser, &row, &layout);
            // The live tab's load line, here only while the address bar is away.
            let front = browser.active_tab().filter(|_| !look.bar);
            let wants = self.ivars().line.borrow_mut().update(
                front.map(|tab| tab.id),
                front.is_some_and(Tab::loading),
                front.map_or(0.0, Tab::progress),
            );
            if wants {
                self.animate();
            }
            let spot = self.ivars().spot.get();
            self.wash_to(match spot {
                Spot::Tab(index) | Spot::Close(index) if !self.carrying() => {
                    browser.tabs().get(index).map(|tab| tab.id)
                }
                _ => None,
            });
            let wash = self.ivars().wash.borrow();
            let paint = Paint {
                dark,
                look,
                spot: self.ivars().spot.get(),
                giving: self.ivars().giving.get(),
                give: self.ivars().give.borrow().value(),
                wash: &wash,
                reveal: &self.ivars().reveal.borrow(),
                line: self.ivars().line.borrow().drawn(),
                cmd_held: self.ivars().cmd_held.get(),
                active: browser.active(),
                editing,
                drop: self
                    .ivars()
                    .drop
                    .borrow()
                    .as_ref()
                    .and_then(|to| browser.groups().iter().position(|g| g.id == to.group)),
            };
            let flock = self.ivars().flock.borrow();
            // Where a slot is drawn this frame: its springs' place, at the row's height.
            let at = |key: &Key, rect: NSRect| -> (NSRect, f64) {
                (
                    drawn_rect(&flock, key, rect),
                    flock.place(key).map_or(1.0, |p| p.alpha),
                )
            };
            // The tabs stop where the layout says (the helm's edge);
            // the state is restored below, before the plus itself is drawn.
            NSGraphicsContext::saveGraphicsState_class();
            NSBezierPath::clipRect(NSRect::new(
                NSPoint::new(palette::LIGHTS, 0.0),
                NSSize::new((layout.end - palette::LIGHTS).max(0.0), bounds.size.height),
            ));
            let top = (palette::STRIP - palette::ROW) / 2.0;
            // What has gone, fading under the rest.
            for (key, place) in flock.leaving() {
                let rect = NSRect::new(
                    NSPoint::new(place.x, top),
                    NSSize::new(place.width, palette::ROW),
                );
                faded(place.alpha, || self.draw_gone(browser, key, rect, &paint));
            }
            draw_group_lines(browser, &row, &layout, &at, dark);
            if let Some(place) = paint.drop {
                drop_plate(browser, &row, &layout, place, dark);
            }
            // The live tab's pill, under every tab, gliding when another is picked.
            let pill = self.live_pill(browser, &row, &layout, &at);
            if let Some(rect) = pill {
                live_pill(rect, dark);
            }
            self.ivars().pill_rect.set(pill);
            self.ivars().line_rect.set(pill.map(|rect| {
                NSRect::new(
                    NSPoint::new(rect.origin.x, rect.origin.y + rect.size.height - 5.0),
                    NSSize::new(rect.size.width, 6.0),
                )
            }));
            let mut faces = self.ivars().faces.borrow_mut();
            for (slot, (item, rect)) in row.iter().zip(&layout.tabs).enumerate() {
                let key = key_of(browser, item);
                let (rect, alpha) = at(&key, *rect);
                let drawn = palette::overlaps(rect, shown);
                // What the slot says is kept even when it is not drawn: a slot
                // that goes is drawn by what it last said. A slot already known
                // is left alone; a new one is named once, so that a tab which
                // never came into view still has something to fade out with.
                if !drawn && faces.contains_key(&key) {
                    continue;
                }
                let label = match item {
                    Item::Heading(place) => browser.groups()[*place].name.clone(),
                    Item::Tab(index) => browser.tabs()[*index].label(),
                };
                if faces.get(&key) != Some(&label) {
                    faces.insert(key.clone(), label);
                }
                if !drawn {
                    continue;
                }
                if carried.contains(&key) {
                    continue;
                }
                faded(alpha, || draw_item(browser, &paint, slot, item, rect));
            }
            drop(faces);
            // In the hand: over everything, lifted.
            for (slot, (item, rect)) in row.iter().zip(&layout.tabs).enumerate() {
                let key = key_of(browser, item);
                if !carried.contains(&key) {
                    continue;
                }
                let (rect, _) = at(&key, *rect);
                lifted(|| match item {
                    Item::Heading(place) => {
                        let colour = browser.groups()[*place].colour.as_deref();
                        palette::group_colour(colour).resolve(dark).setFill();
                        palette::pill_path(rect).fill();
                    }
                    Item::Tab(_) => {
                        palette::WASH.resolve(dark).setFill();
                        palette::pill_path(rect).fill();
                    }
                });
                draw_item(browser, &paint, slot, item, rect);
            }
            NSGraphicsContext::restoreGraphicsState_class();
            let (plus_rect, _) = at(&Key::Plus, layout.plus);
            // The plus is always there to be found; only its wash waits for the pointer.
            if inside && paint.spot == Spot::Plus {
                palette::HOVER.resolve(dark).setFill();
                palette::pill_path(plus_rect).fill();
            }
            plus(plus_rect, &palette::MUTED.resolve(dark));
        });
    }

    /// A slot that has gone, as it fades: a tab still in the row's model (folded away)
    /// as it was drawn, one that closed, or a group that went, by what it last said.
    fn draw_gone(&self, browser: &Browser, key: &Key, rect: NSRect, paint: &Paint) {
        let dark = paint.dark;
        match key {
            Key::Tab(id) => {
                if let Some((index, tab)) =
                    browser.tabs().iter().enumerate().find(|(_, t)| t.id == *id)
                {
                    draw_tab(browser, paint, None, index, tab, rect, true);
                    return;
                }
            }
            Key::Heading(group) => {
                if let Some(group) = browser.groups().iter().find(|g| g.id == *group) {
                    draw_heading(&group.name, group.colour.as_deref(), rect, false, dark);
                    return;
                }
            }
            Key::Plus => return,
        }
        if let Some(label) = self.ivars().faces.borrow().get(key) {
            let text = palette::text_line(rect, 12.0, 12.0);
            palette::draw_text(label, text, &palette::MUTED.resolve(dark));
        }
    }
}

/// The group carried tabs would join if let go now, heading through last tab, on a
/// plate of its colour under them: the hand covers the heading it is over, so the
/// whole group says it.
fn drop_plate(browser: &Browser, row: &[Item], layout: &Layout, place: usize, dark: bool) {
    let Some(group) = browser.groups().get(place) else {
        return;
    };
    let Some((_, (start, end))) = group_spans(browser, row, &layout.tabs)
        .into_iter()
        .find(|(id, _)| *id == group.id)
    else {
        return;
    };
    let top = (palette::STRIP - palette::ROW) / 2.0;
    let path = palette::pill_path(NSRect::new(
        NSPoint::new(start - 3.0, top - 3.0),
        NSSize::new(end - start + 6.0, palette::ROW + 6.0),
    ));
    let colour = palette::group_colour(group.colour.as_deref()).resolve(dark);
    colour
        .colorWithAlphaComponent(if dark { 0.22 } else { 0.14 })
        .setFill();
    path.fill();
    colour.colorWithAlphaComponent(0.7).setStroke();
    path.setLineWidth(1.5);
    path.stroke();
}

/// The group tabs let go at `hand` would join (Search's `GroupDropFrames.resolve`).
/// A clipped heading or tab can't take a drop, even if its span reaches under the
/// window controls.
fn drop_at(
    hand: NSPoint,
    height: f64,
    layout: &Layout,
    spans: &[GroupSpans<'_>],
    carried: &[TabId],
) -> Option<GroupDrop> {
    if !layout.shows_tabs_at(hand.x) || !(0.0..height).contains(&hand.y) {
        return None;
    }
    groups::drop_target(hand.x, spans, carried)
}

/// Each group in the row for a drop: its heading's span and its shown tabs'.
fn drop_spans<'a>(browser: &'a Browser, row: &[Item], rects: &[NSRect]) -> Vec<GroupSpans<'a>> {
    let mut spans: Vec<GroupSpans<'a>> = Vec::new();
    for (item, rect) in row.iter().zip(rects) {
        let span = (rect.origin.x, rect.origin.x + rect.size.width);
        match item {
            Item::Heading(place) => {
                if let Some(group) = browser.groups().get(*place) {
                    spans.push(GroupSpans {
                        group: &group.id,
                        collapsed: group.collapsed,
                        heading: span,
                        members: Vec::new(),
                    });
                }
            }
            Item::Tab(index) => {
                let tab = &browser.tabs()[*index];
                if let (Some(group), Some(last)) = (group_of(tab), spans.last_mut())
                    && last.group == group
                {
                    last.members.push((tab.id, span));
                }
            }
        }
    }
    spans
}

/// Each group in the row, by its identity, from its heading's left edge to its last
/// tab's right one.
fn group_spans(browser: &Browser, row: &[Item], rects: &[NSRect]) -> Vec<(String, (f64, f64))> {
    let mut spans: Vec<(String, (f64, f64))> = Vec::new();
    for (item, rect) in row.iter().zip(rects) {
        let right = rect.origin.x + rect.size.width;
        match item {
            Item::Heading(place) => {
                if let Some(group) = browser.groups().get(*place) {
                    spans.push((group.id.clone(), (rect.origin.x, right)));
                }
            }
            Item::Tab(index) => {
                if let Some(group) = group_of(&browser.tabs()[*index])
                    && let Some((id, span)) = spans.last_mut()
                    && id == group
                {
                    span.1 = right;
                }
            }
        }
    }
    spans
}

/// Under each group's tabs, a line of its colour from its chip to its last tab, where
/// they are drawn this frame (Chrome's group underline).
fn draw_group_lines(
    browser: &Browser,
    row: &[Item],
    layout: &Layout,
    at: &dyn Fn(&Key, NSRect) -> (NSRect, f64),
    dark: bool,
) {
    let mut line: Option<(Option<&str>, f64, f64, bool)> = None;
    let draw = |line: Option<(Option<&str>, f64, f64, bool)>| {
        if let Some((colour, start, end, with_tabs)) = line
            && with_tabs
        {
            palette::group_colour(colour).resolve(dark).setFill();
            let y = f64::midpoint(palette::STRIP, palette::ROW) + 1.5;
            NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(
                NSRect::new(
                    NSPoint::new(start + 4.0, y),
                    NSSize::new((end - start - 8.0).max(0.0), 2.0),
                ),
                1.0,
                1.0,
            )
            .fill();
        }
    };
    for (item, rect) in row.iter().zip(&layout.tabs) {
        let key = key_of(browser, item);
        let (rect, _) = at(&key, *rect);
        let right = rect.origin.x + rect.size.width;
        match item {
            Item::Heading(place) => {
                draw(line.take());
                let colour = browser
                    .groups()
                    .get(*place)
                    .and_then(|g| g.colour.as_deref());
                line = Some((colour, rect.origin.x, right, false));
            }
            Item::Tab(index) => {
                let grouped = group_of(&browser.tabs()[*index]).is_some();
                match line.as_mut() {
                    Some(open) if grouped => {
                        open.2 = open.2.max(right);
                        open.3 = true;
                    }
                    _ => draw(line.take()),
                }
            }
        }
    }
    draw(line);
}

/// One slot of the row where it is drawn this frame.
fn draw_item(browser: &Browser, paint: &Paint, slot: usize, item: &Item, rect: NSRect) {
    match item {
        Item::Heading(place) => {
            let group = &browser.groups()[*place];
            let dropping = paint.drop == Some(*place);
            draw_heading(
                &group.name,
                group.colour.as_deref(),
                rect,
                dropping || paint.spot == Spot::Heading(*place),
                paint.dark,
            );
        }
        Item::Tab(index) => {
            if let Some(tab) = browser.tabs().get(*index) {
                draw_tab(browser, paint, Some(slot), *index, tab, rect, false);
            }
        }
    }
}

/// A group's heading: its name on a chip of its colour, a little deeper under the
/// pointer.
fn draw_heading(name: &str, colour: Option<&str>, rect: NSRect, under: bool, dark: bool) {
    let fill = palette::group_colour(colour).resolve(dark);
    let fill = if under {
        fill
    } else {
        fill.colorWithAlphaComponent(0.88)
    };
    fill.setFill();
    palette::pill_path(rect).fill();
    let text = palette::text_line(rect, 10.0, 10.0);
    palette::draw_text(name, text, &palette::on_group(dark));
}

/// The live tab's pill: Search's wash, lifted a little off the row so the tab you
/// are on reads as the one in front — a soft shadow in a light window, a faint
/// edge in a dark one, where a shadow wouldn't show — and a hairline round it in
/// both, so the pill reads as a plate.
fn live_pill(rect: NSRect, dark: bool) {
    let path = palette::pill_path(rect);
    NSGraphicsContext::saveGraphicsState_class();
    if !dark {
        palette::live_shadow().set();
    }
    palette::WASH.resolve(dark).setFill();
    path.fill();
    NSGraphicsContext::restoreGraphicsState_class();
    if dark {
        NSColor::colorWithWhite_alpha(1.0, 0.07).setStroke();
        path.setLineWidth(1.0);
        path.stroke();
    } else {
        palette::stroke_hairline(&path, dark);
    }
}

/// The mark, shrinking with a tab too narrow for it (as Chrome's favicon goes), so it
/// never spills onto its neighbours.
fn mark_rect(rect: NSRect, reveal: f64) -> NSRect {
    let side = ICON.min((rect.size.width - 4.0).max(0.0));
    let centred = (rect.size.width - side) / 2.0;
    let left = centred + (10.0 - centred) * reveal;
    NSRect::new(
        NSPoint::new(
            rect.origin.x + left,
            rect.origin.y + (rect.size.height - side) / 2.0,
        ),
        NSSize::new(side, side),
    )
}

/// One tab where it is drawn this frame. `slot` is its place in the row (`None` for
/// one that has gone); `gone` draws it as it fades, at rest: no pill, no cross.
#[allow(clippy::too_many_lines)] // one tab, left to right, in one pass
fn draw_tab(
    browser: &Browser,
    paint: &Paint,
    slot: Option<usize>,
    index: usize,
    tab: &Tab,
    rect: NSRect,
    gone: bool,
) {
    let dark = paint.dark;
    let look = paint.look;
    let editing_here = slot.is_some() && paint.editing == slot;
    let live = !gone && Some(tab.id) == paint.active;
    // How strongly the pointer's wash is on it, fading in as the pointer comes and
    // out as it goes, rather than snapping on and off.
    let wash = if gone { 0.0 } else { paint.wash_of(tab.id) };
    // A pressed tab sinks where it stands; its hit rect stays the laid-out
    // one, as SwiftUI's scale leaves the row's geometry alone.
    let rect = &if !gone && paint.giving == Some(index) && !editing_here {
        sunk(rect, paint.give)
    } else {
        rect
    };
    // The live tab's own pill is drawn once for the row (`live_pill`), so it can
    // glide; a tab under the pointer gets its own.
    // A picked tab wears the accent, lightly; one under the pointer its own grey.
    let picked = !gone && browser.is_selected(tab.id);
    if picked {
        let accent = NSColor::controlAccentColor();
        accent
            .colorWithAlphaComponent(if dark { 0.32 } else { 0.18 })
            .setFill();
        let plate = palette::pill_path(*rect);
        plate.fill();
        accent
            .colorWithAlphaComponent(if dark { 0.50 } else { 0.35 })
            .setStroke();
        plate.setLineWidth(1.0);
        plate.stroke();
    } else if wash > 0.0 && !live {
        faded(wash, || {
            palette::HOVER.resolve(dark).setFill();
            let plate = palette::pill_path(*rect);
            plate.fill();
            palette::stroke_hairline(&plate, dark);
        });
    } else if wash > 0.0 && live {
        // Over the live pill, so only a breath of hover lest it cover the live one.
        palette::HOVER
            .resolve(dark)
            .colorWithAlphaComponent(0.5 * wash)
            .setFill();
        palette::pill_path(*rect).fill();
    }
    // How far the tab wears its titled face (title and cross) rather than its mark:
    // 1 or 0 at rest, by `titled`, and in between while it widens past
    // `TAB_TITLED` or narrows below it, the two crossfading instead of swapping.
    let reveal = paint.reveal_of(tab.id, *rect);
    // Search's `ReadingFill`: ink at 5.5% over the live pill, from its
    // left, as far as the page has been read. Not on a tab down to its
    // mark, where thirty points of grey would say nothing.
    if live
        && look.reading
        && let Some(read) = READING.with_borrow(|map| map.get(&tab.id).copied())
        && read > 0.0
    {
        faded(reveal, || reading_fill(*rect, read, dark));
    }
    if editing_here {
        faded(reveal, || {
            draw_close(*rect, paint.spot == Spot::Close(index), dark);
        });
        return;
    }
    let number = if paint.cmd_held && !gone {
        shortcut_number(index, browser.tabs().len())
    } else {
        None
    };
    // "Tabs show": a site icon only when that is the choice; the letter
    // tile stands in wherever Search's `Mark` would show one without an
    // icon (a narrow tab always, a titled one only in icons mode).
    let icon = if look.icons {
        icons::image_for(tab.url())
    } else {
        None
    };
    // Every titled tab wears its cross at rest, so a tab closes under the pointer
    // and not only under ⌘W; one on its way out has none, as it fades at rest.
    let face = |titled: bool| {
        let crossed = titled && !gone;
        if let Some(number) = number.filter(|_| !titled && rect.size.width >= ICON) {
            let digit = number.to_string();
            palette::draw_text(
                &digit,
                centred_word(&digit, *rect),
                &palette::MUTED.resolve(dark),
            );
        }
        if titled {
            let mut right = if crossed { 30.0 } else { 12.0 };
            if number.is_some() {
                right += 18.0;
            }
            // In icons mode a glyph (icon or letter tile) always stands
            // beside the title; in letters mode the title starts at the edge.
            let left = if look.icons { 10.0 + ICON + 6.0 } else { 12.0 };
            let text = palette::text_line(*rect, left, right);
            let ink = if live || picked {
                palette::INK
            } else {
                palette::MUTED
            };
            // The tab you're on says where its page is instead of its title,
            // and the title comes back under the pointer (Search's
            // `TitleAtRest`): the two swap in the same rect. Not with the address
            // bar up: the bar says where, and the tab keeps its title.
            let said = if live && !look.bar {
                at_rest(tab.url(), look.address)
            } else {
                None
            };
            // Under the pointer the title comes back through where the page is, the
            // two crossfading with the wash rather than one snapping to the other.
            match said {
                Some(said) if wash < 0.999 => {
                    faded(1.0 - wash, || draw_rest(&said, text, dark));
                    faded(wash, || {
                        palette::draw_text(&tab.label(), text, &ink.resolve(dark));
                    });
                }
                _ => palette::draw_text(&tab.label(), text, &ink.resolve(dark)),
            }
            if let Some(number) = number {
                let digit = number.to_string();
                let at = if crossed { 30.0 } else { 12.0 };
                palette::draw_text(
                    &digit,
                    palette::text_line(*rect, rect.size.width - at - 15.0, at - 1.0),
                    &palette::MUTED.resolve(dark),
                );
            }
        }
        if crossed {
            draw_close(*rect, paint.spot == Spot::Close(index), dark);
        }
    };
    // The mark is shared by both faces: draw it once, moving between its centred and
    // titled positions, rather than crossfading two copies of it.
    let mark_alpha = if number.is_some() {
        if look.icons { reveal } else { 0.0 }
    } else if look.icons {
        1.0
    } else {
        1.0 - reveal
    };
    faded(mark_alpha, || {
        let square = mark_rect(*rect, reveal);
        if square.size.width < MARK_MIN {
            return;
        }
        if let Some(icon) = &icon {
            // SAFETY: drawing a decoded image into the view's own context, no hints.
            unsafe {
                icon.drawInRect_fromRect_operation_fraction_respectFlipped_hints(
                    square,
                    NSRect::ZERO,
                    NSCompositingOperation::SourceOver,
                    1.0,
                    true,
                    None,
                );
            }
        } else {
            palette::HOVER.resolve(dark).setFill();
            NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(square, 4.0, 4.0).fill();
            let letter = monogram(tab);
            palette::draw_text(
                &letter,
                centred_word(&letter, square),
                &palette::MUTED.resolve(dark),
            );
        }
    });
    if reveal >= 0.999 {
        face(true);
    } else if reveal <= 0.001 {
        face(false);
    } else {
        faded(1.0 - reveal, || face(false));
        faded(reveal, || face(true));
    }
    // The load's progress: along the pill's foot, unless the address bar says it.
    if live
        && !look.bar
        && let Some((done, alpha)) = paint.line
    {
        progress(
            *rect,
            done,
            &palette::INK.resolve(dark).colorWithAlphaComponent(alpha),
        );
    }
}

fn draw_close(rect: NSRect, hovered: bool, dark: bool) {
    let square = close_rect(rect);
    if hovered {
        palette::HAIRLINE.resolve(dark).setFill();
        NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(square, 5.0, 5.0).fill();
    }
    self::cross(square, &palette::MUTED.resolve(dark));
}

/// A short word (a digit, a letter) centred both ways in `rect`.
fn centred_word(word: &str, rect: NSRect) -> NSRect {
    let width = palette::text_width(word);
    palette::text_line(
        rect,
        (rect.size.width - width) / 2.0,
        (rect.size.width - width) / 2.0 - 1.0,
    )
}

/// A tab's rect sunk under a press: scaled about its centre (Search's `Give`,
/// 0.97) and a point down, so it reads as sinking rather than shrinking in place.
fn sunk(rect: NSRect, scale: f64) -> NSRect {
    if scale >= 0.999 {
        return rect;
    }
    let (w, h) = (rect.size.width * scale, rect.size.height * scale);
    NSRect::new(
        NSPoint::new(
            rect.origin.x + (rect.size.width - w) / 2.0,
            rect.origin.y + (rect.size.height - h) / 2.0 + (1.0 - scale) * 30.0,
        ),
        NSSize::new(w, h),
    )
}

/// The grey that fills the live tab from the left as its page is read: ink at
/// Search's 5.5% over the pill, clipped to the pill so its ends stay round.
fn reading_fill(rect: NSRect, read: f64, dark: bool) {
    let tone = if dark { palette::INK.1 } else { palette::INK.0 };
    // The context is saved and restored around the clip, balanced on this call,
    // so the pill's clip never leaks into what is drawn after the fill.
    NSGraphicsContext::saveGraphicsState_class();
    palette::pill_path(rect).addClip();
    NSColor::colorWithWhite_alpha(tone, 0.055).setFill();
    NSBezierPath::fillRect(NSRect::new(
        rect.origin,
        NSSize::new(rect.size.width * read, rect.size.height),
    ));
    NSGraphicsContext::restoreGraphicsState_class();
}

/// Which ⌘ number picks a tab, as Tap's own `Browser::select_number` counts them:
/// 1–8 by place among all the tabs, 9 always the last. A tab past the eighth that
/// isn't the last has none.
fn shortcut_number(index: usize, count: usize) -> Option<usize> {
    if count == 0 || index >= count {
        return None;
    }
    if index < 8 {
        Some(index + 1)
    } else if index == count - 1 {
        Some(9)
    } else {
        None
    }
}

/// The letter a tab stands for (Search's `Tab.monogram`): its site's first letter
/// once "www." is off, a file's name's, or what it says until it has a site.
fn monogram(tab: &Tab) -> String {
    if let Some(url) = Url::parse(tab.url())
        && let Some(host) = url.host()
    {
        let bare = host.strip_prefix("www.").unwrap_or(&host);
        let found = bare.chars().find(|c| c.is_alphanumeric());
        if let Some(first) = found {
            return first.to_uppercase().collect();
        }
    }
    if let Some(url) = Url::parse(tab.url()).filter(Url::is_file) {
        let name = url
            .path()
            .rsplit('/')
            .find(|part| !part.is_empty())
            .unwrap_or("")
            .to_owned();
        return letter(&name);
    }
    letter(&tab.label())
}

/// Where the page on the tab you're on comes from, said at rest (Search's
/// `AtRest`): its registrable domain, "Not secure" before a plain-http one. Only
/// that much is drawn across the top, as Search's compact line does; the
/// subdomain gives way entirely.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Rest {
    not_secure: bool,
    /// The registrable domain (or a file's name), with a non-standard port after it.
    name: String,
    /// Worth saying even with the setting off: plain http, or a name kept in
    /// punycode because it could pass for a Latin one.
    warns: bool,
}

/// The suffixes under which a registrable name takes three labels, the common
/// ones from the public suffix list Search asks the system for. Tap has no list
/// of its own in the core yet, so this stands in and errs toward saying less:
/// a name it doesn't know is cut to its last two labels.
const TWO_LEVEL: [&str; 20] = [
    "ac.uk", "co.jp", "co.kr", "co.nz", "co.uk", "co.in", "com.au", "com.br", "com.cn", "com.hk",
    "com.mx", "com.sg", "com.tw", "gov.uk", "ne.jp", "net.au", "net.cn", "org.au", "org.cn",
    "org.uk",
];

/// A name's registrable part: the last two labels, or three under a two-level
/// suffix; the whole of an address, or of a name too short to cut.
fn registrable(host: &str) -> String {
    if is_address(host) {
        return if host.contains(':') {
            format!("[{host}]")
        } else {
            host.to_owned()
        };
    }
    let labels: Vec<&str> = host.split('.').collect();
    let keep = if labels.len() >= 3
        && TWO_LEVEL.contains(&labels[labels.len() - 2..].join(".").as_str())
    {
        3
    } else {
        2
    };
    labels[labels.len().saturating_sub(keep)..].join(".")
}

fn percent_decoded(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while at < bytes.len() {
        if bytes[at] == b'%'
            && let (Some(high), Some(low)) = (
                bytes.get(at + 1).and_then(|b| char::from(*b).to_digit(16)),
                bytes.get(at + 2).and_then(|b| char::from(*b).to_digit(16)),
            )
        {
            // Two hex digits always make a byte.
            out.push(u8::try_from(high * 16 + low).unwrap_or(b'%'));
            at += 3;
        } else {
            out.push(bytes[at]);
            at += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// What the tab you're on says at rest: everything with the setting on, only a
/// warning with it off (Search's `AtRest.said`). A name in another alphabet is
/// never decoded here: `Url::host` hands it over in punycode, and without
/// Search's script-safety check beside the decoder, showing it as it really is
/// (xn--…) is the safe side to err on — a look-alike can never pass for Latin.
fn at_rest(address: &str, always: bool) -> Option<Rest> {
    if address.is_empty() {
        return None;
    }
    let url = Url::parse(address)?;
    let scheme = url.scheme()?.to_lowercase();
    let rest = match scheme.as_str() {
        "http" | "https" => {
            let raw = url.host().filter(|h| !h.is_empty())?;
            let ascii = raw.to_lowercase().trim_matches('.').to_owned();
            let bare =
                if !is_address(&ascii) && ascii.starts_with("www.") && ascii.split('.').count() > 2
                {
                    ascii[4..].to_owned()
                } else {
                    ascii.clone()
                };
            let name = registrable(&bare);
            let standard: i64 = if scheme == "https" { 443 } else { 80 };
            let tail = Parts::of(address)
                .and_then(|parts| parts.port())
                .filter(|port| *port != standard)
                .map_or_else(String::new, |port| format!(":{port}"));
            let not_secure = scheme == "http" && !is_loopback(&ascii);
            Rest {
                // As Search's: any label kept in punycode, the subdomain's too.
                warns: not_secure || bare.split('.').any(|label| label.starts_with("xn--")),
                not_secure,
                name: format!("{name}{tail}"),
            }
        }
        "file" => {
            let name = url
                .path()
                .rsplit('/')
                .find(|part| !part.is_empty())
                .map(percent_decoded)
                .filter(|name| !name.is_empty())
                .unwrap_or_else(|| "File".to_owned());
            Rest {
                not_secure: false,
                name,
                warns: false,
            }
        }
        // Tap's own pages and `about:` keep their titles, as a new tab does.
        "about" | "tap" | "" => return None,
        other if other.contains("extension") => Rest {
            not_secure: false,
            name: "Extension page".to_owned(),
            warns: false,
        },
        _ => Rest {
            not_secure: false,
            name: "Not a website".to_owned(),
            warns: false,
        },
    };
    if always || rest.warns {
        Some(rest)
    } else {
        None
    }
}

/// The rest, drawn in its place: "Not secure" dim before the name, the name in ink.
fn draw_rest(said: &Rest, text: NSRect, dark: bool) {
    if !said.not_secure {
        palette::draw_text(&said.name, text, &palette::INK.resolve(dark));
        return;
    }
    let lead = "Not secure — ";
    let lead_width = palette::text_width(lead);
    palette::draw_text(lead, text, &palette::MUTED.resolve(dark));
    palette::draw_text(
        &said.name,
        NSRect::new(
            NSPoint::new(text.origin.x + lead_width, text.origin.y),
            NSSize::new((text.size.width - lead_width).max(0.0), text.size.height),
        ),
        &palette::INK.resolve(dark),
    );
}

/// The first letter of what a tab says, upper case; a dot for nothing.
fn letter(label: &str) -> String {
    label
        .chars()
        .find(|c| c.is_alphanumeric())
        .map_or_else(|| "•".to_owned(), |c| c.to_uppercase().collect())
}

fn cross(square: NSRect, color: &NSColor) {
    let inset = 5.5;
    let path = NSBezierPath::bezierPath();
    let (x0, y0) = (square.origin.x + inset, square.origin.y + inset);
    let (x1, y1) = (
        square.origin.x + square.size.width - inset,
        square.origin.y + square.size.height - inset,
    );
    path.moveToPoint(NSPoint::new(x0, y0));
    path.lineToPoint(NSPoint::new(x1, y1));
    path.moveToPoint(NSPoint::new(x1, y0));
    path.lineToPoint(NSPoint::new(x0, y1));
    path.setLineWidth(1.4);
    color.setStroke();
    path.stroke();
}

fn plus(rect: NSRect, color: &NSColor) {
    let (cx, cy) = (
        rect.origin.x + rect.size.width / 2.0,
        rect.origin.y + rect.size.height / 2.0,
    );
    let arm = 5.5;
    let path = NSBezierPath::bezierPath();
    path.moveToPoint(NSPoint::new(cx - arm, cy));
    path.lineToPoint(NSPoint::new(cx + arm, cy));
    path.moveToPoint(NSPoint::new(cx, cy - arm));
    path.lineToPoint(NSPoint::new(cx, cy + arm));
    path.setLineWidth(1.5);
    color.setStroke();
    path.stroke();
}

/// How far the live tab's page has come, as a thin line along the pill's foot. It
/// grows smoothly out of nothing (`motion::Loading`), so it needs no stub to start.
fn progress(rect: NSRect, done: f64, color: &NSColor) {
    let width = (rect.size.width - 2.0 * palette::RADIUS) * done.clamp(0.0, 1.0);
    color.setFill();
    NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(
        NSRect::new(
            NSPoint::new(
                rect.origin.x + palette::RADIUS,
                rect.origin.y + rect.size.height - 2.5,
            ),
            NSSize::new(width, 2.0),
        ),
        1.0,
        1.0,
    )
    .fill();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tabs(count: usize) -> Vec<Slot> {
        vec![Slot::Tab; count]
    }

    static HASHES: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

    #[derive(Clone, Copy, Debug, Eq, PartialEq)]
    struct Probe(usize);

    impl Hash for Probe {
        fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
            HASHES.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            self.0.hash(state);
        }
    }

    #[test]
    fn carried_membership_is_indexed_once_then_queried_once_per_slot() {
        let ids: Vec<Probe> = (0..256).map(Probe).collect();
        HASHES.store(0, std::sync::atomic::Ordering::Relaxed);
        let carried = id_set(&ids);
        assert_eq!(
            HASHES.load(std::sync::atomic::Ordering::Relaxed),
            ids.len(),
            "one hash per id to build the pass's index"
        );
        HASHES.store(0, std::sync::atomic::Ordering::Relaxed);
        assert!(ids.iter().all(|id| carried.contains(id)));
        assert_eq!(
            HASHES.load(std::sync::atomic::Ordering::Relaxed),
            ids.len(),
            "one hash per row slot, not a scan of the carried run"
        );
    }

    #[test]
    fn tabs_keep_their_width_until_the_row_is_full_then_give_way() {
        let wide = layout(1600.0, &tabs(3), None, palette::HELM, None);
        assert!(
            wide.tabs
                .iter()
                .all(|r| (r.size.width - palette::TAB_WIDTH).abs() < f64::EPSILON)
        );
        assert!((wide.tabs[0].origin.x - palette::LIGHTS).abs() < f64::EPSILON);

        let crowded = layout(900.0, &tabs(30), None, palette::HELM, None);
        assert!(crowded.tabs[0].size.width < palette::TAB_WIDTH);
    }

    #[test]
    fn the_live_tab_keeps_its_cross_in_a_crowded_row() {
        let row = layout(900.0, &tabs(12), None, palette::HELM, Some(5));
        assert!(titled(row.tabs[5]));
        assert!(row.tabs[0].size.width < palette::TAB_TITLED);
        assert!(row.tabs.last().unwrap().origin.x + row.tabs.last().unwrap().size.width <= row.end);
        let cross = close_rect(row.tabs[5]);
        assert_eq!(slot_at(&row, cross.origin, palette::STRIP), Some(5));

        let overflow = layout(900.0, &tabs(30), None, palette::HELM, Some(20));
        let live = overflow.tabs[20];
        assert!(titled(live));
        assert!(live.origin.x >= palette::LIGHTS);
        assert!(live.origin.x + live.size.width <= overflow.end);
        assert_eq!(
            slot_at(&overflow, close_rect(live).origin, palette::STRIP),
            Some(20)
        );
        assert_eq!(
            slot_at(
                &overflow,
                NSPoint::new(palette::LIGHTS - 1.0, 20.0),
                palette::STRIP
            ),
            None
        );

        let editing = layout(900.0, &tabs(30), Some(20), palette::HELM, Some(20));
        assert!(editing.tabs[20].origin.x >= palette::LIGHTS);
        assert!(editing.tabs[20].origin.x + editing.tabs[20].size.width <= editing.end);
        let field = palette::field_frame(palette::text_line(editing.tabs[20], 12.0, 30.0));
        let cross = close_rect(editing.tabs[20]);
        assert!(field.origin.x + field.size.width <= cross.origin.x);
        assert_eq!(slot_at(&editing, cross.origin, palette::STRIP), Some(20));
    }

    #[test]
    fn a_switch_in_a_crowded_row_glides_the_cross_open() {
        let keys: Vec<Key> = (0..12).map(|i| Key::Tab(TabId(i))).collect();
        let aims = |row: &Layout| -> Vec<Aim<Key>> {
            keys.iter()
                .zip(&row.tabs)
                .map(|(key, rect)| Aim {
                    key: key.clone(),
                    x: rect.origin.x,
                    width: rect.size.width,
                    from: None,
                })
                .collect()
        };
        let before = layout(900.0, &tabs(12), None, palette::HELM, Some(5));
        let after = layout(900.0, &tabs(12), None, palette::HELM, Some(6));
        let narrow = before.tabs[6].size.width;
        assert!(narrow < palette::TAB_TITLED && titled(after.tabs[6]));

        let mut flock = Flock::default();
        settle_row(
            &mut flock,
            &aims(&before),
            false,
            false,
            false,
            Curve::SETTLE,
            |_| None,
        );
        settle_row(
            &mut flock,
            &aims(&after),
            false,
            true,
            false,
            Curve::SETTLE,
            |_| None,
        );
        flock.step(1.0 / 60.0);
        let growing = drawn_rect(&flock, &keys[6], after.tabs[6]).size.width;
        let giving = drawn_rect(&flock, &keys[5], after.tabs[5]).size.width;
        assert!(
            growing > narrow && growing < palette::TAB_TITLED,
            "on its way open: {growing}"
        );
        assert!(
            giving > after.tabs[5].size.width && giving < palette::TAB_TITLED,
            "on its way back: {giving}"
        );
        // The cross shows only once there is room for it, where a click closes.
        assert!(!titled(drawn_rect(&flock, &keys[6], after.tabs[6])));

        for _ in 0..90 {
            flock.step(1.0 / 60.0);
        }
        let open = drawn_rect(&flock, &keys[6], after.tabs[6]);
        assert!((open.size.width - after.tabs[6].size.width).abs() < f64::EPSILON);
        assert!(titled(open));
    }

    #[test]
    fn the_mark_moves_between_its_narrow_and_titled_positions() {
        let rect = NSRect::new(NSPoint::new(40.0, 4.0), NSSize::new(150.0, 28.0));
        assert_eq!(mark_rect(rect, 0.0).origin.x, 107.0);
        assert_eq!(mark_rect(rect, 0.5).origin.x, 78.5);
        assert_eq!(mark_rect(rect, 1.0).origin.x, 50.0);
        assert_eq!(mark_rect(rect, 0.0).size, NSSize::new(ICON, ICON));
    }

    #[test]
    fn a_switch_fades_the_title_and_cross_in_and_out_with_the_width() {
        let keys: Vec<Key> = (0..12).map(|i| Key::Tab(TabId(i))).collect();
        let aims = |row: &Layout| -> Vec<Aim<Key>> {
            keys.iter()
                .zip(&row.tabs)
                .map(|(key, rect)| Aim {
                    key: key.clone(),
                    x: rect.origin.x,
                    width: rect.size.width,
                    from: None,
                })
                .collect()
        };
        let before = layout(900.0, &tabs(12), None, palette::HELM, Some(5));
        let after = layout(900.0, &tabs(12), None, palette::HELM, Some(6));
        let field = layout(900.0, &tabs(12), Some(5), palette::HELM, Some(5));
        let mut reveal = Reveal::default();
        // First seen: each wears the face its width gives it, with no fade.
        assert!(!reveal_row(&mut reveal, &aims(&before), false, Curve::FADE));
        assert_eq!(reveal.value(&TabId(5)), Some(1.0));
        assert_eq!(reveal.value(&TabId(6)), Some(0.0));
        // The switch: the tab taken fades its title and cross in, the one left out.
        assert!(reveal_row(&mut reveal, &aims(&after), false, Curve::FADE));
        reveal.step(1.0 / 60.0);
        let coming = reveal.value(&TabId(6)).unwrap();
        let going = reveal.value(&TabId(5)).unwrap();
        assert!(coming > 0.0 && coming < 1.0, "fading in: {coming}");
        assert!(going > 0.0 && going < 1.0, "fading out: {going}");
        assert_eq!(reveal.value(&TabId(0)), Some(0.0), "the rest keep theirs");
        // The field opening on the one left: every face there at once.
        assert!(!reveal_row(&mut reveal, &aims(&field), true, Curve::FADE));
        assert_eq!(reveal.value(&TabId(5)), Some(1.0));
        assert_eq!(reveal.value(&TabId(6)), Some(0.0));
    }

    #[test]
    fn the_field_opening_mid_glide_finds_the_row_in_place() {
        let keys: Vec<Key> = (0..12).map(|i| Key::Tab(TabId(i))).collect();
        let aims = |row: &Layout| -> Vec<Aim<Key>> {
            keys.iter()
                .zip(&row.tabs)
                .map(|(key, rect)| Aim {
                    key: key.clone(),
                    x: rect.origin.x,
                    width: rect.size.width,
                    from: None,
                })
                .collect()
        };
        let before = layout(900.0, &tabs(12), None, palette::HELM, Some(5));
        let after = layout(900.0, &tabs(12), None, palette::HELM, Some(6));
        let field = layout(900.0, &tabs(12), Some(6), palette::HELM, Some(6));
        let mut flock = Flock::default();
        let mut settle = |row: &Layout, switched: bool, opened: bool| {
            settle_row(
                &mut flock,
                &aims(row),
                false,
                switched,
                opened,
                Curve::SETTLE,
                |_| None,
            );
        };
        settle(&before, false, false);
        settle(&after, true, false);
        settle(&field, false, true);
        // The field is framed on the layout, so the tab and its neighbour are there.
        for index in [6, 7] {
            let drawn = drawn_rect(&flock, &keys[index], field.tabs[index]);
            assert!((drawn.origin.x - field.tabs[index].origin.x).abs() < f64::EPSILON);
            assert!((drawn.size.width - field.tabs[index].size.width).abs() < f64::EPSILON);
        }
    }

    #[test]
    fn a_second_switch_starts_from_the_rect_visible_mid_glide() {
        let rect = |x, width| NSRect::new(NSPoint::new(x, 11.0), NSSize::new(width, palette::ROW));
        let a = rect(0.0, 100.0);
        let b = rect(200.0, 140.0);
        let c = rect(400.0, 180.0);
        let mut live: Live = (Some(a), Some(TabId(2)), Glide::default());
        live.2.restart(Curve::GLIDE);
        for _ in 0..4 {
            live.2.step(1.0 / 60.0);
        }
        let visible = glide_pill(live.0, b, live.2.progress());
        assert!(visible.origin.x > a.origin.x && visible.origin.x < b.origin.x);
        assert!(visible.size.width > a.size.width && visible.size.width < b.size.width);

        assert!(retarget_live(
            &mut live,
            Some(TabId(3)),
            Some(visible),
            Curve::GLIDE
        ));
        assert_eq!(
            glide_pill(live.0, c, live.2.progress()),
            visible,
            "A→B→C starts at the interpolated A→B rectangle, with no jump to B"
        );
        live.2.step(1.0 / 60.0);
        let onward = glide_pill(live.0, c, live.2.progress());
        assert!(onward.origin.x > visible.origin.x);
    }

    #[test]
    fn the_live_tab_widens_into_the_field() {
        let row = layout(1600.0, &tabs(3), Some(1), palette::HELM, None);
        assert!((row.tabs[1].size.width - palette::FIELD).abs() < f64::EPSILON);
        assert!(row.tabs[2].origin.x > row.tabs[1].origin.x + palette::FIELD);
    }

    #[test]
    fn the_plus_stays_before_the_doors_however_many_tabs_there_are() {
        // Few tabs: the plus sits after the last one, as before.
        let few = layout(1600.0, &tabs(3), None, palette::HELM, None);
        let after_last = few.tabs[2].origin.x + few.tabs[2].size.width + palette::TAB_GAP + 2.0;
        assert!((few.plus.origin.x - after_last).abs() < f64::EPSILON);
        assert!((few.end - (1600.0 - palette::HELM)).abs() < f64::EPSILON);

        // A crowded row narrows its tabs: the plus stays before the helm.
        let crowded = layout(900.0, &tabs(30), None, palette::HELM, None);
        let doors = 900.0 - palette::HELM;
        assert!(crowded.plus.origin.x + palette::PLUS <= doors - 4.0 + f64::EPSILON);

        // With the downloads door shown, the reserve grows by its width and
        // the plus keeps the same distance from it.
        let trailing = palette::HELM + palette::DOOR + 4.0;
        let fetching = layout(900.0, &tabs(30), None, trailing, None);
        assert!(fetching.plus.origin.x + palette::PLUS <= 900.0 - trailing - 4.0 + f64::EPSILON);
    }

    #[test]
    fn however_many_tabs_the_row_narrows_to_fit_and_never_scrolls() {
        for (width, count) in [(900.0, 30), (900.0, 100), (1200.0, 60), (700.0, 150)] {
            let row = layout(width, &tabs(count), None, palette::HELM, Some(count / 2));
            let last = row.tabs.last().unwrap();
            assert!(last.origin.x + last.size.width <= row.end + f64::EPSILON);
            assert!((row.tabs[0].origin.x - palette::LIGHTS).abs() < f64::EPSILON);
            assert!(row.tabs.iter().all(|r| r.size.width > 0.0));
            assert!(titled(row.tabs[count / 2]), "the live tab keeps its cross");
            assert_eq!(
                slot_at(
                    &row,
                    NSPoint::new(last.origin.x + last.size.width / 2.0, 20.0),
                    palette::STRIP
                ),
                Some(count - 1)
            );
        }
    }

    #[test]
    fn every_slot_and_the_plus_stay_inside_the_room_even_when_it_runs_out() {
        let cases = [
            (80.0, 1),
            (120.0, 30),
            (190.0, 1),
            (220.0, 1_000),
            (700.0, 1_000),
        ];
        for (width, count) in cases {
            for editing in [None, Some(count / 2)] {
                let mut slots = tabs(count);
                if count > 2 {
                    slots[0] = Slot::Heading(180.0);
                    slots[1] = Slot::Heading(150.0);
                }
                let row = layout(width, &slots, editing, palette::HELM, Some(count / 2));
                let boundary = (width - palette::HELM).max(0.0);
                assert!((row.end - boundary).abs() < f64::EPSILON);
                for rect in row.tabs.iter().chain([&row.plus]) {
                    assert!(rect.origin.x.is_finite() && rect.size.width.is_finite());
                    assert!(rect.origin.x >= -f64::EPSILON, "left outside: {rect:?}");
                    assert!(rect.size.width >= 0.0, "negative width: {rect:?}");
                    assert!(
                        rect.origin.x + rect.size.width <= row.end + f64::EPSILON,
                        "inside trailing doors at width {width}, count {count}: {rect:?}, end {}",
                        row.end
                    );
                }
                for pair in row.tabs.windows(2) {
                    assert!(
                        pair[1].origin.x + f64::EPSILON >= pair[0].origin.x + pair[0].size.width,
                        "slots overlap at width {width}, count {count}"
                    );
                }
            }
        }
    }

    #[test]
    fn wide_headings_give_way_to_the_live_tab_and_the_field_in_a_narrow_window() {
        let row = [Slot::Heading(180.0), Slot::Heading(150.0), Slot::Tab];
        // 560pt: 328 of room, and the two headings alone want 330.
        let live = layout(560.0, &row, None, palette::HELM, Some(2));
        let tab = live.tabs[2];
        assert!(
            titled(tab),
            "the live tab keeps its title and cross: {}",
            tab.size.width
        );
        assert!((tab.size.width - palette::TAB_TITLED).abs() < 1e-9);
        assert!(tab.origin.x >= palette::LIGHTS);
        assert!(tab.origin.x + tab.size.width <= live.end);
        assert!(
            live.tabs[0].size.width > 0.0 && live.tabs[0].size.width < 180.0,
            "headings scaled, not gone: {:?}",
            live.tabs[0]
        );
        assert!(live.tabs[1].size.width > 0.0 && live.tabs[1].size.width < 150.0);
        // In proportion, as one row of headings.
        assert!((live.tabs[0].size.width / live.tabs[1].size.width - 180.0 / 150.0).abs() < 1e-9);
        // A press on it takes the tab, and on its cross the cross.
        assert_eq!(
            slot_at(
                &live,
                NSPoint::new(tab.origin.x + 4.0, 20.0),
                palette::STRIP
            ),
            Some(2)
        );
        assert_eq!(
            slot_at(&live, close_rect(tab).origin, palette::STRIP),
            Some(2)
        );
        // No live tab: nothing is kept for one, the headings take the room.
        let none = layout(560.0, &row, None, palette::HELM, None);
        assert_eq!(none.tabs[2].size.width, 0.0);
        // Room to spare: the headings stay as wide as their names.
        let wide = layout(900.0, &row, None, palette::HELM, Some(2));
        assert!(
            (wide.tabs[0].size.width - 180.0).abs() < 1e-9
                && (wide.tabs[1].size.width - 150.0).abs() < 1e-9
        );
        assert!(wide.tabs[2].size.width > palette::TAB_TITLED);

        // Editing: the field has room to type in, the headings stay.
        let editing = layout(560.0, &row, Some(2), palette::HELM, Some(2));
        let field_tab = editing.tabs[2];
        assert!(field_tab.origin.x >= palette::LIGHTS);
        assert!(field_tab.origin.x + field_tab.size.width <= editing.end);
        assert!(
            editing.tabs[0].size.width > 0.0 && editing.tabs[1].size.width > 0.0,
            "headings scaled, not gone"
        );
        let field = palette::field_frame(palette::text_line(field_tab, 12.0, 30.0));
        assert!(field.size.width >= 100.0, "a usable field: {field:?}");
        assert!(field.origin.x >= palette::LIGHTS);
        assert!(field.origin.x + field.size.width <= editing.end);
    }

    #[test]
    fn a_squeezed_tabs_mark_shrinks_inside_it() {
        let wide = NSRect::new(NSPoint::new(10.0, 0.0), NSSize::new(36.0, 30.0));
        assert!((mark_rect(wide, 0.0).size.width - ICON).abs() < f64::EPSILON);
        let thin = NSRect::new(NSPoint::new(10.0, 0.0), NSSize::new(8.0, 30.0));
        let mark = mark_rect(thin, 0.0);
        assert!(mark.origin.x >= thin.origin.x);
        assert!(mark.origin.x + mark.size.width <= thin.origin.x + thin.size.width);
    }

    #[test]
    fn a_press_takes_a_shown_slot_by_its_column_and_never_one_past_the_end() {
        let few = layout(1600.0, &tabs(3), None, palette::HELM, None);
        let middle = |r: NSRect| r.origin.x + r.size.width / 2.0;
        // Above and below the pill, and in the gap after it: still the tab.
        for y in [1.0, palette::STRIP - 1.0] {
            assert_eq!(
                slot_at(&few, NSPoint::new(middle(few.tabs[1]), y), palette::STRIP),
                Some(1)
            );
        }
        let gap = few.tabs[0].origin.x + few.tabs[0].size.width + 1.0;
        assert_eq!(
            slot_at(&few, NSPoint::new(gap, 1.0), palette::STRIP),
            Some(0)
        );

        // Past the row's end is title bar at any height, not a tab.
        let past = few.end + 2.0;
        for y in [3.0, palette::STRIP / 2.0, palette::STRIP - 3.0] {
            assert_eq!(slot_at(&few, NSPoint::new(past, y), palette::STRIP), None);
        }
    }

    #[test]
    fn a_moving_tab_is_hit_where_it_is_drawn_not_where_it_will_land() {
        let key = Key::Tab(TabId(1));
        let mut flock = Flock::default();
        let aim = |x| Aim {
            key: key.clone(),
            x,
            width: 100.0,
            from: None,
        };
        flock.aim(&[aim(100.0)], false, Curve::SETTLE, |_| None);
        flock.aim(&[aim(300.0)], true, Curve::SETTLE, |_| None);
        let target = NSRect::new(NSPoint::new(300.0, 11.0), NSSize::new(100.0, 30.0));
        let row = Layout {
            tabs: vec![drawn_rect(&flock, &key, target)],
            plus: NSRect::ZERO,
            end: 500.0,
        };
        assert_eq!(
            slot_at(&row, NSPoint::new(150.0, 1.0), palette::STRIP),
            Some(0)
        );
        assert_eq!(
            slot_at(&row, NSPoint::new(350.0, 1.0), palette::STRIP),
            None
        );
    }

    #[test]
    fn tabs_join_a_group_only_when_let_go_over_the_row() {
        // Group A's heading 100–150, one tab 152–252.
        let spans = [GroupSpans {
            group: "A",
            collapsed: false,
            heading: (100.0, 150.0),
            members: vec![(TabId(1), (152.0, 252.0))],
        }];
        let row = layout(900.0, &tabs(3), None, palette::HELM, None);
        let at = |x, y| drop_at(NSPoint::new(x, y), palette::STRIP, &row, &spans, &[]);
        for y in [0.0, palette::STRIP / 2.0, palette::STRIP - 1.0] {
            assert_eq!(at(180.0, y).map(|d| d.group), Some("A".to_owned()));
        }
        // Carried off the row, over the page or above the window: no group.
        assert_eq!(at(180.0, palette::STRIP + 40.0), None);
        assert_eq!(at(180.0, -5.0), None);
        assert_eq!(at(400.0, palette::STRIP / 2.0), None, "past every group");
    }

    #[test]
    fn a_carried_slot_passes_a_neighbour_at_its_middle_and_comes_back_the_same_way() {
        // Three tabs of 100 with gaps of 2; the first carried right.
        let spans = [(0.0, 100.0), (102.0, 202.0), (204.0, 304.0)];
        assert_eq!(
            place_among(&spans, 0, 40.0, 140.0),
            0,
            "not yet past the middle"
        );
        assert_eq!(
            place_among(&spans, 0, 60.0, 160.0),
            1,
            "past the second's middle"
        );
        assert_eq!(place_among(&spans, 0, 170.0, 270.0), 2, "and the third's");
        // Now second, it comes back once its left edge is back over the first's middle.
        assert_eq!(place_among(&spans, 1, 60.0, 160.0), 1);
        assert_eq!(place_among(&spans, 1, 40.0, 140.0), 0);
        // Groups are not all one width: a wide one passes a narrow one by its middle.
        let groups = [(0.0, 300.0), (310.0, 400.0)];
        assert_eq!(place_among(&groups, 0, 50.0, 350.0), 0);
        assert_eq!(place_among(&groups, 0, 60.0, 360.0), 1);
    }

    #[test]
    fn shortcut_numbers_follow_the_tabs_own_counting() {
        assert_eq!(shortcut_number(0, 3), Some(1));
        assert_eq!(shortcut_number(2, 3), Some(3));
        assert_eq!(shortcut_number(7, 20), Some(8));
        assert_eq!(shortcut_number(8, 20), None, "past the eighth and not last");
        assert_eq!(shortcut_number(19, 20), Some(9), "the last is always 9");
        assert_eq!(shortcut_number(8, 9), Some(9));
        assert_eq!(shortcut_number(0, 0), None);
    }

    #[test]
    fn every_titled_tab_wears_a_cross_where_a_click_closes_it() {
        let wide = NSRect::new(
            NSPoint::new(40.0, 5.0),
            NSSize::new(palette::TAB_WIDTH, palette::ROW),
        );
        assert!(titled(wide), "a tab of the ordinary width says its title");
        // The cross sits inside the tab, at its right end, clear of the 30 points
        // the title keeps for it — drawn and hit-tested by the one rule.
        let cross = close_rect(wide);
        assert!(contains(wide, cross.origin));
        assert!(contains(
            wide,
            NSPoint::new(
                cross.origin.x + cross.size.width - 1.0,
                cross.origin.y + cross.size.height - 1.0,
            )
        ));
        assert!(cross.origin.x >= wide.origin.x + wide.size.width - 30.0);
        // A tab down to its narrowest has room for neither, and wears neither.
        let narrow = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(36.0, palette::ROW));
        assert!(!titled(narrow));
    }

    #[test]
    fn a_pressed_tab_sinks_a_little_and_comes_back() {
        let rect = NSRect::new(NSPoint::new(100.0, 10.0), NSSize::new(186.0, 30.0));
        assert_eq!(sunk(rect, 1.0), rect);
        let down = sunk(rect, 0.97);
        assert!(down.size.width < rect.size.width && down.size.height < rect.size.height);
        assert!(
            down.origin.y > rect.origin.y,
            "and a point down, not just smaller"
        );
        assert!(
            (down.origin.x + down.size.width / 2.0 - 193.0).abs() < 0.01,
            "about its centre"
        );
    }

    #[test]
    fn chrome_redraws_only_on_modifier_or_settings_edges() {
        let plain = Look {
            icons: true,
            reading: false,
            give: true,
            shortcuts: true,
            address: false,
            bar: false,
            light: false,
        };
        let last = Cell::new(None);
        let held = Cell::new(false);
        assert!(sync_chrome(&last, &held, plain, false), "first state");
        assert!(!sync_chrome(&last, &held, plain, false), "idle: no draw");
        assert!(sync_chrome(&last, &held, plain, true), "⌘ down");
        assert!(held.get());
        assert!(
            !sync_chrome(&last, &held, plain, true),
            "held: no polling draw"
        );
        assert!(
            sync_chrome(&last, &held, plain, false),
            "⌘ up or app hidden"
        );
        assert!(!held.get());
        let without_shortcuts = Look {
            shortcuts: false,
            ..plain
        };
        assert!(sync_chrome(&last, &held, without_shortcuts, true));
        assert!(!held.get(), "turning shortcuts off clears a held ⌘ face");
        assert!(!sync_chrome(&last, &held, without_shortcuts, true));
    }

    #[test]
    fn the_rest_says_where_a_page_is_and_warns_when_it_must() {
        let rest = at_rest("https://gist.github.com/tim", true).expect("a page");
        assert_eq!(
            rest.name, "github.com",
            "the registrable part, subdomain gone"
        );
        assert!(!rest.not_secure && !rest.warns);
        assert_eq!(
            at_rest("https://www.bbc.co.uk/news", true).unwrap().name,
            "bbc.co.uk"
        );
        assert_eq!(
            at_rest("https://example.com:8443/", true).unwrap().name,
            "example.com:8443"
        );
        // With the setting off, an ordinary page says nothing and a plain-http one warns.
        assert_eq!(at_rest("https://example.com/", false), None);
        let plain = at_rest("http://example.com/", false).expect("warns even off");
        assert!(plain.not_secure && plain.warns);
        // This Mac over plain http is the rule rather than a risk.
        assert_eq!(at_rest("http://localhost:3000/", false), None);
        assert_eq!(
            at_rest("http://127.0.0.1:8080/", true).unwrap().name,
            "127.0.0.1:8080"
        );
        // A punycode name is shown as it really is, and counts as a warning.
        let puny = at_rest("https://xn--80ak6aa92e.com/", false).expect("warns even off");
        assert!(puny.warns && puny.name.contains("xn--"));
        assert_eq!(
            at_rest("file:///tmp/My%20Report.pdf", true).unwrap().name,
            "My Report.pdf"
        );
        assert_eq!(at_rest("", true), None);
    }

    #[test]
    fn registrable_names_take_three_labels_under_a_two_level_suffix() {
        assert_eq!(registrable("www.example.co.uk"), "example.co.uk");
        assert_eq!(registrable("a.b.example.com"), "example.com");
        assert_eq!(registrable("example.com"), "example.com");
        assert_eq!(registrable("127.0.0.1"), "127.0.0.1");
        assert_eq!(registrable("::1"), "[::1]");
    }

    #[test]
    fn a_heading_keeps_its_width_and_the_tabs_share_the_rest() {
        let row = layout(
            900.0,
            &[
                Slot::Heading(70.0),
                Slot::Tab,
                Slot::Tab,
                Slot::Heading(50.0),
                Slot::Tab,
            ],
            None,
            palette::HELM,
            None,
        );
        assert!((row.tabs[0].size.width - 70.0).abs() < f64::EPSILON);
        assert!((row.tabs[3].size.width - 50.0).abs() < f64::EPSILON);
        assert!(row.tabs[1].size.width > 36.0);
        assert!(row.tabs[4].origin.x > row.tabs[3].origin.x + 50.0);
    }
}
