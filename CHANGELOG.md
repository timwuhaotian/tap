# Changelog

Notable changes to Tap. The download is always the latest build
([`Tap-arm64.dmg`](https://github.com/timwuhaotian/tap/raw/main/releases/Tap-arm64.dmg));
the versions below are how we track releases, and match `Cargo.toml` and the app's
Info.plist.

## Unreleased

## 0.3.32 — 2026-12-31

### Added

- `tap front [<id>] [--fit [<px>]] [--still]` activates Tap (waiting until it is
  actually in front) and shows the tab, optionally fitting the window so a 1280-wide
  screenshot is 1:1 and putting animations in place at once.
- `tap screenshot <id> [<path>]` writes the whole page as a PNG, without Screen
  Recording and without the tab being in front.
- `tap window` and `tap layout` report the window's screen frame, the page's
  rectangle in the window, scale and zoom, and every drawn control (helm, star,
  bookmarks, downloads, field, tabs, groups, plus) in window points.
- `tap snapshot --json` carries each control's `rect` (CSS pixels) and the page's
  `viewport`; headless agents can now map controls to coordinates.
- `tap back <id>`, `tap forward <id>`, `tap reload <id>`, `tap command <name>`,
  `tap field <text> [--go]`, `tap downloads`, `tap dialog [accept|dismiss] [<text>]`
  and `tap bench '<json>'` expose the native bench verbs already in Tap.
- Tap's drawn chrome exposes accessibility elements: each tab as a pressable radio
  button (title, URL help, selected state), group headings, the New Tab button and
  the address as an editable text field; chrome buttons get explicit accessibility
  labels.
- `TapPageView` accepts the first mouse click, so a click on a page in an inactive
  Tap window lands instead of only activating it.
- The agent skill documents driving Tap by screen (Skydive): `tap front`, `tap
  screenshot`, `tap window`/`layout`, the first-screenshot handoff and dialog sheets.

## 0.3.31 — 2026-12-30

### Fixed

- Addresses submitted with Return are kept in history immediately, including addresses
  that redirect; finishing the page no longer counts the same visit twice.

## 0.3.30 — 2026-12-30

### Fixed

- Holding Back or Forward now opens the history list after one second while the
  button is still pressed. Drag to a page and release to choose it; the list hides
  on mouseup.

## 0.3.29 — 2026-12-30

### Added

- Holding Back or Forward opens a list of the pages that way, nearest first, each
  with its site icon and its full address on hover. Pick one to go straight there.
  Right-clicking the button opens the same list.

## 0.3.28 — 2026-12-26

### Fixed

- A rich-text draft keeps its tab from sleeping or closing automatically even
  after you click out of the editor.
- Addresses with another URL in the path, query or fragment now open as pages
  instead of searches. Tap looks for a scheme only at the start of the address.
- Closing a group that contains every tab leaves the window open on a new tab
  without waking the tabs in the group.
- Tap cancels a site icon download as soon as the server reports a size over
  1,000,000 bytes or the incoming data exceeds that limit.
- The import preview and the import itself now use the same Chromium profile
  folder, even if you switch profiles in the other browser between the two.

### Performance

- Tap checks for duplicate URLs faster when merging bookmarks and keeps them
  in the same order. In a local debug build, merging 8,000 incoming bookmarks
  with 8,000 existing ones (50% overlap) took a median of 31 ms, down from
  398 ms. These times cover the merge alone, not the whole import.

## 0.3.27 — 2026-12-24

### Fixed

- Walking suggestions with ↓ and ↑ now fills the highlighted match's address into
  the address field as you move. ↑ above the first suggestion restores what you
  typed, and the next keystroke replaces the filled address.

## 0.3.26 — 2026-12-02

### Performance

- Typing no longer reapplies unchanged field, autocomplete and suggestion layouts.
  The grey ending is set only when its words change, and search suggestions redraw
  only for new words, a changed engine label or a reopened card.

## 0.3.25 — 2026-12-02

### Performance

- Redraws follow what each view shows: keystrokes and a load's progress no longer
  repaint every tab and the whole address bar, and a load's line redraws only its
  own foot. Typing and page loads on a 12-tab window cost about what they did on
  one tab.
- The blank tab's word costs about half its idle CPU: redrawn 21 times a second at
  rest, its dots filled without a colour object each, the site's name measured only
  when it changes, and no frames while Tap is hidden or in the background.
- The floating video's watcher and the icons index left the main thread's clock
  work: tab changes push it, and the icons index encodes on the disk writer. The
  console and the downloads card stop re-formatting on every message and every
  draw.

## 0.3.24 — 2026-11-30

### Fixed

- Sleeping or closing a tab now protects edited input in every frame, and keeps the
  tab awake whenever the check itself fails. A floating video returned in the
  background no longer leaves its page above the tab selected later.
- Shield's per-site pauses no longer change other open pages; pausing one YouTube
  subdomain leaves the rest of YouTube blocked. Native popup windows are released
  when their close button is used.
- Hard reload waits for WebKit's cache removal to finish. A cancelled navigation or
  a WebContent process ending invalidates the old reload instead of reloading later.
- ⌘-click opens links from frames and `target=_blank` links in new tabs, with ⇧
  choosing the foreground. Windows opened from a page use the current autoplay and
  privacy settings.
- Background notification requests no longer open an application-modal alert.
  Turning Dusk off stays off; turning autoscroll off stops the active scroll loop.
- A hard reload keeps another open page's shared favicon. Early download failures are
  recorded and shown, while cancelling a save panel stays silent.
- Old agent snapshots and old sign-in queries can no longer change a newer page.
  Sign-in reads use generation IDs that survive sleeping and waking the same tab.
- Crowded tab rows keep room for the active tab and editing field; the live pill no
  longer jumps when another tab is selected mid-glide.

### Performance

- A stalled load stops requesting animation frames once its line is visually still;
  a completed load still fades away. The tab row no longer runs an idle 20 Hz timer.
- Foot-only address-bar frames reuse the last address and security state instead of
  rebuilding them and the unseen capsule.
- Reader article detection, page-find navigation, password-form observation and
  multi-tab dragging avoid repeated scans and highlights.
- Clean browser notifications skip the tab scan; session writes keep one pending
  snapshot per file and cannot wait forever if the writer thread is unavailable.
- History is pruned in memory as well as on disk. Sign-in Keychain reads leave the
  main thread, and console messages are batched into one render per run-loop turn.

## 0.3.23 — 2026-11-29

### Fixed

- The app icon's dark plate is a smooth gradient again; in 0.3.22 it showed as three
  diagonal bands.

## 0.3.22 — 2026-11-29

### Changed

- **A new tab shows Tap's name in particles**: a few hundred small squares strike into
  place along the T's lightning bolt, a glint crosses them now and then, embers drift
  up around the word, and the squares step aside from the pointer. It replaces the
  small ripple mark.
- **A livelier wait for a page**: while a tab's first page loads, light runs through
  the word over and over; when the page arrives the word bursts apart and the page
  comes up through it.
- **A new icon**: the same lightning-bolt T, drawn in the same squares, glowing amber
  to red on a dark plate.
- With Reduce Motion on, the word is shown still.

## 0.3.21 — 2026-11-28

### Changed

- **Copy Link to Highlight works in frames and text fields**: words selected inside an
  embedded frame copy a link to that frame's page; words in a text box copy a link
  that opens on them, or at least on the box.

## 0.3.20 — 2026-11-28

### Added

- **Copy Page as Markdown**: right-click a page to copy its article as Markdown —
  headings, lists, links, pictures, code and tables, under its title and address.
- **Copy as Markdown Link**: `[title](address)` as text, and a linked title in apps
  that paste rich text.
- **Copy Clean Link** (⌥⇧⌘C, and under Copy Link on a link): the address without
  tracking tags such as `utm_`, `fbclid` and `gclid`.
- **Copy Link to Highlight** (Edit menu, and the page menu where macOS has no such item of
  its own): a link that opens the page on the words you selected.
- **Share…** (File menu, and Share Page… on a page): AirDrop, Messages, Mail, Notes
  and more.
- **Show QR Code**: the page's clean link as a code to scan with a phone.

## 0.3.19 — 2026-11-27

### Changed

- **Tabs narrow to fit, never scroll**: however many tabs are open, they shrink to
  share the row, as in Chrome, instead of scrolling sideways. The tab you are on
  keeps room for its ×; a tab too thin for its icon shows only its pill.

## 0.3.18 — 2026-11-25

### Added

- **Copy Page as Image**: right-click a page to copy the whole page — everything you'd
  scroll to, not just what's on screen — to the clipboard as a picture.

## 0.3.17 — 2026-11-24

### Fixed

- Switching tabs while a video leaves full screen no longer lets WebKit cover the selected page.
- Back and Forward no longer leave a previous load error covering a page that opened successfully.
- Dragging a tab over the pinned `+` or window controls no longer drops it into a hidden group.
- The Downloads button keeps showing active progress when another download's status expires.
- Long hostnames no longer hide bookmark titles.
- Re-importing Chromium bookmarks reuses Other and Mobile folders created by this version.

## 0.3.16 — 2026-11-20

### Fixed

- **⇧⌘R hard reloads again**: the reader port had claimed ⇧⌘R for reading mode in a
  key monitor that swallowed the key before the View menu could see it, so
  `Reload Page From Origin` never fired. Reading mode now rides on ⌥⌘R, and ⇧⌘R
  reloads the page from its origin as documented.
- **⇧⌘R also clears the caches**: a hard reload now drops every cache WebKit
  keeps — disk and memory caches (the page, its files, its favicon), the fetch
  cache service workers write to, and the offline application cache — and drops
  Tap's kept icon for the page so it is fetched again. Icon fetches bypass the
  shared session cache. Cookies and stored page data stay as they are.

## 0.3.15 — 2026-11-20

### Fixed

- **Picking a saved login replaces what is already in the field**: clicking a
  stored account now overwrites the username as well as the password. It used
  to leave an autofilled name in place and only change the password, so the
  pair sent no longer matched.
- **The saved-accounts list hangs from the field it belongs to**: its position
  was worked out with the page's top-left offset read as AppKit's bottom-left
  one, so the list landed mirrored from where the caret was, and it ignored
  pinch zoom. It now flips the offset into the web view's own space and
  scales by page zoom and magnification, as the Inspect Element anchor does.

## 0.3.14 — 2026-11-19

### Fixed

- **⌘R refreshes a page whose first load failed**: a page that never committed (its
  dev server was down when it was asked for) sits on about:blank, where a plain
  reload does nothing. ⌘R now asks for the address afresh in that case, as pressing
  Enter in the address bar did.

## 0.3.13 — 2026-11-19

### Fixed

- **Tabs past the edge of the window are reachable**: tabs shrink as before, and
  once they are at their narrowest the row scrolls sideways under a trackpad
  swipe or wheel, with the + pinned. A tab you switch to is scrolled into view;
  afterwards the row stays where you put it.

## 0.3.12 — 2026-11-19

### Fixed

- **A tab keeps one favicon while its width changes**: the icon moves from the middle
  of a narrow tab to its place beside the title; only the title and × crossfade, so
  expanding and collapsing no longer show two icons.

## 0.3.11 — 2026-11-15

### Fixed

- **A tab's title and × fade in as it widens**, and out as it narrows, instead of
  appearing all at once when it has room.

## 0.3.10 — 2026-11-15

### Fixed

- **A narrow tab opens smoothly when you pick it**: in a crowded row, the tab you
  click glides wider to show its title and ×, and the one you left narrows back, on
  the same spring as the rest of the row, instead of jumping.

## 0.3.9 — 2026-11-14

### Added

- **Hard reload** (⇧⌘R) reloads the current page from its origin instead of relying on cached content.

## 0.3.8 — 2026-11-12

### Added

- **A star in the address bar** keeps the page you are on, or lets it go. It fills
  when the page is kept, and it is dim where there is nothing to keep.
- **A list of what is kept**, beside the star: a card under the chrome with the
  places in the order the file keeps them, a folder's places under it, and a click
  that goes there. ⇧⌘B keeps the page in front.
- **A card of what came down**, under the downloads door (⇧⌘J): the files coming in,
  each with its name, its bar, its bytes and a cross to stop it; the ones that came,
  newest first, with the file's name and when it did, and a failed one with the
  reason. The foot says where the files land and opens the folder.
- **A file flies to the downloads door**: a download you asked for starts at your
  pointer, shrinks and fades on its way, and the door bounces when it lands. Less
  motion when your Mac asks for it.

### Changed

- The downloads door opens the card of what came down instead of the folder, which
  the card's foot still opens.

## 0.3.7 — 2026-11-10

### Fixed

- **The active tab keeps its close button in a crowded row**: it widens to make
  room for the ×, and an overflowing row moves to bring it into view. The button
  also stays available while editing the address.

## 0.3.6 — 2026-11-10

### Added

- **A close button on every tab**: the × used to appear only on the tab you were on and
  on the one under the pointer, which left closing a tab to ⌘W. Every tab wide enough
  to show its title now wears one at rest, and a click on it closes that tab. A row
  too crowded for titles has no room for a cross either; the tab you're on keeps its
  cross as before, and the field still stands in its place while you type an address.

## 0.3.5 — 2026-11-10

### Fixed

- **The save-password prompt moved to where the eye is**: it used to sit as a small
  pill at the page's bottom corner and went unseen. It now hangs top-centre under
  the address bar, with a key icon and a filled accent Save/Update button (white
  title — a push button's content tint leaves its title black, which read badly
  on blue). No Return key equivalent: one would fire window-wide and steal the
  page's own key.

## 0.3.4 — 2026-11-09

### Fixed

- **⌘R reloads again**: 0.3.3's menu validation wrongly needed a page *loading*
  for Reload, so View › Reload Page sat disabled on every idle page and its key
equivalent never fired. Reload is now enabled whenever the front tab holds a
real page (blank tabs and Tap's own pages still have nothing to reload); Stop
stays loading-only.

## 0.3.3 — 2026-11-08

### Fixed

- **Esc in a field stays Esc in full screen**: the first Escape while the address or
  find field is editing is its own again — it closes the edit, instead of raising the
  "Press Esc again to leave full screen" reminder (a field edits through its field
  editor, which the full-screen monitor now recognises).
- **Settings fits its smallest window**: the column no longer clamps to 360 points
  when the window can't hold it, so nothing is clipped at the minimum width.
- **Settings names itself for VoiceOver**: every switch, menu and segment control
  carries its row's title; the find field has a label; the little "more" mark is no
  longer a dead button; the "already default browser" checkmark says what it is.
- **The find bar's count is never cut off**: "No matches", "1 000 of 1 000+" and the
  rest grow left over the field's empty space instead of being clipped at 48 points.
- **The downloads ring rests under Reduce Motion**: with Reduce Motion on, a file
  that hasn't said its size shows a still arc instead of a spinning one.
- **The floating video's controls read on a light Mac**: the panel is always black,
  so its buttons are now always white, and each carries a label and tooltip (Close,
  Pause, Back to tab) for VoiceOver and the pointer.
- **The address field stays on the address**: resizing the window while editing no
  longer leaves the field drifting off the capsule or the tab's pill.
- **Menu items say what they can do**: Back, Forward, Stop and Reload are disabled
  when there is no history or nothing loading, as macOS menus should be.
- **The console follows a reader, not the other way**: new console lines only pull
  the view down when it was already at the bottom, so scrolling back through older
  lines keeps your place.
- **Settings › About wakes up after an update check**: the Updates row shows "Tap
  x.y.z is ready" without needing the page to rebuild for another reason.
- **The Safari import note is a note, not a failure**: the plaintext-passwords
  warning appears only when passwords were in the file, and no longer as a red "!".

## 0.3.2 — 2026-11-08

### Changed

- **An update asks out loud, and says what is in it**: when the six-hourly check
  stages a new Tap, the update window now opens on its own asking "Update to
  Tap x.y.z?", with the changelog entries for every version it crosses to read
  first. Update & Restart does it at once; Later puts it away (it won't ask
  again for that version, and still installs when Tap quits, as before).

## 0.3.1 — 2026-11-08

### Added

- **New Tab in a tab's right-click menu**: it opens to the right of the tab you
  right-clicked, in front of it, in the same group, with the address field open and
  ready for an address.

### Changed

- **The tab's right-click menu is shorter**: Reload Tab, Copy Address, Copy as
  Markdown Link, Close Tab, Close Other Tabs and Close Tabs to the Right are gone
  (⌘R, ⌘C and ⌘W still do all of it). What is left: New Tab, Move to Group,
  Rename…, Duplicate Tab, Copy Tab Details, Put to Sleep and Reopen Closed Tab.

## 0.3.0 — 2026-11-08

### Changed

- **The page-load path is audited and tightened.** The load's own path was already
  thin; the waste had moved to work repeated per animation frame, big-structure
  clones on every finished page, and shared objects rebuilt as if they were
  per-tab. The load line no longer redraws the whole tab row (each frame of a
  load drew every tab again for pixels AppKit clipped away), History is copied by
  a refcount instead of by three maps of strings, suggestions are ranked as
  borrowed keys and only the winners are built, the one content controller every
  page shares is rebuilt only when something actually moved, Settings waits to be
  shown, a favicon this run kept is reused for another page of the same site, and
  the reading and download relays speak only when what they say has changed.

## 0.2.24 — 2026-11-08

### Added

- **Web Inspector**: WebKit's developer tools on the page in front, from the View
  menu — ⌥⌘I for the inspector, ⌥⌘J for its console, ⌥⌘C to pick an element —
  and Inspect Element in a page's right-click menu.

## 0.2.23 — 2026-11-08

### Fixed

- **Apple Store sign-in and Add to Bag go through**: pages read Tap's window as
  0×0 (`window.outerWidth`/`outerHeight`), which the Apple Store's bot check takes
  for a headless browser; its server then refused the sign-in after the password
  was accepted (the widget sat at Loading) and Add to Bag ended on Page Not Found.
  Pages now see the real window size and position, as in Safari.

## 0.2.22 — 2026-11-07

### Added

- **`tap eval --frame`**: `tap eval <id> --frame <part> '<js>'` runs inside the
  iframe whose address holds `<part>` (`tap text` names a page's frames), in the
  page's own world there, promises awaited. Copy Element Details on an iframe says
  how. An Apple sign-in that sits at Loading can now be read from inside.

## 0.2.21 — 2026-11-07

### Fixed

- **The floating video closes from its own window**: leaving a tab floated its
  video into a borderless panel with no way out but ⇧⌘P or jumping back to
  its tab. A ✕ button now lands the page home and pauses the video, staying
  on the tab in front.

## 0.2.20 — 2026-11-07

### Fixed

- **Apple's sign-in boots again**: the console collector no longer wraps the page's
  `console` methods — a wrapped native is visible in `Function.prototype.toString`,
  and Apple's bot check refused the patched browser, leaving its sign-in widget
  spinning at Loading. The console now only listens, so it reports what scripts
  threw (uncaught errors with stacks, unhandled rejections), not what they logged.

## 0.2.19 — 2026-11-07

### Fixed

- **Agents see into iframes**: `tap snapshot`, `tap click`/`fill`/`press` and
  `tap text` now reach controls and words in cross-origin iframes the main frame
  can't see into — an Apple sign-in, which lives entirely in one, lists its email,
  password and continue controls and can be filled and clicked.

## 0.2.18 — 2026-11-07

### Added

- **A console for every tab**: right-click a page and open Console (or run
  `tap console <id>`) to see what its scripts said and threw — `console` output,
  uncaught errors with their stacks, and unhandled rejections, from every frame.

## 0.2.17 — 2026-11-07

### Fixed

- **Agents see and fill more of the page**: a background tab's snapshot (and every
  agent tab is background) no longer loses its contenteditable and div[role]
  controls to WebKit's zero-width layout, and it reaches into open shadow roots,
  so a web component's buttons and fields can be clicked and filled. A file input
  is labelled `file` and filling it is refused clearly; `tap eval` awaits
  promises in the page's own world, so `fetch` returns its value instead of `{}`.

## 0.2.16 — 2026-11-07

### Added

- **Downloads say what they are doing**: the strip's downloads door fills a ring
  with every running file's bytes together (turning while none says its size),
  shows the arrow down a moment once the last one is in, and a warning with the
  reason when one failed. Each file also carries its own progress bar in the
  Finder while it comes in.

## 0.2.15 — 2026-11-07

### Fixed

- **A second Tap no longer kills the agent channel**: starting another copy (or
  running a build from the tree) used to steal the bench socket and leave every
  `tap` command failing until Tap restarted. A socket someone answers on is now
  left alone, quitting takes only its own socket file away, and Tap-isn't-listening
  says to restart Tap.

## 0.2.14 — 2026-11-07

### Changed

- **Login pages fill themselves in**: opening a site with a saved sign-in puts the
  newest account straight into the form, instead of waiting for a click into the
  box. The accounts still hang from a focused box to switch, and Fill in sign-ins
  off stops it.

## 0.2.13 — 2026-11-07

### Added

- **Copy Tab Details**: right-click a tab, or a page, to copy what lets a coding
  agent find exactly that tab: its id for the `tap` command, its address, state and
  HTTP status, its group and place, and what the page says of itself (language,
  canonical address, description, viewport, scroll, the selected text). An address
  that carries a token or a code is pointed out.
- **Copy Element Details**: right-click anything on a page to copy its selector, box,
  style, text and markup, with the `tap` command that finds it.
- **`tap info <id>`** gives an agent the same details.

### Changed

- **A tab keeps its id across a restart**, so an id you gave an agent still finds
  the same page tomorrow, and a closed tab's id is never given to another.

## 0.2.12 — 2026-11-07

### Fixed

- **Video full-screen buttons work**: a player's full-screen button was often
  refused, most visibly with the window itself in full screen. The tab bar's reading
  progress asked the page how far it was scrolled four times a second, and each ask
  cancelled the click that had just happened, as far as the page could tell. The page
  now reports its own scrolling, as Search's does, and a click stays a click.

## 0.2.11 — 2026-11-07

### Fixed

- **Copying the address keeps its scheme**: ⌘C on the whole address in the field
  copies the full page address with its scheme, rather than the trimmed text
  the field shows.

## 0.2.10 — 2026-11-07

### Added

- **Double-click the tab bar to zoom**: a double click on the empty part of the tab row
  fills the screen with the window and, again, puts it back, as a title bar does. It
  follows the system's title-bar double-click setting (Desktop & Dock).

## 0.2.9 — 2026-11-06

### Changed

- **Smoother page loads**: the address bar's loading line glides forward between
  updates instead of jumping, then runs to the end and fades out.
- **A loading transition instead of a white page**: a tab's first page shows a small
  rippling mark and the site's name, then fades into the page once it arrives.
- **A quieter new tab**: the large drawn instrument is replaced by a small ripple mark.
- **Smoother tabs**: hover highlights and the close button fade in and out, and a
  pressed tab sinks and springs back on the display's frames.

## 0.2.8 — 2026-11-06

### Changed

- **Less work during page loads**: unchanged browser state no longer triggers a window
  update, and sign-in detection avoids unnecessary input scans on changing pages.

## 0.2.7 — 2026-11-06

### Fixed

- **Return uses what you typed**: an inline address ending is only accepted with Tab
  or →; Return still opens a suggestion you explicitly picked.
- **Find visited URLs by their path**: a fragment such as `the-pair` now brings up
  matching pages from history, including matches in query strings.

### Changed

- **Smoother browser chrome**: address suggestions fade in and their selection glides;
  tabs and groups slide gently as they enter or leave. Reduce Motion and the light
  motion setting keep these transitions restrained.

## 0.2.6 — 2026-11-05

### Fixed

- **Missing tab icons**: sites such as platform.qianwenai.com recover from blank
  cached icons, and newly fetched icons no longer disappear while being saved.

## 0.2.5 — 2026-11-05

Sites whose only icon is an SVG now show it in the tab.

- **SVG site icons**: a page declaring only an SVG icon (e.g.
  platform.qianwenai.com) gets its icon drawn in an isolated page-scripts-off view
  and kept like any other icon, instead of leaving the tab blank.

## 0.2.4 — 2026-11-05

Dragging a tab no longer drags the window; the empty row stops opening new tabs.

- **Dragging a tab never moves the window**: the window is unmovable, and only the
  empty ends of the tab row move it, so a press meant for a tab stays a tab press
  wherever in the row it lands. Double-clicking the empty row no longer opens a new
  tab either — the empty row is the titlebar, and a blank tab is still one ⌘T away.

## 0.2.3 — 2026-11-05

Moving tabs stay under the hand; ⌘W closes without surprises; the empty row brings tabs back.

- **Drag a moving tab where you see it**: clicks follow the tab's animated position,
  including the gap beside it, instead of taking its destination for the tab and
  sometimes dragging the window.
- **⌘W closes without surprises**: closing a blank tab beside pins or groups keeps the
  window open; closing the last window quits without the explicit-quit confirmation.
- **Right-click the empty tab row to reopen a closed tab**: Reopen Closed Tab is
  available when there is a closed tab to bring back.

## 0.2.2 — 2026-11-05

Bring things over from Chrome or Safari; the chrome lines up; → completes the address.

- **Import from Chrome or Safari**: Chrome profiles are detected locally; Safari data
  comes from an export ZIP. Tap backups and password CSV files remain supported.
  Search and other browser-specific import sources are no longer offered.
- **The chrome's text and pills line up**: a group's chip is as tall as a tab; the
  address no longer jumps above the lock when you click into it, nor a tab's title
  when it opens for editing; every line of chrome text is centred by one rule.
- **→ completes the address**: with the caret at the end of what you typed, the right
  arrow takes the grey completion, as Tab does; elsewhere it moves the caret.

## 0.2.1 — 2026-11-05

A tab is grabbed anywhere in its column, and dropped on a group joins it.

- **A tab is grabbed anywhere in its column**: above, below or between the pills is
  the tab now, not title bar, so dragging a tab no longer drags the window instead.
- **Drag a tab onto a group to join it**: carried over another group's heading or
  tabs, the group lights up in its colour, and letting go puts the tab (or every picked
  tab) into it beside the tab under the pointer. Let go off the row, over the page, it
  joins nothing; in a crowded row, the end past the + still moves the window.

## 0.2.0 — 2026-11-05

Agents browse with Tap; new tabs pile up behind a quiet instrument; a click on any tab lands in the field.

Chrome refinement, no behaviour change.

- **One card, one pill, one shadow**: every floating card and pill now shares
  `palette`'s radius, hairline and shadow instead of each drawing its own.
- **The live tab reads as a plate**: a hairline edge in both themes, and the
  hovered and picked tabs wear one too.

Chrome polish, no behaviour changes: the tab row's plus always shows, presses land at
once under Reduce Motion, the live tab keeps a hover wash, narrow-tab letters and the
load line read better; address-bar progress shows only while loading; tab-menu
dividers, dimming and the colour tick fixed; Settings rows tint fully, explain
themselves and line up; the find bar's count, clicks, dimming and pitch fixed.

- **New tabs pile up and close**: +/⌘T and the "new tab" field command always open a
  fresh blank tab instead of reusing the blank one in front; the cross on a new tab
  closes it, and closing the only tab when it is already new closes the window.
- **A blank tab draws a quiet instrument**: a small isometric signal-bench behind the
  field — a carriage breathing on a 12 s loop, a dial with a breathing needle, one
  softly lit signal dot. Native drawing, no web view; still under Reduce Motion.

A load stops paying for what didn't change: the page-load path is tightened end to
end, behaviour-preserving (docs/PLAN.md §10 "The page-load path").

- A page that keeps loading no longer rewrites `session.json` on every progress tick;
  the session and history files are encoded on the writer thread, not the main one.
- A page that already wears a fresh site icon (kept under 7 days) isn't probed,
  re-downloaded and redrawn again on every visit, and the PNG is written off the main
  thread.
- The web view's observer reads only the property that moved, instead of all seven
  and calling all five model setters, on each of a load's ticks.
- Progress counts as change only in steps the drawn line can show; the tab row and the
  address bar redraw only when something drawn moved, and the reload/stop symbol and
  the window title are touched only on change.
- The chrome's text style and the address bar's badge image are made once, not on
  every draw.
- History's recency score is worked out once per visit when the file is written, not
  inside the sort's comparator.

Coding agents browse with Tap.

- **A `tap` command** for agents and scripts: open a page behind yours, list its
  controls with refs, click, fill and press on them, read its text. Tap starts in the
  background if it isn't running, and a sleeping tab wakes where it stands to be read.
- **Every agent knows**: Tap keeps the command in `~/.local/bin` and a skill in
  `~/.agents/skills` (and Claude Code's), telling an agent to use Tap when a task needs
  a browser.
- **Settings › Let agents use Tap** is on by default; off takes the command and skill
  away. Only scripts running as you can reach Tap's socket.
- **A click on any tab lands in the field**: clicking any tab — the live one or one
  behind — opens the address bar's field with its address selected; a blank tab opens
  it empty with the cursor in it.

## 0.1.8 — 2026-11-05

Picked tabs close together and move together.

- **Picked tabs close together**: ⌘W, or Close N Tabs in the menu of one of them; one
  ⇧⌘T brings them all back.
- **Picked tabs move together**: drag one of them and the others come along, side by
  side, and stay picked.
- **Picked tabs share a group**: right-click one of them and Move to Group takes
  them all — New Group holds them all, a group is off only when every picked tab
  is already in it, and Remove from Group takes them all out.

## 0.1.7 — 2026-11-04

Pick tabs together, choose a group's colour, and the tab you're on glides.

- **Pick several tabs**: ⌘-click tabs one by one, or ⇧-click for a run of them; then
  **⌘C copies their addresses**, one to a line, ready to paste. Esc or a plain click
  lets them go. Right-click one of them for Copy N Addresses too.
- **Choose a group's colour**: right-click its name, then Color, for any of the nine.
- **The tab you're on** sits on a lifted pill that glides to the next tab you pick.
  With the address bar up, the tab itself stays as it is when clicked.

## 0.1.6 — 2026-11-04

The tab row moves, groups have colours, and there's an address bar.

- **Everything in the tab row moves smoothly**: tabs opening, closing and changing
  places glide on one spring; a group folding slides its tabs back under its name, and
  unfolding brings them out again. Reduce Motion in System Settings turns it off.
- **Drag tabs to reorder them**, within their group (or among the tabs in none), and
  **drag a group by its name** to move the whole group past the others.
- **Groups have colours**, as in Chrome: each new group gets one no other group has,
  its name on a chip of that colour and a line of it under its tabs. Groups brought
  over from Chrome keep the colour they had there.
- **An address bar** under the tabs, with back, forward and reload on its left: the
  page's address with its site in bold, a lock (or a warning on plain http, or a
  slashed lock when a secure page pulls in insecure parts), and the load's progress.
  Click the address (or ⌘L) to type; click the lock to see whether the connection is
  secure and who issued the site's certificate. Settings › Appearance › Show the
  address bar hides it, and the tabs and buttons go back to how they were.
- **A group can be ungrouped or closed** now: right-click its name for Rename Group,
  Collapse/Expand, Ungroup Tabs and Close Group (⇧⌘T brings a closed group back whole).
- **Right-click a tab** for Move to Group (a new group, another one, or out of its
  group), Rename and Put to Sleep, beside what was there.

## 0.1.5 — 2026-11-04

Passwords come over, and Tap fills them in.

- **Bring things over is Search's sheet now** (Settings › General › Bring Over):
  every browser found on this Mac with what it holds counted, the profile to bring
  (the one used last, any other, or all of them), and a switch each for passwords,
  bookmarks, history, and open tabs with their groups. Then Bring them in, and what
  came, line by line.
- **Passwords from Chrome, Arc, Brave, Edge, Dia and the other Chromium browsers**:
  macOS asks once for the browser's keychain key, and every saved password comes into
  the macOS keychain under Tap's name, with the sites it was told never to save.
- **Passwords from Search** come as you use them: Search keeps each one as its own
  keychain item, which macOS hands to another app only after asking, one by one. So
  they're offered under sign-in boxes straight away, and the first time you pick one
  macOS asks for it once; from then on it's Tap's.
- **A passwords CSV** (Chrome, Google Password Manager and others export one) comes in
  through the sheet's File….
- **Filling in sign-ins**: click a sign-in box and the accounts kept for the site hang
  from it; a click fills the name and password in, as typing would. A sign-in that asks
  for the name first gets the name, and its password page the right account first.
- **Saving**: after a sign-in that took, a bar offers to save the password, or update
  it when it changed, or never ask on that site. Settings › Passwords switches both
  on and off.
- **Right-click a tab** for Reload, Duplicate, Copy Address, Copy as Markdown Link,
  Close Tabs to the Right, Close Other Tabs, Close and Reopen Closed Tab; right-click a
  group's heading to collapse or expand it.
- Settings' page list lines up: every icon in one column, every name starting at the
  same place.

## 0.1.4 — 2026-11-04

Bring things over finds the other browsers on this Mac by itself.

- **Settings › General › Bring things over** names what it found (Search, and
  Chrome, Arc, Brave, Edge, Dia, Vivaldi, Opera and the other Chromium
  browsers), and its Bring Over menu lists them. Pick one: Tap says what it has,
  then brings it in when you say so. Nothing in the other browser changes.
- **From a Chromium browser**, from the profile you used last: its open tabs and
  their groups, named and folded as they were
  ([#841](https://github.com/driceroland/Search/pull/841)), its history, and its
  bookmarks, kept in a folder of the browser's name for when Tap shows them.
- **From Search**, straight from its folder, no export needed: its tabs and
  groups, history, bookmarks and settings, as its profile file would bring them.
- Tabs already open in Tap aren't opened again, so bringing the same browser over
  twice adds only what's new. Passwords, cookies and extensions stay behind.
  A profile file still comes in through the same menu (From a Profile File…).

## 0.1.3 — 2026-11-04

Twenty-six more Settings rows work, so Settings now shows 53 of its 81 rows and
every one of them does what it says.

- **Privacy**: Block ads and trackers (a built-in rule list in WebKit's own
  blocker, YouTube's ads included, pausable per site), Prevent cross-site
  tracking as in Safari, and Let sites ask to send notifications (asked in
  Tap's name, the answer kept per site). Forget choices clears what sites were
  allowed or refused.
- **Browsing**: search suggestions from your engine as you type (never for an
  address, never from a private tab), Reading mode (⇧⌘R; a site's own Markdown
  when it has one, following light and dark), the floating video (Tap's window
  or the system's picture in picture, out on its own when you leave the tab or
  Tap), Pages at 120 Hz, Darken pages that stay light, Open sized pop-ups in
  small windows, Press Esc twice to leave full screen, and Scroll with the
  middle button.
- **Tabs and the tab bar**: site icons or letters, how far you've read on the
  tab you're on, tabs that give when pressed, tab numbers while ⌘ is held, the
  address on the tab you're on, New tab in a floating field, Reduce animations
  in Low Power Mode, and the downloads button that stays (and with it the
  Keyboard & Mouse page is back in the rail).
- **Passwords** is back in the rail: Open… opens the macOS Passwords app.
  Saving and filling in Tap itself are still to come.
- **About**: Send Feedback opens a draft with the version in it, and Let a
  script drive Tap now really turns the bench socket off and on (a test run's
  socket stays, as it must).
- A bench answer larger than the socket's buffer (the whole of Settings, for
  one) is no longer cut short: the listening socket is nonblocking so the
  switch can close it, and an accepted one no longer inherits that.

## 0.1.2 — 2026-11-04

Settings you can use, more of Search's tab behaviour, and Search's own profile
brought over.

- **Settings shows only what works.** Every row on it now changes what Tap does, at
  once; rows for what Tap can't do yet are no longer shown (their values are still kept
  and still travel in a profile), and pages with none left (Passwords, Extensions,
  Keyboard & Mouse) are out of the rail. Newly working, as Search has them:
  - Tabs: New tab position (a link from another app beside the tab you're on, at the
    start or at the end; ⌘T's at the end unless Leftmost), Leave a new tab when the
    last tab closes, Closing a tab goes back to the one before, Load background tabs
    when you go to them, Close tabs you leave alone (pinned, named and grouped tabs
    stay; ⇧⌘T brings one back).
  - Start with a fresh window: pins, named tabs and tab groups come back, nothing else.
  - Address bar commands: "settings" or "new tab" alone in the field go there.
  - Ask where to save each file.
  - Videos wait for a click, and Page zoom, where every site starts.
  - Remove click trackers from links (gclid, fbclid and the like; utm_ tags stay) and
    Tell sites not to sell or share your data (Global Privacy Control), on macOS 27.
- The last tab that isn't in a group, closed beside groups, leaves a new tab rather than
  opening a group's page, as in Search.
- A profile file now always lists its spaces, so Search's import (#845) brings its
  tabs in too; before, a profile from a Mac with one space came into Search empty.
- `cargo xtask search-profile <file.tapprofile>` packs Search's own profile on this Mac
  (tabs and groups, history, bookmarks, settings) as a Tap profile file to bring in.

## 0.1.1 — 2026-11-04

Settings, profiles you can carry to your other Mac with their tab groups, and Tap
updates itself from now on (0.1.0 doesn't: download this one by hand).

- **Settings** (Tap › Settings…, ⌘,), in a tab of its own as Search's is: every page,
  group and row of Search's Settings, with a field to find a setting. What Tap does
  already works from there: Search with (and your own engine's address), sleeping tabs,
  light or dark, Confirm before quitting, where downloads go, making Tap the default
  browser, clearing history, cookies or the cache, updates. Rows for what Tap can't do
  yet show what is kept for them, dimmed, and say so. Settings use Search's own names
  and values, so a Search profile's settings read as they are.
- **Export and import a whole profile** as one offline file (Search's
  [#845](https://github.com/driceroland/Search/pull/845) format): File › Export Tap
  Profile… writes a `.tapprofile` and offers it to AirDrop, Mail or Messages; on the
  other Mac, open it (or File › Import Profile…) and its tabs come in with their
  groups, folded or open as they were, along with its history, bookmarks and settings.
  Search's `.searchprofile` files come in the same way. Sign-ins, passwords and cookies
  never go in the file. Spaces, pins and extensions of their own come later; a
  profile's tabs from several spaces come in one after another.
- **Tab groups in the row.** A group's name heads its tabs; click it to fold the group
  to its name (and the tab you're on, if it's one of its own) or open it again. Groups
  come back after a relaunch, and a link opened from a grouped tab stays in the group.
  A narrow tab whose icon hasn't arrived yet shows its first letter.
- **Tap updates itself**, as Kil does: it checks a few seconds after it opens and every
  six hours (Settings › About › Install updates on its own), or when you choose Tap ›
  Check for Updates…. A new version is downloaded and checked (its checksum, Developer
  ID and Apple's notarization) and installs when Tap quits; Restart Now does it at
  once and opens the new Tap.

## 0.1.0 — 2026-11-04

The first release: Tap browses, and can be the Mac's browser. Much of Search is still
to come (docs/PLAN.md, Appendix A); Tap doesn't update itself yet.

- **Tap browses.** One window with Search's row of tabs across the top: the live tab on a
  grey pill, a cross to close, the plus for a new tab, back, forward and reload at the
  far end, and the traffic lights centred in the row. Click the live tab or press ⌘L to
  type an address or a search; ⌘T floats the field over the page and opens a tab only
  when you press Return. ⌘W, ⇧⌘T, ⌃Tab, ⌘1–⌘9, ⌘[ and ⌘] work as in Search. ⌘-click
  opens a link behind the page; a page's new window becomes a tab beside it.
- **The field finishes addresses from your own history**, as Search's does: places you
  have been, ranked by how often and how lately, and a search last when what you typed
  isn't an address. The rest of the best address is drawn grey after the caret, and Tab
  takes it; ↓ and ↑ pick a row, and Return or a click goes there. Nothing is completed
  while an input method is still composing, so pinyin and kana typing are left alone.
  History is kept in Search's own `history.json` format, and never with a password.
- **Pages can ask.** `alert()`, `confirm()` and `prompt()` show the system's sheet, titled
  with the site that asks so a page can't pass its message off as Tap's; file inputs
  open the file panel, naming the site the file goes to; a site behind a name and a
  password asks for them, twice at most. A question from a tab you aren't looking at
  waits until you go to that tab.
- **A tab behind whose page went away** is loaded again when you come back to it, rather
  than in the background.
- **Tabs you aren't using sleep.** A tab left alone for half an hour gives its page back
  and comes back on the same page, with Back and its scroll, when you return to it;
  sooner when macOS is short of memory. Never one on screen, loading, playing sound, on
  a call, downloading, waiting on a question or holding something typed.
- **Find on page.** ⌘F puts a small bar in the page's corner: what you type is found as
  you type it, every match painted and the current one in orange, with "3 of 17" as
  the page counts it. Return and ⌘G go to the next match, ⇧Return and ⇧⌘G to the one
  before; Match Case and Whole Words are under the bar's menu; Esc puts it away and the
  page's own selection back. Search's own page script, run where the page can't see it.
- **Downloads.** A download link, a file the server sends as an attachment, or anything
  WebKit can't show goes into Downloads under its own name, numbered if the name is
  taken; the Downloads stack in the Dock bounces when it arrives. A tab opened only for
  a download closes again.
- **Tap can be your Mac's browser.** It is listed under Desktop & Dock › Default web
  browser; links clicked in other apps open in Tap, in the new tab if one is in front,
  and HTML files open from the Finder. PDFs, pictures and text files offer Tap under
  Open With.
- **Site icons.** Each tab wears its site's icon, the crispest the page declares or its
  `favicon.ico`, kept small beside the history in Search's own `icons/` format so a tab
  brought back from yesterday has its icon before it loads.
- **Tabs come back.** The session is kept in Search's own format, written as it changes
  and when Tap quits; restored tabs cost nothing until you look at them.
- **The bench**, for scripts and tests: Search's socket protocol on a test run
  (`TAP_PROBE`), driven with `scripts/bench`, so Tap's own window can be checked without
  touching anything else on the Mac.
- **A page that keeps crashing stops reloading itself** (Search #849): it is made again
  twice a minute at most, then says "This page kept crashing." with Try Again.
- **The project.** Plan ([`docs/PLAN.md`](docs/PLAN.md)), license, contribution guide,
  code of conduct, security policy, and issue and pull request templates.
- **The icon.** "Bolt T": a heavy T whose stem breaks into a lightning bolt, on a warm
  plate. It is drawn from `packaging/icon.svg` with `cargo xtask icon`; debug builds get a
  graphite plate.
- **The release flow**, as in Kil: `scripts/bundle.sh` and `scripts/release.sh` build,
  sign with Developer ID, notarize and staple locally. CI checks formatting, lints and
  tests, and never builds releases.
