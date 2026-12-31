use block2::RcBlock;
use objc2::{
    MainThreadMarker, MainThreadOnly, define_class, msg_send,
    rc::Retained,
    runtime::{AnyObject, Bool, NSObject},
    sel,
};
use objc2_app_kit::{
    NSAccessibility, NSAutoresizingMaskOptions, NSButton, NSCellImagePosition, NSControl, NSEvent,
    NSEventMask, NSEventTrackingRunLoopMode, NSImage, NSMenu, NSMenuItem, NSResponder, NSView,
};
use objc2_foundation::{NSCopying, NSDate, NSPoint, NSRect, NSSize, NSString};
use objc2_web_kit::WKBackForwardListItem;
use tap_core::{browser::Browser, location};

use crate::{icons, menu::Command, palette, rt, web};

const HOLD: f64 = 1.0;

pub fn button(
    mtm: MainThreadMarker,
    commands: &crate::menu::Commands,
    symbol: &str,
    name: &str,
    command: Command,
) -> Retained<HelmButton> {
    let this = HelmButton::alloc(mtm).set_ivars(());
    // SAFETY: NSButton's designated initialiser.
    let button: Retained<HelmButton> =
        unsafe { msg_send![super(this), initWithFrame: NSRect::ZERO] };
    let image = NSImage::imageWithSystemSymbolName_accessibilityDescription(
        &NSString::from_str(symbol),
        Some(&NSString::from_str(name)),
    );
    button.setImage(image.as_deref());
    button.setBordered(false);
    button.setImagePosition(NSCellImagePosition::ImageOnly);
    button.setToolTip(Some(&NSString::from_str(name)));
    button.setAccessibilityLabel(Some(&NSString::from_str(name)));
    button.setTag(command as isize);
    button.setAutoresizingMask(NSAutoresizingMaskOptions::ViewMinXMargin);
    // SAFETY: the commands object lives for the app's life, longer than the button, and
    // `run:` takes the sender.
    unsafe {
        button.setTarget(Some(commands));
        button.setAction(Some(sel!(run:)));
    }
    button
}

#[must_use]
fn row_title(title: &str, url: &str) -> String {
    let title = title.trim();
    if !title.is_empty() {
        return title.to_owned();
    }
    let host = location::split(url).1;
    if host.is_empty() {
        url.to_owned()
    } else {
        host.to_owned()
    }
}

define_class!(
    #[unsafe(super(NSButton, NSControl, NSView, NSResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "TapHelmButton"]
    pub struct HelmButton;

    impl HelmButton {
        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, event: &NSEvent) {
            self.press(event);
        }

        #[unsafe(method(rightMouseDown:))]
        fn right_mouse_down(&self, event: &NSEvent) {
            if self.isEnabled() {
                self.open_history(Some(event));
            }
        }

        #[unsafe(method(pick:))]
        fn pick_action(&self, sender: Option<&AnyObject>) {
            let Some(sender) = sender else {
                return;
            };
            // SAFETY: the sender is the NSMenuItem this class built.
            let subject: Option<Retained<AnyObject>> =
                unsafe { msg_send![sender, representedObject] };
            let Some(item) = subject.and_then(|o| o.downcast::<WKBackForwardListItem>().ok())
            else {
                return;
            };
            let Some(tab) = rt::read(Browser::active).flatten() else {
                return;
            };
            web::go_to_history_item(tab, &item);
        }
    }
);

impl HelmButton {
    fn press(&self, _event: &NSEvent) {
        if !self.isEnabled() {
            return;
        }
        self.highlight(true);
        let deadline = NSDate::dateWithTimeIntervalSinceNow(HOLD);
        let Some(window) = self.window() else {
            self.highlight(false);
            return;
        };
        let mut long_press = false;
        loop {
            let next = window.nextEventMatchingMask_untilDate_inMode_dequeue(
                NSEventMask::LeftMouseUp,
                if long_press { None } else { Some(&deadline) },
                // SAFETY: AppKit's own run loop mode constant.
                unsafe { NSEventTrackingRunLoopMode },
                true,
            );
            let Some(up) = next else {
                long_press = true;
                self.highlight(false);
                if self.open_history(None) {
                    return;
                }
                continue;
            };
            let point = self.convertPoint_fromView(up.locationInWindow(), None);
            let inside = palette::inside(self.bounds(), point);
            self.highlight(false);
            if !inside {
                return;
            }
            crate::menu::run(self.tag());
            return;
        }
    }

    fn open_history(&self, event: Option<&NSEvent>) -> bool {
        let tag = self.tag();
        let back = tag == Command::Back as isize;
        if !back && tag != Command::Forward as isize {
            return false;
        }
        let Some(tab) = rt::read(Browser::active).flatten() else {
            return false;
        };
        let steps = web::history_steps(tab, back);
        if steps.is_empty() {
            return false;
        }
        let mtm = self.mtm();
        let menu = NSMenu::new(mtm);
        menu.setAutoenablesItems(false);
        for step in &steps {
            // SAFETY: plain property reads on a live back-forward list item.
            let (title, url) = unsafe {
                (
                    step.title().map(|t| t.to_string()).unwrap_or_default(),
                    step.URL()
                        .absoluteString()
                        .map(|u| u.to_string())
                        .unwrap_or_default(),
                )
            };
            let item_title = row_title(&title, &url);
            // SAFETY: a fresh allocation; `pick:` takes the sender.
            let item = unsafe {
                NSMenuItem::initWithTitle_action_keyEquivalent(
                    NSMenuItem::alloc(mtm),
                    &NSString::from_str(&item_title),
                    Some(sel!(pick:)),
                    &NSString::from_str(""),
                )
            };
            // SAFETY: the button outlives the menu, and `pick:` takes the sender.
            unsafe { item.setTarget(Some(self)) };
            // SAFETY: the item keeps what it was made for until a pick or the menu's end.
            unsafe { item.setRepresentedObject(Some(step)) };
            item.setToolTip(Some(&NSString::from_str(&url)));
            item.setImage(Some(&icon(&url)));
            menu.addItem(&item);
        }
        match event {
            Some(event) => NSMenu::popUpContextMenu_withEvent_forView(&menu, event, self),
            None => {
                menu.popUpMenuPositioningItem_atLocation_inView(None, self.menu_point(), None);
            }
        }
        true
    }

    fn menu_point(&self) -> NSPoint {
        let corner = self.convertPoint_toView(NSPoint::new(0.0, 0.0), None);
        let Some(window) = self.window() else {
            return NSEvent::mouseLocation();
        };
        let screen = window.convertPointToScreen(corner);
        NSPoint::new(screen.x, screen.y - 10.0)
    }
}

fn icon(url: &str) -> Retained<NSImage> {
    if let Some(image) = icons::image_for(url) {
        let copy = image.copy();
        copy.setSize(NSSize::new(16.0, 16.0));
        return copy;
    }
    globe()
}

fn globe() -> Retained<NSImage> {
    let symbol = NSImage::imageWithSystemSymbolName_accessibilityDescription(
        &NSString::from_str("globe"),
        Some(&NSString::from_str("Website")),
    );
    let draw = RcBlock::new(move |rect: NSRect| -> Bool {
        if let Some(symbol) = &symbol {
            palette::draw_image(symbol, rect);
        }
        Bool::YES
    });
    let image =
        NSImage::imageWithSize_flipped_drawingHandler(NSSize::new(16.0, 16.0), false, &draw);
    image.setTemplate(true);
    image
}

#[cfg(test)]
mod tests {
    use super::row_title;

    #[test]
    fn a_history_row_takes_its_title_then_its_host_then_its_address() {
        assert_eq!(row_title("Rust", "https://rust-lang.org/x"), "Rust");
        assert_eq!(row_title("  ", "https://rust-lang.org/x"), "rust-lang.org");
        assert_eq!(
            row_title("", "https://rust-lang.org:8443/x"),
            "rust-lang.org"
        );
        assert_eq!(
            row_title("", "file:///tmp/page.html"),
            "file:///tmp/page.html"
        );
        assert_eq!(row_title("", "about:blank"), "about:blank");
    }
}
