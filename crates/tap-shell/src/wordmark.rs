//! Tap's name as grains: the word "Tap" on a grid of small squares, its T breaking
//! into the icon's lightning bolt, and where each grain is at any moment.
//!
//! The ground (`blank.rs`) draws these; `packaging/icon.svg` is this T, a square a
//! cell. Everything here is plain arithmetic on a `Moment`, with no state of its
//! own and no AppKit: the word strikes in grain by grain along the bolt's slant,
//! a glint crosses it now and then (and over and over while a page loads), grains
//! step aside from the pointer, and the lot bursts apart as a page arrives. Motes
//! drift up round it like embers.

use std::f64::consts::{PI, TAU};

/// The word, a row of cells a line; `#` is a grain. Hand-set: the bolt's steps
/// and the bowls' corners are drawn, not computed.
pub const ROWS: [&str; LINES] = [
    "###################...............................",
    "###################...............................",
    "###################...............................",
    "###################...............................",
    "......######...........##########...##########....",
    "......######..........###########...###########...",
    "......######.........############...############..",
    "......######........#############...#############.",
    "......######.......#####....#####...#####....#####",
    "......######.......####......####...####......####",
    "......######.......####......####...####......####",
    "......##########...####......####...####......####",
    "......#########....####......####...####......####",
    "......#########....#####....#####...#####....#####",
    "......########......#############...#############.",
    ".........#####.......############...############..",
    ".........####.........###########...###########...",
    ".........####..........##########...##########....",
    ".........###........................####..........",
    ".........###........................####..........",
    "........###.........................####..........",
    "........##..........................####..........",
    "........##..........................####..........",
    "........#...........................####..........",
    "....................................####..........",
];
pub const COLS: usize = 50;
pub const LINES: usize = 25;
/// A cell's pitch and the square drawn in it, in points: whole ones, so the word
/// at rest is crisp on any display.
pub const CELL: f64 = 4.0;
pub const DOT: f64 = 3.0;
/// The word's box.
pub const WIDTH: f64 = 200.0;
pub const HEIGHT: f64 = 100.0;
/// The tones a grain wears, from the crest at the top of the word to the foot,
/// as light falling on it from above.
pub const TONES: usize = 5;
/// How far outside the word's box anything here ever is: what the ground redraws.
pub const REACH: f64 = 150.0;
/// How many motes drift round the word.
pub const MOTES: usize = 24;

/// The bolt's lean, sideways per point down: the strike falls along it and the
/// glint is tilted to it.
const SLANT: f64 = 0.45;
/// The strike: the word's left lands first and its right `SPREAD` seconds later,
/// each grain up to `JITTER` late, `FALL` seconds on its way and white-hot as it
/// lands, cooling by half every `COOL` or so.
const SPREAD: f64 = 0.36;
const JITTER: f64 = 0.14;
const FALL: f64 = 0.44;
const COOL: f64 = 0.18;
/// How long after it starts the strike has nothing left to show.
pub const STRIKE: f64 = SPREAD + JITTER + FALL + 5.0 * COOL;
/// The glint's half-width, in points across the word.
const GLINT: f64 = 15.0;
/// How near the pointer a grain feels it, and how far it steps aside at most.
const HAND: f64 = 44.0;
const SHOVE: f64 = 14.0;

/// One thing to draw: a square of `side` centred `x` across and `y` down from the
/// word's centre, in `tone` warmed towards white-hot by `heat`, at `alpha`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Dot {
    pub x: f64,
    pub y: f64,
    pub side: f64,
    pub tone: usize,
    pub heat: f64,
    pub alpha: f64,
}

/// Everything the grains' places depend on.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Moment {
    /// Drawn as a photograph: every grain home, nothing lit (Reduce Motion).
    pub still: bool,
    /// Seconds since the word began to strike in.
    pub age: f64,
    /// The glint's trip: 0 to 1 crossing the word, 1 to 2 resting off it.
    pub sweep: f64,
    /// Seconds, for the shimmer.
    pub clock: f64,
    /// 0 at rest, 1 while a page loads.
    pub busy: f64,
    /// 0 whole, 1 burst apart: a page arriving over the ground.
    pub gone: f64,
    /// Where the pointer is from the word's centre, and how much it counts (0 to 1).
    pub pointer: (f64, f64),
    pub near: f64,
}

impl Moment {
    /// The word at rest, as a still frame shows it.
    pub const STILL: Moment = Moment {
        still: true,
        age: f64::INFINITY,
        sweep: 1.5,
        clock: 0.0,
        busy: 0.0,
        gone: 0.0,
        pointer: (0.0, 0.0),
        near: 0.0,
    };
}

/// One grain of the word: where it lives, from the word's centre, and what makes
/// it itself (how late it lands, how far it falls, which way it flies).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Grain {
    pub x: f64,
    pub y: f64,
    pub tone: usize,
    /// 0 at the word's left edge, 1 at its right.
    across: f64,
    a: f64,
    b: f64,
    c: f64,
}

/// The same few numbers for the same grain every time: the word strikes in the
/// same way on every launch, and a test can say where a grain is.
fn noise(n: u32, salt: u32) -> f64 {
    let mut h = n.wrapping_mul(0x9E37_79B9) ^ salt.wrapping_mul(0x85EB_CA6B);
    h ^= h >> 16;
    h = h.wrapping_mul(0x7FEB_352D);
    h ^= h >> 15;
    h = h.wrapping_mul(0x846C_A68B);
    h ^= h >> 16;
    f64::from(h) / 4_294_967_296.0
}

/// The tone of a row: the T's bar is the crest, the descenders the foot.
#[must_use]
pub fn tone(row: usize) -> usize {
    #[allow(clippy::cast_precision_loss)] // 25 rows
    let down = (row as f64 + 0.5) / LINES as f64;
    [0.16, 0.32, 0.56, 0.78]
        .iter()
        .position(|edge| down < *edge)
        .unwrap_or(TONES - 1)
}

/// Every grain of the word, row by row.
#[must_use]
pub fn grains() -> Vec<Grain> {
    let mut grains = Vec::new();
    for (row, line) in ROWS.iter().enumerate() {
        for (col, cell) in line.bytes().enumerate() {
            if cell != b'#' {
                continue;
            }
            let n = u32::try_from(row * COLS + col).unwrap_or(0);
            #[allow(clippy::cast_precision_loss)] // 50 columns, 25 rows
            let (across, down) = (col as f64 + 0.5, row as f64 + 0.5);
            grains.push(Grain {
                x: across * CELL - WIDTH / 2.0,
                y: down * CELL - HEIGHT / 2.0,
                tone: tone(row),
                across: across * CELL / WIDTH,
                a: noise(n, 1),
                b: noise(n, 2),
                c: noise(n, 3),
            });
        }
    }
    grains
}

impl Grain {
    /// Where this grain is, and how it looks, at `moment`.
    #[must_use]
    pub fn at(&self, moment: &Moment) -> Dot {
        let home = Dot {
            x: self.x,
            y: self.y,
            side: DOT,
            tone: self.tone,
            heat: 0.0,
            alpha: 1.0,
        };
        if moment.still {
            return home;
        }
        let (fall, shown, landing) = self.strike(moment.age);
        let glint = glint(self.x, self.y, moment.sweep);
        let (aside_x, aside_y, touch) = push(self.x, self.y, moment.pointer, moment.near);
        let (out_x, out_y) = self.burst(moment.gone);
        // Now and then a grain dims a little, each in its own time: embers, not print.
        let wink =
            0.22 * (0.5 + 0.5 * (moment.clock * (0.6 + 1.1 * self.a) + TAU * self.b).sin()).powi(4);
        Dot {
            x: self.x + SLANT * fall + aside_x + out_x,
            // The glint lifts what it lights: a ripple while loading, a breath at rest.
            y: self.y - fall - glint * (0.8 + 1.6 * moment.busy) + aside_y + out_y,
            heat: landing
                .max(glint * (0.55 + 0.35 * moment.busy))
                .max(0.6 * touch)
                .clamp(0.0, 1.0),
            alpha: (shown * (1.0 - wink) * (1.0 - moment.gone)).clamp(0.0, 1.0),
            ..home
        }
    }

    /// The strike at `age`: how far up the bolt's slant the grain still is, how
    /// much of it shows, and how hot it is from landing.
    fn strike(&self, age: f64) -> (f64, f64, f64) {
        let drop = 44.0 + 70.0 * self.b;
        let since = age - (SPREAD * self.across + JITTER * self.a);
        if since <= 0.0 {
            return (drop, 0.0, 0.0);
        }
        let on = (since / FALL).min(1.0);
        let heat = if on < 1.0 {
            on * on
        } else {
            (-(since - FALL) / COOL).exp()
        };
        (drop * (1.0 - on).powi(3), (on / 0.3).min(1.0), heat)
    }

    /// The burst at `gone`: outwards from the word's middle, each grain a little
    /// off the straight line and most of the way there early.
    fn burst(&self, gone: f64) -> (f64, f64) {
        if gone <= 0.0 {
            return (0.0, 0.0);
        }
        let turn = self.y.atan2(self.x) + (self.c - 0.5) * 1.4;
        let far = (36.0 + 84.0 * self.a) * (1.0 - (1.0 - gone.min(1.0)).powi(3));
        (far * turn.cos(), far * turn.sin())
    }
}

/// How brightly the glint lights a spot of the word: a tilted band of light that is
/// off the word's left at `sweep` 0, off its right at 1, and nowhere while it rests.
#[must_use]
pub fn glint(x: f64, y: f64, sweep: f64) -> f64 {
    if !(0.0..1.0).contains(&sweep) {
        return 0.0;
    }
    let span = WIDTH / 2.0 + SLANT * HEIGHT / 2.0 + 3.0 * GLINT;
    let off = (x + SLANT * y - (2.0 * sweep - 1.0) * span) / GLINT;
    (-off * off).exp()
}

/// The glint's trip `dt` seconds on: across the word in a second and a half and
/// then five and a half away at rest; back almost at once while a page loads.
#[must_use]
pub fn sweep_on(sweep: f64, dt: f64, busy: f64) -> f64 {
    let busy = busy.clamp(0.0, 1.0);
    let leg = if sweep < 1.0 {
        1.5 - 0.55 * busy
    } else {
        5.5 - 5.3 * busy
    };
    (sweep + dt / leg).rem_euclid(2.0)
}

/// How a grain at (`x`, `y`) answers the pointer: the step it takes away from it,
/// and how strongly it is touched (0 to 1). Nothing past `HAND` points.
#[must_use]
pub fn push(x: f64, y: f64, pointer: (f64, f64), near: f64) -> (f64, f64, f64) {
    let (dx, dy) = (x - pointer.0, y - pointer.1);
    let far = dx.hypot(dy);
    if near <= 0.0 || far >= HAND {
        return (0.0, 0.0, 0.0);
    }
    let touch = (1.0 - far / HAND).powi(2) * near.min(1.0);
    // Dead on a grain there is no way to step; up will do.
    let (ux, uy) = if far > 1e-6 {
        (dx / far, dy / far)
    } else {
        (0.0, -1.0)
    };
    (ux * touch * SHOVE, uy * touch * SHOVE, touch)
}

/// Mote `k` after `drift` seconds of drifting: an ember rising round the word
/// along the bolt's slant, swaying, in and out of sight once a trip.
#[must_use]
pub fn mote(index: usize, drift: f64, busy: f64) -> Dot {
    let seed = u32::try_from(index).unwrap_or(0);
    // What makes this mote itself: its pace, its start in time, where across and
    // how high it sets out, and how bright it gets.
    let (pace, start, across, height, glow) = (
        noise(seed, 11),
        noise(seed, 12),
        noise(seed, 13),
        noise(seed, 14),
        noise(seed, 15),
    );
    let trip = (drift / (5.5 + 5.0 * pace) + start).rem_euclid(1.0);
    let rise = (40.0 + 34.0 * pace) * trip;
    let sway = 5.0 * (TAU * (1.5 * trip + height)).sin();
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // 0 to 3
    let tone = 1 + ((glow * 4.0) as usize).min(TONES - 2);
    Dot {
        x: (across - 0.5) * (WIDTH + 110.0) + SLANT * rise + sway,
        y: HEIGHT * (0.62 - 0.95 * height) - rise,
        side: if pace > 0.65 { 3.0 } else { 2.0 },
        tone,
        heat: 0.0,
        alpha: (PI * trip).sin().powf(1.5)
            * (0.18 + 0.34 * glow)
            * (1.0 + 0.4 * busy.clamp(0.0, 1.0)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn moving() -> Moment {
        Moment {
            still: false,
            ..Moment::STILL
        }
    }

    fn strays(dot: &Dot) -> f64 {
        (dot.x.abs() - WIDTH / 2.0).max(dot.y.abs() - HEIGHT / 2.0)
    }

    #[test]
    fn the_word_is_a_grid_of_grains_lit_from_above() {
        assert!(ROWS.iter().all(|row| row.len() == COLS));
        #[allow(clippy::cast_precision_loss)]
        let (wide, high) = (COLS as f64 * CELL, LINES as f64 * CELL);
        assert!((wide - WIDTH).abs() < f64::EPSILON && (high - HEIGHT).abs() < f64::EPSILON);
        let grains = grains();
        let inked: usize = ROWS.iter().map(|row| row.matches('#').count()).sum();
        assert_eq!(grains.len(), inked);
        // The T's bar is one tone, the crest; the tones only deepen going down.
        assert!((0..4).all(|row| tone(row) == 0));
        assert!((1..LINES).all(|row| tone(row) >= tone(row - 1)));
        assert_eq!(tone(LINES - 1), TONES - 1);
        for grain in &grains {
            assert!(grain.x.abs() < WIDTH / 2.0 && grain.y.abs() < HEIGHT / 2.0);
            assert!((0.0..=1.0).contains(&grain.across));
        }
    }

    #[test]
    fn a_still_frame_is_the_word_at_home() {
        for grain in grains() {
            let dot = grain.at(&Moment::STILL);
            assert!((dot.x - grain.x).abs() < 1e-9 && (dot.y - grain.y).abs() < 1e-9);
            assert!((dot.alpha - 1.0).abs() < 1e-9 && dot.heat.abs() < 1e-9);
        }
    }

    #[test]
    fn the_word_strikes_in_left_to_right_and_every_grain_comes_home() {
        let grains = grains();
        let at = |age: f64| Moment { age, ..moving() };
        for grain in &grains {
            assert!(grain.at(&at(0.0)).alpha.abs() < 1e-9, "nothing shows yet");
            let mut last = f64::INFINITY;
            for step in 0..=200 {
                let dot = grain.at(&at(STRIKE * f64::from(step) / 200.0));
                let off = (dot.x - grain.x).hypot(dot.y - grain.y);
                assert!(off <= last + 1e-9, "always towards home");
                assert!(strays(&dot) < REACH, "inside what is redrawn");
                assert!(dot.y <= grain.y + 1e-9, "from above, as a strike falls");
                last = off;
            }
            let home = grain.at(&at(STRIKE));
            assert!((home.x - grain.x).abs() < 1e-6 && (home.y - grain.y).abs() < 1e-6);
            assert!(home.heat < 0.01, "cooled: {}", home.heat);
        }
        // Part way, the T is down and the p is not yet.
        let part = at(SPREAD / 2.0 + JITTER);
        let (left, right) = (grains[0], grains[grains.len() - 1]);
        assert!(left.across < 0.1 && right.across > 0.7);
        assert!(left.at(&part).alpha > right.at(&part).alpha);
    }

    #[test]
    fn a_grain_lands_hot_and_cools() {
        let grain = grains()[0];
        let land = SPREAD * grain.across + JITTER * grain.a + FALL;
        let heat = |age: f64| grain.at(&Moment { age, ..moving() }).heat;
        assert!(heat(land) > 0.99);
        assert!(heat(land + COOL) < heat(land) && heat(land + COOL) > heat(land + 3.0 * COOL));
    }

    #[test]
    fn the_word_bursts_outwards_and_is_gone() {
        for grain in grains() {
            let whole = grain.at(&Moment {
                gone: 0.0,
                ..moving()
            });
            assert!((whole.x - grain.x).abs() < 1e-9 && (whole.y - grain.y).abs() < 1e-9);
            let mut last = 0.0;
            for step in 1..=20 {
                let gone = f64::from(step) / 20.0;
                let dot = grain.at(&Moment { gone, ..moving() });
                let off = (dot.x - grain.x).hypot(dot.y - grain.y);
                assert!(off > last, "always outwards");
                assert!(strays(&dot) < REACH);
                last = off;
            }
            assert!(last >= 36.0, "a real burst: {last}");
            assert!(
                grain
                    .at(&Moment {
                        gone: 1.0,
                        ..moving()
                    })
                    .alpha
                    .abs()
                    < 1e-9
            );
        }
    }

    #[test]
    fn the_glint_crosses_the_word_and_rests_off_it() {
        let corners = [
            (-100.0, -50.0),
            (100.0, 50.0),
            (-100.0, 50.0),
            (100.0, -50.0),
        ];
        for (x, y) in corners {
            assert!(glint(x, y, 0.0) < 0.001, "starts off the word");
            assert!(glint(x, y, 0.999) < 0.001, "ends off it");
            assert!(glint(x, y, 1.5).abs() < f64::EPSILON, "nowhere at rest");
        }
        // The middle of the word is lit at the middle of the trip, and only then.
        assert!(glint(0.0, 0.0, 0.5) > 0.99);
        assert!(glint(0.0, 0.0, 0.3) < 0.05 && glint(0.0, 0.0, 0.7) < 0.05);
        // It leans as the bolt does: higher up, it is further along.
        assert!(glint(SLANT * 20.0, -20.0, 0.5) > 0.99);
    }

    #[test]
    fn the_glint_comes_round_sooner_while_a_page_loads() {
        let round = |busy: f64| {
            let (mut sweep, mut seconds) = (0.0_f64, 0.0_f64);
            loop {
                let next = sweep_on(sweep, 1.0 / 120.0, busy);
                seconds += 1.0 / 120.0;
                if next < sweep {
                    return seconds;
                }
                assert!((0.0..2.0).contains(&next));
                sweep = next;
            }
        };
        let (calm, busy) = (round(0.0), round(1.0));
        assert!((calm - 7.0).abs() < 0.1, "{calm}");
        assert!((busy - 1.15).abs() < 0.1, "{busy}");
    }

    #[test]
    fn grains_step_aside_from_the_pointer_and_only_near_it() {
        let pointer = (10.0, -6.0);
        assert_eq!(push(60.0, 0.0, pointer, 1.0), (0.0, 0.0, 0.0), "too far");
        assert_eq!(
            push(12.0, -6.0, pointer, 0.0),
            (0.0, 0.0, 0.0),
            "no pointer"
        );
        let (dx, dy, touch) = push(20.0, -6.0, pointer, 1.0);
        assert!(
            dx > 0.0 && dy.abs() < 1e-9 && touch > 0.0,
            "straight away from it"
        );
        let (closer, ..) = push(14.0, -6.0, pointer, 1.0);
        assert!(closer > dx && closer <= SHOVE);
        let (on_x, on_y, on) = push(10.0, -6.0, pointer, 1.0);
        assert!(on_x.abs() < 1e-9 && (on_y + SHOVE).abs() < 1e-9 && (on - 1.0).abs() < 1e-9);
    }

    #[test]
    fn motes_stay_near_the_word_and_come_and_go_unseen() {
        for k in 0..MOTES {
            for step in 0..400 {
                let dot = mote(k, f64::from(step) * 0.05, 1.0);
                assert!(strays(&dot) < REACH, "mote {k}: {dot:?}");
                assert!((0.0..0.75).contains(&dot.alpha), "faint: {}", dot.alpha);
                assert!((1..TONES).contains(&dot.tone));
            }
        }
        // A trip ends and the next begins out of sight: no mote pops.
        let wrap = (1.0 - noise(0, 12)) * (5.5 + 5.0 * noise(0, 11));
        assert!(mote(0, wrap - 1e-4, 0.0).alpha < 0.001);
        assert!(mote(0, wrap + 1e-4, 0.0).alpha < 0.001);
    }
}
