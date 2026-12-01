//! What the stage shows where there is no page to show yet: Tap's name in grains,
//! a few hundred small squares that strike into place along the T's lightning bolt.
//!
//! Search leaves a new tab empty ground; Tap draws this there instead, and keeps it
//! up while a tab's first page is on its way, so a new tab or a link opened in one
//! never flashes WebKit's empty white. At rest a glint crosses the word now and
//! then, embers drift up round it and the grains step aside from the pointer; while
//! a page is on its way the glint comes round over and over, rippling the word, and
//! the site's name sits under it; once the page arrives the word bursts apart as the
//! ground fades away over it. Pure ambience: nothing clickable, no model state of
//! its own, no WebKit view. Where each grain is comes from `wordmark.rs`; this is
//! the view that draws them. Its frames run only while it is in front, and redraw
//! only round the word; Reduce Motion (and light motion) get the word still and no
//! fades (plan §5.1.6, `motion::reduced`).

use std::{
    cell::{Cell, RefCell},
    ptr::NonNull,
};

use block2::RcBlock;
use objc2::{
    AnyThread, DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send,
    rc::Retained, runtime::NSObject, sel,
};
#[cfg(test)]
use objc2_app_kit::NSColor;
use objc2_app_kit::{
    NSApplicationDidBecomeActiveNotification, NSApplicationDidHideNotification,
    NSApplicationDidResignActiveNotification, NSApplicationDidUnhideNotification, NSBezierPath,
    NSEvent, NSGraphicsContext, NSResponder, NSTrackingArea, NSTrackingAreaOptions, NSView,
};
use objc2_core_graphics::CGContext;
use objc2_foundation::{NSNotification, NSNotificationCenter, NSPoint, NSRect, NSSize};
use objc2_quartz_core::CADisplayLink;

use crate::{
    motion::{self, Curve, Follow, Frames},
    palette::{self, Tint},
    wordmark::{self, Dot, Grain, HEIGHT, MOTES, Moment, REACH, STRIKE, TONES, WIDTH},
};

/// How far under the word the site's name sits.
const LABEL_GAP: f64 = 18.0;
/// The grains' tones from the crest to the foot, Tap's amber running to its red:
/// deeper in a light window, where a pale grain would be lost on white.
const TONE: [Tint; TONES] = [
    Tint((1.0, 0.647, 0.122), (1.0, 0.886, 0.651)),
    Tint((1.0, 0.541, 0.141), (1.0, 0.761, 0.353)),
    Tint((0.984, 0.424, 0.165), (1.0, 0.627, 0.2)),
    Tint((0.933, 0.31, 0.169), (1.0, 0.478, 0.188)),
    Tint((0.824, 0.235, 0.125), (0.949, 0.333, 0.18)),
];
/// What a grain warms towards as it lands, under the glint and near the pointer.
const HOT: Tint = Tint((1.0, 0.816, 0.44), (1.0, 0.965, 0.878));
/// At rest the word moves slowly enough that twenty-odd frames a second is more
/// than enough; anything livelier takes the display's own frames.
const REST_FRAME: f64 = 1.0 / 21.0;

/// What the ground shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Ground {
    /// Nothing: the tab in front has a page (or a page of Tap's own) to show.
    Away,
    /// A blank tab: the word at rest.
    Calm,
    /// A tab's first page is on its way to `host`; `busy` while it is loading.
    Waiting { host: String, busy: bool },
}

/// The word's top left corner in a stage of `size`, on whole points so the grains
/// sit on pixels: across the middle, its own middle a little above halfway down,
/// where the eye puts the middle of a page.
#[must_use]
pub fn origin(size: NSSize) -> NSPoint {
    NSPoint::new(
        ((size.width - WIDTH) / 2.0).round(),
        (size.height * 0.44 - HEIGHT / 2.0).round(),
    )
}

/// All the frames ever redraw of the grains: the word and as far as one strays.
fn arena(size: NSSize) -> NSRect {
    let at = origin(size);
    NSRect::new(
        NSPoint::new(at.x - REACH, at.y - REACH),
        NSSize::new(WIDTH + 2.0 * REACH, HEIGHT + 2.0 * REACH),
    )
}

/// The line the site's name is drawn on, as wide as the stage: a long name runs
/// past the grains' ground.
fn label_band(size: NSSize) -> NSRect {
    NSRect::new(
        NSPoint::new(0.0, origin(size).y + HEIGHT + LABEL_GAP),
        NSSize::new(size.width, palette::line_height()),
    )
}

pub struct Ivars {
    grains: Vec<Grain>,
    /// Seconds since the word began to strike in.
    age: Cell<f64>,
    /// The glint's trip, the shimmer's clock and the motes' drift (`wordmark::Moment`).
    sweep: Cell<f64>,
    clock: Cell<f64>,
    drift: Cell<f64>,
    /// 0 at rest, 1 while a page loads: the glint's pace and the ripple under it.
    busy: RefCell<Follow>,
    /// How strongly the site's name shows.
    label: RefCell<Follow>,
    host: RefCell<String>,
    /// The whole ground's alpha: 1 in front, to 0 as a page arrives over it. The
    /// word bursts apart by as much as the ground has gone.
    veil: RefCell<Follow>,
    /// Where the pointer last was, from the word's centre, and whether it counts.
    pointer: Cell<(f64, f64)>,
    near: RefCell<Follow>,
    /// Seconds since the last redraw, for the pace at rest.
    owed: Cell<f64>,
    /// Drawn still: Reduce Motion or light motion when it was last shown.
    still: Cell<bool>,
    frames: Frames,
}

thread_local! {
    /// The one ground, so the app's leaving and returning can pause it.
    static LIVE_BLANK: RefCell<Option<Retained<BlankView>>> = const { RefCell::new(None) };
    /// Whether Tap is in front; frames stop while it is elsewhere or hidden.
    static PRESENT: Cell<bool> = const { Cell::new(true) };
    static WATCHING: Cell<bool> = const { Cell::new(false) };
}

define_class!(
    /// The ground behind a blank tab's field, and in front of a first page loading.
    #[unsafe(super(NSView, NSResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "TapBlank"]
    #[ivars = Ivars]
    pub struct BlankView;

    impl BlankView {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }

        /// Not opaque: it fades over the page as the page arrives.
        #[unsafe(method(isOpaque))]
        fn is_opaque(&self) -> bool {
            false
        }

        #[unsafe(method(drawRect:))]
        fn draw_rect(&self, dirty: NSRect) {
            draw_in(self, dirty);
        }

        #[unsafe(method(viewDidChangeEffectiveAppearance))]
        fn appearance_changed(&self) {
            self.setNeedsDisplay(true);
        }

        #[unsafe(method(mouseEntered:))]
        fn mouse_entered(&self, event: &NSEvent) {
            self.point(Some(event));
        }

        #[unsafe(method(mouseMoved:))]
        fn mouse_moved(&self, event: &NSEvent) {
            self.point(Some(event));
        }

        #[unsafe(method(mouseExited:))]
        fn mouse_exited(&self, _event: &NSEvent) {
            self.point(None);
        }

        /// One frame of motion, from the display link.
        #[unsafe(method(blankFrame:))]
        fn blank_frame(&self, _link: &CADisplayLink) {
            if !PRESENT.get() {
                self.ivars().frames.pause();
                return;
            }
            self.frame_tick();
        }
    }
);

/// Where Tap is in front, the ground's frames run; where it is away or hidden,
/// there is no one to see them, and the link stops until Tap is back.
fn install_events() {
    if WATCHING.replace(true) {
        return;
    }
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
            LIVE_BLANK.with_borrow(|slot| {
                if let Some(blank) = slot {
                    if present {
                        blank.wake();
                    } else {
                        blank.ivars().frames.pause();
                    }
                }
            });
        });
        // SAFETY: the centre keeps the observer for the app's life; the block holds
        // no view, finding the window's ground only when the notification arrives.
        let token = unsafe {
            center.addObserverForName_object_queue_usingBlock(Some(name), None, None, &block)
        };
        std::mem::forget(token);
    }
}

impl BlankView {
    pub fn new(mtm: MainThreadMarker, frame: NSRect) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(Ivars {
            grains: wordmark::grains(),
            age: Cell::new(f64::INFINITY),
            sweep: Cell::new(1.0),
            clock: Cell::new(0.0),
            drift: Cell::new(0.0),
            busy: RefCell::new(Follow::at(0.0)),
            label: RefCell::new(Follow::at(0.0)),
            host: RefCell::new(String::new()),
            veil: RefCell::new(Follow::at(1.0)),
            pointer: Cell::new((0.0, 0.0)),
            near: RefCell::new(Follow::at(0.0)),
            owed: Cell::new(0.0),
            still: Cell::new(false),
            frames: Frames::default(),
        });
        // SAFETY: NSView's designated initialiser.
        let view: Retained<Self> = unsafe { msg_send![super(this), initWithFrame: frame] };
        // Its own layer, so the fade is the layer's opacity, not a redraw.
        view.setWantsLayer(true);
        LIVE_BLANK.with_borrow_mut(|slot| *slot = Some(view.clone()));
        install_events();
        // SAFETY: a tracking area owned by the view it tracks, for its whole visible
        // rect; the view lives for the window's life.
        let area = unsafe {
            NSTrackingArea::initWithRect_options_owner_userInfo(
                NSTrackingArea::alloc(),
                NSRect::ZERO,
                NSTrackingAreaOptions::MouseMoved
                    | NSTrackingAreaOptions::MouseEnteredAndExited
                    | NSTrackingAreaOptions::ActiveInKeyWindow
                    | NSTrackingAreaOptions::InVisibleRect,
                Some(&view),
                None,
            )
        };
        view.addTrackingArea(&area);
        view
    }

    /// Shows `ground`. `fade`: it is the same tab as before, so a page that has come
    /// takes the ground away in a burst and a fade; another tab in front has its own
    /// at once, and its word strikes in afresh.
    pub fn show(&self, ground: &Ground, fade: bool) {
        let ivars = self.ivars();
        let still = motion::reduced() || motion::light();
        ivars.still.set(still);
        let (busy, label) = match ground {
            Ground::Away => {
                if self.isHidden() {
                    return;
                }
                if fade && !still {
                    ivars.veil.borrow_mut().aim(0.0, Curve::FADE);
                    ivars.frames.run(self, sel!(blankFrame:));
                } else {
                    self.put_away();
                }
                return;
            }
            Ground::Calm => (0.0, 0.0),
            Ground::Waiting { host, busy } => {
                ivars.host.replace(host.clone());
                (if *busy { 1.0 } else { 0.0 }, 1.0)
            }
        };
        let fresh = self.isHidden() || ivars.veil.borrow().target() < 1.0;
        ivars.veil.borrow_mut().set(1.0);
        self.setAlphaValue(1.0);
        self.setHidden(false);
        if fresh || still {
            // Coming to the front: as it is, not easing in from the last tab's look.
            ivars.busy.borrow_mut().set(busy);
            ivars.label.borrow_mut().set(label);
        } else {
            ivars.busy.borrow_mut().aim(busy, Curve::FADE);
            ivars.label.borrow_mut().aim(label, Curve::FADE);
        }
        if still {
            ivars.age.set(f64::INFINITY);
            ivars.near.borrow_mut().set(0.0);
        } else if fresh || !fade {
            // A ground come to the front strikes in; the glint follows once it has.
            ivars.age.set(0.0);
            ivars.sweep.set(1.0);
        }
        self.setNeedsDisplay(true);
        if still {
            ivars.frames.pause();
        } else if PRESENT.get() {
            ivars.frames.run(self, sel!(blankFrame:));
        }
    }

    /// Tap is back in front: the ground's frames resume if it is up and moves.
    fn wake(&self) {
        if self.isHidden() || self.ivars().still.get() {
            return;
        }
        self.ivars().frames.run(self, sel!(blankFrame:));
    }

    /// Hidden, with no frames, and whole again for the next time it is shown.
    fn put_away(&self) {
        let ivars = self.ivars();
        ivars.frames.pause();
        self.setHidden(true);
        ivars.veil.borrow_mut().set(1.0);
        self.setAlphaValue(1.0);
        ivars.near.borrow_mut().set(0.0);
    }

    /// The pointer moved over the ground, or left it (`None`).
    fn point(&self, event: Option<&NSEvent>) {
        let ivars = self.ivars();
        if ivars.still.get() || self.isHidden() {
            return;
        }
        let Some(event) = event else {
            ivars.near.borrow_mut().aim(0.0, Curve::FADE);
            return;
        };
        let at = self.convertPoint_fromView(event.locationInWindow(), None);
        let corner = origin(self.bounds().size);
        ivars.pointer.set((
            at.x - corner.x - WIDTH / 2.0,
            at.y - corner.y - HEIGHT / 2.0,
        ));
        ivars.near.borrow_mut().aim(1.0, Curve::QUICK);
    }

    /// Where everything is now, for `wordmark`.
    fn moment(&self) -> Moment {
        let ivars = self.ivars();
        if ivars.still.get() {
            return Moment::STILL;
        }
        Moment {
            still: false,
            age: ivars.age.get(),
            sweep: ivars.sweep.get(),
            clock: ivars.clock.get(),
            busy: ivars.busy.borrow().value().clamp(0.0, 1.0),
            gone: 1.0 - ivars.veil.borrow().value().clamp(0.0, 1.0),
            pointer: ivars.pointer.get(),
            near: ivars.near.borrow().value().clamp(0.0, 1.0),
        }
    }

    fn frame_tick(&self) {
        let ivars = self.ivars();
        let dt = ivars.frames.dt();
        let busy = ivars.busy.borrow().value().clamp(0.0, 1.0);
        ivars.age.set(ivars.age.get() + dt);
        ivars.clock.set(ivars.clock.get() + dt);
        // The embers hurry while a page loads, as the glint does.
        ivars.drift.set(ivars.drift.get() + dt * (1.0 + 2.4 * busy));
        // The glint waits for the strike: two lights at once is a muddle.
        if ivars.age.get() >= STRIKE {
            ivars
                .sweep
                .set(wordmark::sweep_on(ivars.sweep.get(), dt, busy));
        }
        let easing = ivars.busy.borrow_mut().step(dt);
        let naming = ivars.label.borrow_mut().step(dt);
        let touched = ivars.near.borrow_mut().step(dt) || ivars.near.borrow().value() > 0.001;
        let fading = ivars.veil.borrow_mut().step(dt);
        let veil = ivars.veil.borrow().value().clamp(0.0, 1.0);
        if ivars.veil.borrow().target() <= 0.0 && (!fading || veil <= 0.001) {
            self.put_away();
            return;
        }
        if fading {
            self.setAlphaValue(veil);
        }
        let lively = fading
            || easing
            || naming
            || touched
            || busy > 0.01
            || ivars.age.get() < STRIKE
            || ivars.sweep.get() < 1.0;
        let owed = ivars.owed.get() + dt;
        if !lively && owed < REST_FRAME {
            ivars.owed.set(owed);
            return;
        }
        ivars.owed.set(0.0);
        let size = self.bounds().size;
        self.setNeedsDisplayInRect(arena(size));
        if naming {
            self.setNeedsDisplayInRect(label_band(size));
        }
    }
}

/// A grain's colour: its tone, warmed towards white-hot by `heat`.
fn rgba(dot: &Dot, dark: bool) -> (f64, f64, f64) {
    let pick = |tint: Tint| if dark { tint.1 } else { tint.0 };
    let (cool, hot) = (pick(TONE[dot.tone.min(TONES - 1)]), pick(HOT));
    // Heat is quantised: the word at rest has a few hundred grains, and every
    // distinct colour is a colour the drawing engine converts and re-caches. Quartet
    // steps across the gradient are invisible on dots this size.
    let heat = (dot.heat * 24.0).round() / 24.0;
    let mix = |from: f64, to: f64| from + (to - from) * heat;
    (mix(cool.0, hot.0), mix(cool.1, hot.1), mix(cool.2, hot.2))
}

/// The same grain as an `NSColor`, for the tests' component checks.
#[cfg(test)]
fn ink(dot: &Dot, dark: bool) -> Retained<NSColor> {
    let (red, green, blue) = rgba(dot, dark);
    NSColor::colorWithSRGBRed_green_blue_alpha(red, green, blue, dot.alpha)
}

/// The ground, then the embers, the word over them, and the site's name while one
/// is awaited.
fn draw_in(view: &BlankView, dirty: NSRect) {
    let dark = palette::is_dark(view);
    palette::GROUND.resolve(dark).setFill();
    NSBezierPath::fillRect(dirty);

    let ivars = view.ivars();
    let bounds = view.bounds();
    let corner = origin(bounds.size);
    let mid = NSPoint::new(corner.x + WIDTH / 2.0, corner.y + HEIGHT / 2.0);
    let moment = view.moment();
    let Some(context) = NSGraphicsContext::currentContext() else {
        return;
    };
    // Filled by component, not by a colour object: at ~500 dots a frame, an
    // `NSColor` and its `CGColor` conversion per dot were most of the ground's
    // own work, and the pixels are the same.
    let cg = context.CGContext();
    let paint = |dot: Dot| {
        if dot.alpha <= 0.004 {
            return;
        }
        let (red, green, blue) = rgba(&dot, dark);
        CGContext::set_rgb_fill_color(Some(&cg), red, green, blue, dot.alpha);
        CGContext::fill_rect(
            Some(&cg),
            NSRect::new(
                NSPoint::new(
                    mid.x + dot.x - dot.side / 2.0,
                    mid.y + dot.y - dot.side / 2.0,
                ),
                NSSize::new(dot.side, dot.side),
            ),
        );
    };
    if palette::overlaps(dirty, arena(bounds.size)) {
        if !moment.still {
            // The embers go with the word when it bursts.
            let left = 1.0 - moment.gone;
            for k in 0..MOTES {
                let ember = wordmark::mote(k, ivars.drift.get(), moment.busy);
                paint(Dot {
                    alpha: ember.alpha * left,
                    ..ember
                });
            }
        }
        for grain in &ivars.grains {
            paint(grain.at(&moment));
        }
    }
    let label = ivars.label.borrow().value().clamp(0.0, 1.0);
    let host = ivars.host.borrow();
    // The frames at rest dirty only the word: the name's line is redrawn when it
    // fades and when the whole ground is, not measured and laid again per frame.
    if label > 0.004 && !host.is_empty() && palette::overlaps(dirty, label_band(bounds.size)) {
        let width = palette::text_width(&host).min(bounds.size.width - 48.0);
        let rect = NSRect::new(
            NSPoint::new(
                (bounds.size.width - width) / 2.0,
                label_band(bounds.size).origin.y,
            ),
            NSSize::new(width.max(0.0) + 1.0, palette::line_height()),
        );
        let muted = palette::MUTED.resolve(dark);
        palette::draw_text(&host, rect, &muted.colorWithAlphaComponent(label));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_word_sits_a_little_above_the_middle_of_any_stage_on_whole_points() {
        for (wide, high) in [(560.0, 300.0), (1281.0, 768.0), (3000.0, 1800.0)] {
            let size = NSSize::new(wide, high);
            let at = origin(size);
            assert!(at.x.fract().abs() < f64::EPSILON && at.y.fract().abs() < f64::EPSILON);
            assert!((at.x + WIDTH / 2.0 - wide / 2.0).abs() <= 0.5);
            let mid = at.y + HEIGHT / 2.0;
            assert!(mid < high / 2.0 && mid > high / 3.0);
            // The same few points across whatever the window is: a mark, not a picture.
            assert!(at.y >= 0.0 && at.y + HEIGHT <= high);
        }
    }

    #[test]
    fn the_frames_redraw_the_word_and_as_far_as_a_grain_strays_and_no_more() {
        let size = NSSize::new(1280.0, 768.0);
        let (at, arena) = (origin(size), arena(size));
        assert!((arena.origin.x - (at.x - REACH)).abs() < f64::EPSILON);
        assert!((arena.size.width - (WIDTH + 2.0 * REACH)).abs() < f64::EPSILON);
        assert!(arena.size.width * arena.size.height < 0.25 * size.width * size.height);
        // The site's name is under the word, inside what a fade redraws.
        let label = label_band(size);
        assert!(label.origin.y > at.y + HEIGHT);
        assert!(label.origin.y + label.size.height < arena.origin.y + arena.size.height);
    }

    #[test]
    fn a_grain_wears_its_tone_and_warms_to_white_hot() {
        let dot = Dot {
            x: 0.0,
            y: 0.0,
            side: 3.0,
            tone: TONES - 1,
            heat: 0.0,
            alpha: 0.5,
        };
        for dark in [false, true] {
            let pick = |tint: Tint| if dark { tint.1 } else { tint.0 };
            let (cool, hot) = (ink(&dot, dark), ink(&Dot { heat: 1.0, ..dot }, dark));
            assert!((cool.redComponent() - pick(TONE[TONES - 1]).0).abs() < 1e-6);
            assert!((cool.greenComponent() - pick(TONE[TONES - 1]).1).abs() < 1e-6);
            assert!((hot.greenComponent() - pick(HOT).1).abs() < 1e-6);
            assert!((cool.alphaComponent() - 0.5).abs() < 1e-6);
        }
    }
}
