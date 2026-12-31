//! The address bar under the tabs (docs/PLAN.md "0.1.6"; Tap's own, Search has none:
//! its live tab says where the page is, `AtRest.swift`). It follows the tab in front:
//! back, forward and reload on its left (the window puts the helm here while the bar
//! is up), then the address, the host in ink and the rest dim, with a badge for the
//! connection, and the load's progress along its foot. A click on the address opens
//! the field there; a click on the badge says what the connection is and whose
//! certificate the site showed. Settings › Show the address bar hides it.

use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    ffi::c_void,
};

use objc2::{
    DefinedClass, MainThreadMarker, MainThreadOnly, Message, define_class, msg_send,
    rc::Retained,
    runtime::{AnyObject, NSObject},
    sel,
};
use objc2_app_kit::{
    NSAccessibility, NSAccessibilityTextFieldRole, NSBezierPath, NSColor, NSCursor, NSEvent,
    NSFontWeightMedium, NSImage, NSImageSymbolConfiguration, NSMenu, NSMenuItem, NSResponder,
    NSTextField, NSView,
};
use objc2_foundation::{
    NSArray, NSDate, NSDateFormatter, NSDateFormatterStyle, NSPoint, NSRect, NSSize, NSString,
};
use objc2_quartz_core::CADisplayLink;
use serde_json::{Value, json};
use tap_core::{
    browser::{Browser, Tab, TabId},
    location::{self, Security},
    settings_index,
};

use crate::{
    ax,
    motion::{Frames, Loading},
    palette, prefs, rt, web,
};

/// Where the address's capsule starts: after the helm's three doors.
const LEAD: f64 = palette::HELM + 6.0;
const CAPSULE: f64 = 28.0;
/// The badge's square, and where the address starts after it.
const BADGE: f64 = 24.0;
const TEXT: f64 = 30.0;
/// The buttons at the capsule's right end: the star that keeps the page, and the
/// list of what is kept.
const BUTTON: f64 = 20.0;
/// The air between the capsule's edge and the buttons, and between the buttons.
const AIR: f64 = 4.0;
/// The room the two buttons and the air take at the capsule's right end.
const BUTTONS: f64 = 2.0 * BUTTON + 3.0 * AIR;

/// Whether Settings has the bar up.
#[must_use]
pub fn shown() -> bool {
    settings_index::flag(&prefs::Kept::new(), "toolbar.address")
}

/// Where the helm's doors stand on the bar: on its left, centred in its height.
#[must_use]
pub fn door_rect(index: usize) -> NSRect {
    #[allow(clippy::cast_precision_loss)] // three doors
    let x = 8.0 + index as f64 * (palette::DOOR + 2.0);
    NSRect::new(
        NSPoint::new(x, (palette::BAR - palette::DOOR) / 2.0),
        NSSize::new(palette::DOOR, palette::DOOR),
    )
}

/// Where the star stands: the capsule's right end, where it keeps the page.
#[must_use]
pub fn star_rect(width: f64) -> NSRect {
    NSRect::new(
        NSPoint::new(width - 10.0 - AIR - BUTTON, (palette::BAR - BUTTON) / 2.0),
        NSSize::new(BUTTON, BUTTON),
    )
}

/// Where the list of what is kept stands: just before the star.
#[must_use]
pub fn list_rect(width: f64) -> NSRect {
    NSRect::new(
        NSPoint::new(
            width - 10.0 - 2.0 * (BUTTON + AIR),
            (palette::BAR - BUTTON) / 2.0,
        ),
        NSSize::new(BUTTON, BUTTON),
    )
}

fn capsule(width: f64) -> NSRect {
    NSRect::new(
        NSPoint::new(LEAD, (palette::BAR - CAPSULE) / 2.0),
        NSSize::new((width - LEAD - 10.0).max(0.0), CAPSULE),
    )
}

/// The bar as accessibility elements: the address itself as an editable text field
/// (pressing it opens the field), and the buttons that sit on the bar.
fn ax_children(bar: &AddressBar, mine: Option<Retained<NSArray>>) -> *mut NSArray {
    let mtm = MainThreadMarker::from(bar);
    let mut children: Vec<Retained<AnyObject>> = Vec::new();
    let subviews = bar.subviews();
    let editing = subviews
        .iter()
        .any(|view| view.downcast_ref::<NSTextField>().is_some());
    if !editing {
        let parent: Retained<AnyObject> = Retained::from(bar.retain());
        let address = rt::read(|browser| browser.active_tab().map(|tab| tab.url().to_owned()))
            .flatten()
            .unwrap_or_default();
        let value = if address.is_empty() {
            "Search or enter address"
        } else {
            address.as_str()
        };
        let capsule = capsule(bar.bounds().size.width);
        let frame = crate::window::screen_rect(bar, text_rect(capsule));
        let press = Box::new(|| {
            rt::dispatch(|browser| {
                if browser.editing().is_none() {
                    browser.begin_editing(false);
                }
            });
        });
        // SAFETY: AppKit's own accessibility role constant.
        let role = unsafe { NSAccessibilityTextFieldRole };
        let element = ax::element(
            mtm,
            "address",
            role,
            "Address and search",
            Some(value),
            Some("Press to edit the address"),
            frame,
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

fn visible_capsule(dirty: NSRect, capsule: NSRect) -> Option<NSRect> {
    palette::overlaps(dirty, capsule).then_some(capsule)
}

fn badge_rect(capsule: NSRect) -> NSRect {
    NSRect::new(
        NSPoint::new(capsule.origin.x + 4.0, capsule.origin.y + 2.0),
        NSSize::new(BADGE, BADGE),
    )
}

/// The address's line, centred in the capsule as the badge is, and stopping short of
/// the buttons at its right end.
fn text_rect(capsule: NSRect) -> NSRect {
    palette::text_line(capsule, TEXT, BUTTONS)
}

/// What the bar shows, read from the model in one go.
#[derive(Clone, Debug, PartialEq)]
struct Shown {
    tab: Option<TabId>,
    address: String,
    security: Security,
    loading: bool,
    progress: f64,
    /// The field is open in the bar.
    editing: bool,
}

impl Shown {
    fn of(browser: &Browser) -> Shown {
        let tab = browser.active_tab();
        let address = tab.map(|t| t.url().to_owned()).unwrap_or_default();
        Shown {
            tab: tab.map(|t| t.id),
            security: location::security(&address, tab.is_some_and(tap_core::browser::Tab::secure)),
            address,
            loading: tab.is_some_and(tap_core::browser::Tab::loading),
            progress: tab.map_or(0.0, tap_core::browser::Tab::progress),
            editing: browser.editing().is_some_and(|e| !e.launching),
        }
    }
}

/// The static looks a foot-only frame must preserve, already found by a full draw.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Still {
    security: Security,
    editing: bool,
}

impl From<&Shown> for Still {
    fn from(shown: &Shown) -> Self {
        Still {
            security: shown.security,
            editing: shown.editing,
        }
    }
}

enum Drawing {
    Foot(Still),
    Full(Shown),
}

/// A display-link frame redraws exactly the foot it dirtied, using what the last full
/// draw established. Any other dirty rect reads the model and refreshes that state.
fn draw_route(
    dirty: NSRect,
    capsule: NSRect,
    still: Option<Still>,
    read: impl FnOnce() -> Option<Shown>,
) -> Option<Drawing> {
    let foot = foot(capsule);
    let foot_only = dirty.origin.x >= foot.origin.x
        && dirty.origin.y >= foot.origin.y
        && dirty.origin.x + dirty.size.width <= foot.origin.x + foot.size.width
        && dirty.origin.y + dirty.size.height <= foot.origin.y + foot.size.height;
    if foot_only && let Some(still) = still {
        return Some(Drawing::Foot(still));
    }
    read().map(Drawing::Full)
}

/// The badge's symbol for a connection, and whether it warns.
fn badge(security: Security) -> (&'static str, bool) {
    match security {
        Security::Secure => ("lock.fill", false),
        Security::Mixed => ("lock.slash", true),
        Security::NotSecure => ("exclamationmark.triangle.fill", true),
        Security::File => ("doc", false),
        Security::ThisMac => ("laptopcomputer", false),
        Security::Tap => ("gearshape", false),
        Security::Nothing => ("magnifyingglass", false),
    }
}

/// The site's certificate, as the badge's menu says it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Certificate {
    pub subject: String,
    pub issuer: Option<String>,
    pub until: Option<String>,
}

/// What a click on the badge says: a heading and its lines (Chrome's and Safari's
/// page information, in Tap's words). `None` for a page with nothing to say.
#[must_use]
pub fn security_lines(
    security: Security,
    certificate: Option<&Certificate>,
) -> Option<(String, Vec<String>)> {
    let (heading, mut lines): (&str, Vec<String>) = match security {
        Security::Secure => (
            "Connection is secure",
            vec!["What you send this site is private on the way.".to_owned()],
        ),
        Security::Mixed => (
            "Parts of this page are not secure",
            vec!["Some images or scripts on it came over plain HTTP.".to_owned()],
        ),
        Security::NotSecure => (
            "Your connection to this site is not secure",
            vec!["Don't enter passwords or card details here.".to_owned()],
        ),
        Security::File => ("A file on this Mac", Vec::new()),
        Security::ThisMac => ("A page served from this Mac", Vec::new()),
        Security::Tap => ("One of Tap's own pages", Vec::new()),
        Security::Nothing => return None,
    };
    if matches!(security, Security::Secure | Security::Mixed)
        && let Some(certificate) = certificate
    {
        lines.push(format!("Certificate issued to {}", certificate.subject));
        if let Some(issuer) = &certificate.issuer {
            lines.push(format!("Issued by {issuer}"));
        }
        if let Some(until) = &certificate.until {
            lines.push(format!("Valid until {until}"));
        }
    }
    Some((heading.to_owned(), lines))
}

#[link(name = "Security", kind = "framework")]
unsafe extern "C" {
    /// `CFArrayRef` of `SecCertificateRef`, leaf first; +1.
    fn SecTrustCopyCertificateChain(trust: *const c_void) -> *mut AnyObject;
    /// `CFStringRef`, +1.
    fn SecCertificateCopySubjectSummary(certificate: *const c_void) -> *mut AnyObject;
    /// `CFDateRef`, +1.
    fn SecCertificateCopyNotValidAfterDate(certificate: *const c_void) -> *mut AnyObject;
}

/// The certificate the tab's page showed, from WebKit's `serverTrust`.
fn certificate(tab: TabId) -> Option<Certificate> {
    let web = web::existing(tab)?;
    // SAFETY: a plain property read on a live web view.
    let trust = unsafe { web.serverTrust() }?;
    // SAFETY: a live trust object; the copy is ours (+1) and toll-free bridged to
    // NSArray, so `from_raw` takes that one reference over.
    let chain: Retained<NSArray<AnyObject>> = unsafe {
        Retained::from_raw(SecTrustCopyCertificateChain(Retained::as_ptr(&trust).cast()).cast())
    }?;
    let summary = |certificate: &AnyObject| -> Option<String> {
        // SAFETY: an element of the chain is a SecCertificateRef; the summary is a
        // +1 CFString, bridged to NSString.
        let text: Retained<NSString> = unsafe {
            Retained::from_raw(
                SecCertificateCopySubjectSummary(std::ptr::from_ref(certificate).cast()).cast(),
            )
        }?;
        Some(text.to_string())
    };
    let leaf = chain.firstObject()?;
    let issuer = (chain.count() > 1)
        .then(|| chain.objectAtIndex(1))
        .and_then(|c| summary(&c));
    // SAFETY: as above, a +1 CFDate bridged to NSDate.
    let until: Option<Retained<NSDate>> = unsafe {
        Retained::from_raw(
            SecCertificateCopyNotValidAfterDate(Retained::as_ptr(&leaf).cast()).cast(),
        )
    };
    let until = until.map(|date| {
        let formatter = NSDateFormatter::new();
        formatter.setDateStyle(NSDateFormatterStyle::MediumStyle);
        formatter.setTimeStyle(NSDateFormatterStyle::NoStyle);
        formatter.stringFromDate(&date).to_string()
    });
    Some(Certificate {
        subject: summary(&leaf)?,
        issuer,
        until,
    })
}

/// What the bar says now, for the bench.
#[must_use]
pub fn describe() -> Value {
    let Some(now) = rt::read(Shown::of) else {
        return json!({});
    };
    json!({
        "shown": shown(),
        "address": now.address,
        "security": format!("{:?}", now.security),
        "editing": now.editing,
        "says": security_lines(now.security, None).map(|(heading, _)| heading),
    })
}

/// The load's line along the capsule's foot, and the frames it moves on.
#[derive(Default)]
pub struct Ivars {
    line: RefCell<Loading>,
    /// Security and editing from the last full draw; the address itself is not kept.
    still: Cell<Option<Still>>,
    frames: Frames,
}

define_class!(
    #[unsafe(super(NSView, NSResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "TapAddressBar"]
    #[ivars = Ivars]
    pub struct AddressBar;

    impl AddressBar {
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

        #[unsafe(method(resetCursorRects))]
        fn reset_cursor_rects(&self) {
            let capsule = capsule(self.bounds().size.width);
            let text = NSRect::new(
                NSPoint::new(capsule.origin.x + TEXT, capsule.origin.y),
                NSSize::new((capsule.size.width - TEXT).max(0.0), capsule.size.height),
            );
            self.addCursorRect_cursor(text, &NSCursor::IBeamCursor());
        }

        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, event: &NSEvent) {
            self.press(event);
        }

        /// One frame of the load's line, from the display link.
        #[unsafe(method(barFrame:))]
        fn bar_frame(&self, _link: &CADisplayLink) {
            let dt = self.ivars().frames.dt();
            let moving = self.ivars().line.borrow_mut().step(dt);
            self.setNeedsDisplayInRect(foot(capsule(self.bounds().size.width)));
            if !moving {
                self.ivars().frames.pause();
            }
        }
    }
);

impl AddressBar {
    pub fn new(mtm: MainThreadMarker, frame: NSRect) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(Ivars::default());
        // SAFETY: NSView's designated initialiser.
        let view: Retained<Self> = unsafe { msg_send![super(this), initWithFrame: frame] };
        // SAFETY: AppKit's own accessibility role constant.
        view.setAccessibilityRole(Some(unsafe { objc2_app_kit::NSAccessibilityGroupRole }));
        view.setAccessibilityLabel(Some(&NSString::from_str("Address bar")));
        view
    }

    /// A tick of the load in front: the line's target moved, began or ended. The
    /// model is read without a string in sight, and the capsule's foot alone is
    /// redrawn — its own frames move the line between reports. Only before the
    /// bar's first full draw, where the badge and capsule look were never fixed,
    /// is the whole bar owed one.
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
            self.ivars().frames.run(self, sel!(barFrame:));
        }
        if self.ivars().still.get().is_none() {
            self.setNeedsDisplay(true);
            return;
        }
        self.setNeedsDisplayInRect(foot(capsule(self.bounds().size.width)));
    }

    /// Where the field sits while it is open in the bar: on the address's own line,
    /// so the text stays level with the badge as the field opens.
    pub fn field_rect(&self) -> NSRect {
        palette::field_frame(text_rect(capsule(self.bounds().size.width)))
    }

    fn press(&self, event: &NSEvent) {
        let point = self.convertPoint_fromView(event.locationInWindow(), None);
        let capsule = capsule(self.bounds().size.width);
        let inside = |rect: NSRect| {
            point.x >= rect.origin.x
                && point.x < rect.origin.x + rect.size.width
                && point.y >= rect.origin.y
                && point.y < rect.origin.y + rect.size.height
        };
        if inside(badge_rect(capsule)) {
            self.security_menu(capsule);
        } else if inside(capsule) {
            rt::dispatch(|browser| {
                if browser.editing().is_none() {
                    browser.begin_editing(false);
                }
            });
        } else if let Some(window) = self.window() {
            // The bar's ends are the window's to move, as a toolbar's are.
            window.performWindowDragWithEvent(event);
        }
    }

    /// What the connection is, under the badge.
    fn security_menu(&self, capsule: NSRect) {
        let Some(shown) = rt::read(Shown::of) else {
            return;
        };
        let certificate = shown.tab.and_then(certificate);
        let Some((heading, lines)) = security_lines(shown.security, certificate.as_ref()) else {
            return;
        };
        let mtm = self.mtm();
        let menu = NSMenu::new(mtm);
        menu.setAutoenablesItems(false);
        menu.addItem(&NSMenuItem::sectionHeaderWithTitle(
            &NSString::from_str(&heading),
            mtm,
        ));
        for line in lines {
            // SAFETY: a fresh allocation, no action: a line to read.
            let item = unsafe {
                NSMenuItem::initWithTitle_action_keyEquivalent(
                    NSMenuItem::alloc(mtm),
                    &NSString::from_str(&line),
                    None,
                    &NSString::from_str(""),
                )
            };
            // VoiceOver skips disabled rows, so these stay enabled with no action to run.
            item.setEnabled(true);
            menu.addItem(&item);
        }
        // Under the capsule, not the badge, so the menu clears the capsule's rounded foot.
        let at = NSPoint::new(
            capsule.origin.x + 4.0,
            capsule.origin.y + capsule.size.height + 4.0,
        );
        menu.popUpMenuPositioningItem_atLocation_inView(None, at, Some(self));
    }

    fn draw(&self, dirty: NSRect) {
        let dark = palette::is_dark(self);
        let bounds = self.bounds();
        palette::GROUND.resolve(dark).setFill();
        NSBezierPath::fillRect(bounds);
        // The line between the bar and the page.
        palette::HAIRLINE.resolve(dark).setFill();
        NSBezierPath::fillRect(NSRect::new(
            NSPoint::new(0.0, bounds.size.height - 1.0),
            NSSize::new(bounds.size.width, 1.0),
        ));
        let capsule = capsule(bounds.size.width);
        let Some(drawing) = draw_route(dirty, capsule, self.ivars().still.get(), || {
            rt::read(Shown::of)
        }) else {
            return;
        };
        let still = match &drawing {
            Drawing::Foot(still) => *still,
            Drawing::Full(shown) => {
                let still = Still::from(shown);
                self.ivars().still.set(Some(still));
                still
            }
        };
        if visible_capsule(dirty, capsule).is_some() {
            let path = palette::pill_path(capsule);
            if still.editing {
                palette::GROUND.resolve(dark).setFill();
                path.fill();
                NSColor::controlAccentColor().setStroke();
                path.setLineWidth(1.5);
                path.stroke();
            } else {
                palette::WASH.resolve(dark).setFill();
                path.fill();
                palette::stroke_hairline(&path, dark);
            }
        }
        // The badge and the address stand above the capsule's foot, and the load
        // line's frames dirty only the foot: on those frames (one a frame, all
        // through a load) measuring and drawing the address again was most of
        // the bar's work, for pixels AppKit was going to clip away. The badge's
        // own square reaches down into the foot, so it is drawn whenever the
        // dirty ground reaches it.
        let symbol_rect = badge_rect(capsule);
        if palette::overlaps(dirty, symbol_rect) {
            let (symbol, warns) = badge(still.security);
            if let Some(image) = badge_image(symbol, warns, dark) {
                palette::draw_image(&image, symbol_rect);
            }
        }
        if let Drawing::Full(shown) = &drawing {
            if !shown.editing {
                let text = text_rect(capsule);
                if palette::overlaps(dirty, text) {
                    draw_address(shown, text, dark);
                }
            }
            // The line follows the model on every full draw; between draws its own
            // frames move it, redrawing only the capsule's foot.
            let wants =
                self.ivars()
                    .line
                    .borrow_mut()
                    .update(shown.tab, shown.loading, shown.progress);
            if wants {
                self.ivars().frames.run(self, sel!(barFrame:));
            }
        }
        if !still.editing
            && let Some((done, alpha)) = self.ivars().line.borrow().drawn()
        {
            load_line(capsule, done, alpha);
        }
    }
}

/// Where the load's line runs: the capsule's foot, inside its rounded ends.
fn foot(capsule: NSRect) -> NSRect {
    NSRect::new(
        NSPoint::new(
            capsule.origin.x,
            capsule.origin.y + capsule.size.height - 4.0,
        ),
        NSSize::new(capsule.size.width, 4.0),
    )
}

/// The load's line, `done` of the way along the capsule's foot: the accent, with a
/// brighter head so it reads as moving even while it creeps.
fn load_line(capsule: NSRect, done: f64, alpha: f64) {
    let span = capsule.size.width - 2.0 * palette::RADIUS;
    let width = span * done;
    let rect = NSRect::new(
        NSPoint::new(
            capsule.origin.x + palette::RADIUS,
            capsule.origin.y + capsule.size.height - 2.5,
        ),
        NSSize::new(width, 2.0),
    );
    let accent = NSColor::controlAccentColor();
    accent.colorWithAlphaComponent(0.55 * alpha).setFill();
    NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(rect, 1.0, 1.0).fill();
    let head = width.min(36.0);
    accent.colorWithAlphaComponent(alpha).setFill();
    NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(
        NSRect::new(
            NSPoint::new(rect.origin.x + width - head, rect.origin.y),
            NSSize::new(head, 2.0),
        ),
        1.0,
        1.0,
    )
    .fill();
}

/// The address in its runs: "Not secure" first where it must be said, then the
/// scheme dim, the host in ink, the rest dim, cut short at the capsule's end.
fn draw_address(shown: &Shown, rect: NSRect, dark: bool) {
    let muted = palette::MUTED.resolve(dark);
    if shown.address.is_empty() {
        palette::draw_text("Search or enter address", rect, &muted);
        return;
    }
    let mut x = rect.origin.x;
    let end = rect.origin.x + rect.size.width;
    let mut run = |text: &str, colour: &NSColor| {
        if text.is_empty() || x >= end {
            return;
        }
        let width = palette::text_width(text);
        palette::draw_text(
            text,
            NSRect::new(
                NSPoint::new(x, rect.origin.y),
                NSSize::new((end - x).max(0.0), rect.size.height),
            ),
            colour,
        );
        x += width;
    };
    if shown.security == Security::NotSecure {
        run("Not secure", &palette::UNSAFE.resolve(dark));
        run("  ", &muted);
    }
    let (lead, host, tail) = location::split(&shown.address);
    run(lead, &muted);
    run(host, &palette::INK.resolve(dark));
    run(tail, &muted);
}

// The badge's image, made once per symbol, warning and look: the SF Symbol catalogue
// lookup and the colour configuration ran on every draw of the bar. A symbol that
// can't be made is remembered as absent, so it isn't looked for again on each draw.
type Badges = HashMap<(&'static str, bool, bool), Option<Retained<NSImage>>>;

thread_local! {
    static BADGES: std::cell::RefCell<Badges> = std::cell::RefCell::new(HashMap::new());
}

fn badge_image(symbol: &'static str, warns: bool, dark: bool) -> Option<Retained<NSImage>> {
    BADGES.with_borrow_mut(|kept| {
        if let Some(image) = kept.get(&(symbol, warns, dark)) {
            return image.clone();
        }
        let made = make_badge(symbol, warns, dark);
        kept.insert((symbol, warns, dark), made.clone());
        made
    })
}

fn make_badge(symbol: &str, warns: bool, dark: bool) -> Option<Retained<NSImage>> {
    let image = NSImage::imageWithSystemSymbolName_accessibilityDescription(
        &NSString::from_str(symbol),
        None,
    )?;
    let tint = if warns {
        palette::UNSAFE.resolve(dark)
    } else {
        palette::MUTED.resolve(dark)
    };
    // SAFETY: a valid point size and AppKit's own weight constant.
    let size = unsafe {
        NSImageSymbolConfiguration::configurationWithPointSize_weight(12.0, NSFontWeightMedium)
    };
    let config = size.configurationByApplyingConfiguration(
        &NSImageSymbolConfiguration::configurationWithHierarchicalColor(&tint),
    );
    image.imageWithSymbolConfiguration(&config)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_badge_warns_only_where_it_must() {
        assert_eq!(badge(Security::Secure), ("lock.fill", false));
        assert!(badge(Security::Mixed).1 && badge(Security::NotSecure).1);
        assert!(!badge(Security::ThisMac).1 && !badge(Security::File).1);
    }

    #[test]
    fn a_foot_frame_keeps_the_last_visuals_without_reading_the_model() {
        let capsule = capsule(640.0);
        let still = Still {
            security: Security::Mixed,
            editing: false,
        };
        let calls = std::cell::Cell::new(0);
        let route = draw_route(foot(capsule), capsule, Some(still), || {
            calls.set(calls.get() + 1);
            None
        });
        match route {
            Some(Drawing::Foot(found)) => assert_eq!(found, still),
            _ => panic!("a foot frame must stay on the foot-only path"),
        }
        assert_eq!(
            calls.get(),
            0,
            "no Shown, URL clone or security calculation"
        );
        assert!(palette::overlaps(foot(capsule), badge_rect(capsule)));
        assert!(!palette::overlaps(foot(capsule), text_rect(capsule)));

        assert!(
            draw_route(foot(capsule), capsule, None, || {
                calls.set(calls.get() + 1);
                None
            })
            .is_none()
        );
        assert_eq!(
            calls.get(),
            1,
            "the first draw still establishes the visuals"
        );
    }

    #[test]
    fn a_full_draw_reads_the_model_and_refreshes_the_foot_visuals() {
        let capsule = capsule(640.0);
        let shown = Shown {
            tab: Some(TabId(7)),
            address: "https://example.com/a/page".to_owned(),
            security: Security::Secure,
            loading: true,
            progress: 0.4,
            editing: true,
        };
        let calls = std::cell::Cell::new(0);
        let route = draw_route(
            NSRect::new(NSPoint::ZERO, NSSize::new(640.0, palette::BAR)),
            capsule,
            Some(Still {
                security: Security::NotSecure,
                editing: false,
            }),
            || {
                calls.set(calls.get() + 1);
                Some(shown.clone())
            },
        );
        match route {
            Some(Drawing::Full(found)) => {
                assert_eq!(found, shown);
                assert_eq!(
                    Still::from(&found),
                    Still {
                        security: Security::Secure,
                        editing: true,
                    }
                );
            }
            _ => panic!("a full invalidation must read the complete model state"),
        }
        assert_eq!(calls.get(), 1);
    }

    #[test]
    fn capsule_paint_is_submitted_only_where_it_can_be_visible() {
        let capsule = capsule(640.0);
        assert_eq!(visible_capsule(foot(capsule), capsule), Some(capsule));
        let outside = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(4.0, 4.0));
        assert!(!palette::overlaps(outside, capsule));
        assert_eq!(visible_capsule(outside, capsule), None);
    }

    #[test]
    fn the_badge_menu_says_the_connection_and_the_certificate() {
        let certificate = Certificate {
            subject: "example.com".to_owned(),
            issuer: Some("R11".to_owned()),
            until: Some("Jan 1, 2027".to_owned()),
        };
        let (heading, lines) =
            security_lines(Security::Secure, Some(&certificate)).expect("something to say");
        assert_eq!(heading, "Connection is secure");
        assert_eq!(
            lines[1..],
            [
                "Certificate issued to example.com",
                "Issued by R11",
                "Valid until Jan 1, 2027"
            ]
        );
        let (heading, lines) =
            security_lines(Security::NotSecure, Some(&certificate)).expect("a warning");
        assert!(heading.contains("not secure"));
        assert_eq!(lines.len(), 1, "no certificate on plain http");
        assert!(security_lines(Security::Nothing, None).is_none());
    }
}
