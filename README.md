<p align="center">
  <img src="docs/icon.png" width="128" height="128" alt="Tap app icon">
</p>

<h1 align="center">Tap</h1>

[![CI](https://github.com/timwuhaotian/tap/actions/workflows/ci.yml/badge.svg)](https://github.com/timwuhaotian/tap/actions/workflows/ci.yml)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)
![macOS 14+ · Apple silicon](https://img.shields.io/badge/macOS-14%2B%20%C2%B7%20Apple%20silicon-lightgrey)

Tap is a free, open-source web browser for macOS, written in Rust. Pages run on
the system WebKit — Safari's engine, already inside every Mac — so there's no
second browser engine to download, update and keep in memory. It's about 3 MB
installed, blocks ads and trackers, collects nothing, and coding agents can
drive it from the terminal.

Tap is a port of [Search](https://github.com/driceroland/Search), an MIT-licensed Swift
browser by Office Commun. Search's behaviour is the specification. Tap rewrites all of
it in Rust (AppKit and WebKit through [`objc2`](https://github.com/madsmtm/objc2)),
with its own name and icon, and with fixes of its own.

> **Status: early.** Tap browses well and can be your Mac's browser, but much of
> Search isn't in yet (below). It updates itself; if yours never offers an update,
> download it once more. [`docs/PLAN.md`](docs/PLAN.md) is the plan; its parity tracker
> shows where each part stands.

**Download:** [`Tap-arm64.dmg`](https://github.com/timwuhaotian/tap/raw/main/releases/Tap-arm64.dmg)
· macOS 14 or later · Apple silicon · signed and notarized by Apple

## What it does now

- **One field** for addresses and searches. It suggests your visited pages by host,
  path or query, with a grey ending after the caret when it can finish an address.
  Tab or → takes the ending; ↓ and ↑ walk the suggestions into the field (↑ back
  to the top restores what you typed); Return opens the suggestion you land on.
  Pinyin and kana are left alone while an input method is composing. Return keeps the
  address you entered even if the page redirects or is still loading. Typing updates
  only the layouts, completions and suggestion cards that actually changed.
- **Tabs across the top**, with the traffic lights in the row: ⌘T, ⌘W, ⇧⌘T, ⌃Tab,
  ⌘1–⌘9, links opened behind the page with ⌘-click, and a × on tabs wide enough to
  show it. The active tab glides wider to keep its × in a crowded row, its title and
  × fading in as it goes, even while editing. ⌘-click also opens links from frames and
  `target=_blank` links in new tabs, with ⇧ choosing the foreground. Each tab's site icon moves with it, from
  the middle of a narrow tab to beside its title (including sites whose only icon is
  an SVG); blank cached icons are fetched again. However many tabs
  there are they narrow to fit the row, as in Chrome, and never scroll.
- **An address bar** under the tabs, with back, forward and reload on its left: the
  page's address, a lock or a "Not secure" warning, the certificate a click away, and
  the load's progress as a line that glides forward and fades once the page is in.
  Hold Back or Forward for one second (or right-click it) for the pages that way,
  nearest first; drag to a page and release to go straight there. The list hides on
  release. Settings can hide it. ⇧⌘R hard-reloads the page after clearing the cache.
- **Shield blocks ads and trackers per site**: pausing it on one site or YouTube
  subdomain leaves other open pages protected. Dusk turns off completely when disabled;
  turning middle-button autoscroll off stops the active scroll.
- **A star in the address bar** keeps the page you are on, or lets it go (⇧⌘B), and
  the list beside it says what is kept and takes you there. A folder that came from
  another browser is kept too, with its places under it.
- **Tab groups** in colours of their own: a group's name heads its tabs on a chip of
  its colour (right-click it to choose another), and a click folds it away or opens it.
- **Pick several tabs** with ⌘-click or ⇧-click: ⌘C copies their addresses, one to a
  line, ⌘W closes them, and a drag moves them together. Drag a tab to reorder it, onto
  another group to join it, or a group by its name; everything in the row glides where
  it goes, and a press anywhere in a tab's column takes the tab, not the window — the
  window itself is moved only by the row's empty ends, and a double click there zooms
  it to the screen and back. Tabs and address suggestions
  move on gentle springs, hover highlights fade in and out, and a pressed tab sinks
  and springs back, with less motion when your Mac asks for it.
- **Right-click a tab** for a new tab to its right, to move it into a group (or a new
  one), rename it, duplicate, copy its details, put it to sleep, or reopen a closed
  one; right-click a group's name to rename, fold, ungroup or close it. Right-click the
  empty tab row to reopen a closed tab.
- **Videos go full screen** from their player's own button, with Tap's window in
  full screen or not, and Esc twice brings them back when Settings asks for it.
- **Settings** (⌘,), laid out as Search's, with only the settings that work — 56
  rows (Search's 81, less translation, plus the address bar's): where new tabs go, what closing one lands on, background links that wait,
  closing tabs you leave alone, a fresh window at launch, sleeping tabs, the search
  engine (with suggestions and site shortcuts), "settings" or "new tab" typed in the
  field, asking where to save, videos that wait for a click, page zoom, light or dark
  (and pages that stay light, darkened), downloads, default browser, clearing data,
  updates. Blocking ads and trackers, reading mode, the floating video,
  120 Hz pages, middle-button scrolling and the tab bar's icons, reading progress
  and ⌘ numbers are all in there too.
- **Bring things over**: Settings › General › Bring Over imports passwords, bookmarks,
  history and open tabs from Chrome on this Mac. Tap imports from the same Chromium
  profile you previewed. macOS asks for Chrome's keychain key to import passwords.
  Safari requires an exported browsing-data ZIP; Tap imports its
  supported passwords, bookmarks and history, but not open tabs. Safari exports may
  contain passwords in plain text: delete the file when you no longer need it. File…
  also takes a passwords CSV or a Tap profile backup.
- **Passwords**, Search's way, in the macOS keychain under Tap's name: a login page
  fills itself in with the newest account kept for the site, and the accounts hang
  from a sign-in box you click into, one click switching to another; after a
  sign-in that took, Tap offers to save or update the password, the offer hanging
  at the top of the page where you cannot miss it (or never ask on that site).
  Sign-in detection avoids unnecessary input scans as pages change, and account
  lookups leave the main thread. A page sent
  over plain http is only ever offered what was kept from one.
- **Your profile on your other Mac.** File › Export Tap Profile… writes one offline
  file of your tabs and their groups, history, bookmarks and settings, and offers it to
  AirDrop; open it on the other Mac and it all comes in, groups folded or open as they
  were. Sign-ins, passwords and cookies never go in the file.
- **It updates itself**: checked against Apple's notarization and the developer's
  signature, then it asks — with the new version's changelog to read — and updates
  at once, or when Tap quits if you say Later.
- **Tabs come back** where you left them, and cost nothing until you look at them.
- **Tabs you aren't using sleep** after half an hour and give their memory back; they
  wake on the same page, with Back and the scroll position. Never a tab playing sound,
  on a call, downloading or holding something you typed. A rich-text draft keeps the
  tab awake even after you click outside the editor. Every frame is checked, and a
  failed check keeps the tab awake.
- **Find on page** (⌘F) with a live "3 of 17", Match Case and Whole Words. Moving
  between matches updates only the current highlight.
- **Downloads** into Downloads, under their own names; the door in the tab row fills
  a ring as they come in (turning while a file says no size), says when one failed
  and why, including a failure before a save location is chosen, and each file carries its own progress bar in the Finder. Click the door
  (or press ⇧⌘J) for a card of what came down: the files coming in, with their bars
  and their bytes and a cross to stop one, and the ones that came, newest first. A
  file you asked for flies from your pointer to the door, and the door takes it.
- **Pages can ask**: alerts, confirms, prompts, file uploads and site sign-ins, each
  titled with the site that asks.
- **It can be your browser.** Choose Tap under System Settings › Desktop & Dock ›
  Default web browser; links from other apps open in it, and so do HTML files.
- **New tabs pile up.** +/⌘T always opens a fresh blank tab instead of reusing the
  blank one in front; a blank tab shows Tap's name in particles that strike into
  place, and stays cheap with no web view. While a tab's first page loads, light runs
  through the word with the site's name under it, and the word bursts apart as the
  page arrives, instead of flashing an empty white page.
- **A click on any tab lands in the field**, its address selected and ready to type.
- **Coding agents browse with it.** Tap puts a `tap` command in `~/.local/bin` and a
  skill where Claude Code, Codex, Gemini and opencode look, so an agent on this Mac
  reaches for Tap when a task needs a browser: `tap open`, `tap snapshot` (the page's
  controls, each with a ref and its rectangle, shadow roots and iframes included),
  `tap click`, `tap fill`, `tap press`, `tap text`, `tap eval` (promises awaited,
  inside an iframe with `--frame`), `tap console`, `tap front` (show Tap on that tab),
  `tap screenshot` (the page as a PNG), `tap window` and `tap layout` (where the window
  and its controls are, for screen-driven agents). Its tabs open
  behind yours,
  with your sign-ins. Settings › Let agents use Tap turns it off and takes the
  command and skill away.
- **Point an agent at a page.** Right-click a tab or a page for Copy Tab Details: the
  tab's id for `tap` (it lasts across restarts), its address, state and HTTP status,
  and what the page says of itself, to paste into an agent. Right-click anything on a
  page for Copy Element Details: its selector, box, style and markup. `tap info` gives
  an agent the same. Right-click a page for Console: what its scripts threw.
- **Share and copy a page** from its right-click menu or the Edit and File menus:
  Copy Page as Image (the whole page, scrolled-out parts and all) or as Markdown (the
  article with its headings, lists, links, code and tables, ready for notes or an AI
  chat); Copy as Markdown Link (it pastes as a linked title in Mail, Notes or Slack);
  Copy Clean Link (⌥⇧⌘C, and under Copy Link on any link) without tracking tags
  like `utm_` and `fbclid`; Copy Link to Highlight, a link that opens on the words
  selected (in an embedded frame or a text box too); Share… to AirDrop, Messages, Mail or Notes; and Show QR Code, to open the
  page on a phone.
- **Web Inspector** (View menu, ⌥⌘I): WebKit's own developer tools on the page in
  front — elements, sources, network and timelines — with its console on ⌥⌘J,
  element picking on ⌥⌘C, and Inspect Element in a page's right-click menu.
  Safari's Develop menu attaches to a Tap page too.
- **A page that keeps crashing stops reloading itself** and says so
  ([#849](https://github.com/driceroland/Search/pull/849)).
- **Nothing phones home.** No account, no sync, no telemetry. The only requests Tap
  makes on its own are the pages you open, their icons, and a look at this
  repository's `releases/latest.toml` every six hours for an update (Settings › About
  turns that off).

## Still to come

Everything else Search does, including:

- Bookmarks, the History page, private windows, and tabs down the side, pinned tabs,
  dragging a tab out of its group or out of the window, Spaces and profiles, two pages side by side, peeking at
  a link and the small window for links from other apps.
- **Hiding any element for good**, and Search's fuller dark-pages engine (Tap darkens a
  light page's colours; it doesn't sample the page as Search does).
- **A Passwords page** of Tap's own (Settings › Passwords › Open… shows them in
  Keychain Access meanwhile), **passkeys**, Apple's Passwords app under the sign-in
  box, and **Chrome extensions** on WebKit's own extension engine.
- **Extensions** imported from another browser.

## Tap vs the rest

| | Tap | Safari | Chrome | Orion | Search |
|---|---|---|---|---|---|
| Engine | System WebKit | System WebKit | Bundled Blink | System WebKit | System WebKit |
| Open source | MIT | Engine only | Engine only | No | MIT |
| Blocks ads and trackers, built in | Yes | Via extensions | Limited | Yes | Yes |
| Driven by coding agents (`tap` CLI) | Yes | No | No | No | No |
| Written in | Rust | C++ | C++ | Swift | Swift |
| macOS-native UI | Yes | Yes | No | Yes | Yes |

## FAQ

**Is Tap free and open source?**
Yes. Tap is MIT-licensed; the source is this repository. No account, no paywall,
no feature flags.

**How big is Tap?**
About a 1.6 MB download and 3 MB installed. WebKit ships with macOS, so
Tap carries no engine — just the browser.

**How is Tap different from Search?**
Tap is a Rust rewrite of [Search](https://github.com/driceroland/Search), a
Swift browser by Office Commun. Search's behaviour is the specification; Tap adds
its own fixes (agent control, input-method fixes) and drops page translation,
which needs a Swift-only Apple API.

**How is Tap different from Safari?**
Same engine, so pages render identically — but Tap is open source, blocks ads and
trackers out of the box, and can be driven by coding agents from the terminal.

**Can AI coding agents use Tap?**
Yes. Tap installs a `tap` command (`open`, `snapshot`, `click`, `fill`, `press`,
`text`, `eval`, `console`, `front`, `screenshot`, `window`, `layout`, `back`,
`forward`, `reload`, `command`, `field`, `downloads`, `dialog`) and a skill for Claude
Code, Codex, Gemini and opencode. Agent tabs open behind yours, with your sign-ins.
Settings turns it off.

**Does Tap collect data or sync?**
Neither. No account, no sync, no telemetry. The only request Tap makes on its own
is an update check every six hours (Settings › About turns that off).

**How do I install Tap?**
macOS 14 or later on Apple silicon: download the DMG above, drag Tap to
/Applications. It's signed and notarized by Apple.

**What's missing?**
Much of Search isn't ported yet (above). [`docs/PLAN.md`](docs/PLAN.md) tracks
parity part by part.

## Building

You need a Mac with Apple silicon, Xcode, and Rust 1.94 or later:

```sh
cargo run -p tap-app          # debug build, straight from the tree
scripts/bundle.sh debug       # or a Tap.app in target/debug (graphite icon)
cargo xtask icon              # redraw the icon PNGs from packaging/icon.svg
```

A build you make yourself is signed ad hoc, so it runs only on your own Mac.

## Contributing

Issues and pull requests are welcome; see [CONTRIBUTING.md](CONTRIBUTING.md). Found a
security problem? Report it privately, as [SECURITY.md](SECURITY.md) explains.

## License

MIT; see [LICENSE](LICENSE). Tap includes work from Search, © 2026 Office Commun, under
the same license. "Search" and its icon belong to Office Commun; Tap uses neither.
