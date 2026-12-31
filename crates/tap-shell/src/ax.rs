//! Accessibility elements for Tap's drawn chrome (docs/PLAN.md §9 risk 7): the tab
//! row, the address, and what a press on them does. AppKit virtual elements, so
//! `VoiceOver` and accessibility-driven agents see the controls the custom-drawn views
//! show.
//!
//! Each element is an `NSAccessibilityElement` made when AppKit asks a view for its
//! children; pressing it runs the closure it was made with. AppKit does not retain
//! the elements handed to it, so they are kept here for the app's life and reused by
//! key: a client holding one sees it stay valid.

use std::{cell::RefCell, collections::HashMap};

use objc2::{
    DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send,
    rc::Retained,
    runtime::{AnyObject, NSObject, NSObjectProtocol},
};
use objc2_app_kit::{NSAccessibility, NSAccessibilityElement, NSAccessibilityRole};
use objc2_foundation::{NSArray, NSRect, NSString};

pub struct Ivars {
    press: RefCell<Option<Box<dyn Fn()>>>,
}

define_class!(
    /// A piece of Tap's drawn chrome as an accessibility element: a tab, a group's
    /// heading, the plus, the address. Pressing it runs the action it was made with.
    #[unsafe(super(NSAccessibilityElement, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "TapAXElement"]
    #[ivars = Ivars]
    pub struct Element;

    unsafe impl NSObjectProtocol for Element {}

    unsafe impl NSAccessibility for Element {}

    impl Element {
        #[unsafe(method(accessibilityPerformPress))]
        fn perform_press(&self) -> bool {
            let press = self.ivars().press.borrow();
            if let Some(press) = press.as_ref() {
                press();
                true
            } else {
                false
            }
        }
    }
);

impl Element {
    fn new(mtm: MainThreadMarker, press: Option<Box<dyn Fn()>>) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(Ivars {
            press: RefCell::new(press),
        });
        // SAFETY: NSAccessibilityElement's initialiser is NSObject's.
        unsafe { msg_send![super(this), init] }
    }
}

thread_local! {
    /// Kept for the app's life: AppKit does not retain the virtual elements a view
    /// hands its accessibility children, so the cache does. Reused by key so a client
    /// holding one sees it stay valid.
    static ELEMENTS: RefCell<HashMap<String, Retained<Element>>> = RefCell::new(HashMap::new());
}

/// A virtual accessibility element for a piece of drawn chrome: `key` names it across
/// calls, `role` is its AX role, `label`, `value` and `help` what it says, `frame` its
/// place in Cocoa screen coordinates, `parent` the view that owns it, and `press` what
/// `AXPress` does.
#[allow(clippy::too_many_arguments)] // the element's attributes, one each
pub fn element(
    mtm: MainThreadMarker,
    key: &str,
    role: &NSAccessibilityRole,
    label: &str,
    value: Option<&str>,
    help: Option<&str>,
    frame: NSRect,
    parent: &AnyObject,
    press: Option<Box<dyn Fn()>>,
) -> Retained<Element> {
    let existing = ELEMENTS.with_borrow(|all| all.get(key).cloned());
    let element = if let Some(element) = existing {
        *element.ivars().press.borrow_mut() = press;
        element
    } else {
        let element = Element::new(mtm, press);
        ELEMENTS.with_borrow_mut(|all| {
            all.insert(key.to_owned(), element.clone());
        });
        element
    };
    element.setAccessibilityRole(Some(role));
    element.setAccessibilityLabel(Some(&NSString::from_str(label)));
    if let Some(value) = value {
        // SAFETY: an NSString is a valid accessibility value.
        let value: Retained<AnyObject> =
            unsafe { Retained::cast_unchecked(NSString::from_str(value)) };
        // SAFETY: an NSString is a valid accessibility value.
        unsafe { element.setAccessibilityValue(Some(&value)) };
    }
    if let Some(help) = help {
        element.setAccessibilityHelp(Some(&NSString::from_str(help)));
    }
    element.setAccessibilityFrame(frame);
    // SAFETY: the parent is a live object (the view asking for its children).
    unsafe { element.setAccessibilityParent(Some(parent)) };
    element
}

/// The children as an autoreleased `NSArray`, as AppKit's accessibility methods return
/// objects (not a +1 retained one).
pub fn array(children: &[Retained<AnyObject>]) -> *mut NSArray {
    Retained::autorelease_return(NSArray::from_retained_slice(children))
}
