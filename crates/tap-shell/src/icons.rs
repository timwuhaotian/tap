//! Site icons for the tabs (Search's `Icons.swift`, the app's side): asked of the page,
//! fetched, kept as a 32-pixel PNG in `icons/` beside the history, found again by site
//! and page through `tap_core::icons::Index` (Search's `icons/pages.json`).
//!
//! Only the raster kinds a tab needs are decoded in the app (PNG, ICO, JPEG, GIF, WebP),
//! each looked at before it is opened. An SVG icon is drawn in an isolated web view of
//! its own (`svg`, Search's `SVGIcons`) and kept the same way. Not yet: inline icons,
//! a second icon for the dark look; the letter shown before an icon arrives; icons in
//! the field's rows.

use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    ptr,
    sync::{Mutex, OnceLock},
    time::Duration,
};

use block2::DynBlock;
use objc2::{
    AllocAnyThread, DefinedClass, define_class,
    rc::Retained,
    runtime::{NSObject, NSObjectProtocol, ProtocolObject},
};
use objc2_app_kit::{
    NSBitmapImageFileType, NSBitmapImageRep, NSCompositingOperation, NSDeviceRGBColorSpace,
    NSGraphicsContext, NSImage,
};
use objc2_foundation::{
    NSData, NSDictionary, NSError, NSPoint, NSRect, NSSize, NSString, NSURL, NSURLRequest,
    NSURLRequestCachePolicy, NSURLResponse, NSURLSession, NSURLSessionDataDelegate,
    NSURLSessionDataTask, NSURLSessionDelegate, NSURLSessionResponseDisposition, NSURLSessionTask,
    NSURLSessionTaskDelegate,
};
use objc2_web_kit::WKWebView;
use tap_core::{
    browser::TabId,
    fnd::Url,
    history,
    icons::{self, Declared, Index},
};

use crate::{rt, store, svg, web};

/// The side an icon is kept at, in pixels: crisp at 16 points on a Retina screen.
const SIDE: isize = 32;
const EDGE: f64 = 32.0;
/// An icon file bigger than this is not an icon.
const LARGEST: usize = 1_000_000;
/// How long a kept icon stands for the page (Search's `Favicons.fresh`): after this, a
/// finished page is asked again, in case the site has changed what it wears.
#[allow(clippy::duration_suboptimal_units)] // `Duration::from_days` is unstable
const FRESH: Duration = Duration::from_secs(7 * 86_400);

/// What the page declares, read in Tap's own world (Search's `Favicons.probe`).
const PROBE: &str = r"(() => {
  const out = [];
  for (const l of document.querySelectorAll('link[rel]')) {
    const rel = (l.getAttribute('rel') || '').toLowerCase();
    if (!rel.includes('icon')) continue;
    out.push({ href: l.href, rel, sizes: (l.getAttribute('sizes') || '').toLowerCase(),
               type: (l.getAttribute('type') || '').toLowerCase(), media: (l.getAttribute('media') || '').toLowerCase() });
  }
  return out;
})()";

thread_local! {
    static INDEX: RefCell<Option<Index>> = const { RefCell::new(None) };
    static IMAGES: RefCell<HashMap<String, Retained<NSImage>>> = RefCell::new(HashMap::new());
    /// What `image_for` last found per address, misses included: the strip asks for
    /// every tab it draws, and each answer otherwise re-parsed the address as a
    /// URL and walked the index again. Emptied whenever an icon is recorded.
    static BY_ADDRESS: RefCell<HashMap<String, Option<Retained<NSImage>>>> =
        RefCell::new(HashMap::new());
    /// The icons this run has fetched and kept: the same icon address another
    /// page of the same site already brought in, so it is not fetched again.
    static KEPT: RefCell<HashSet<String>> = RefCell::new(HashSet::new());
}

/// The icons folder, made once: `image_for` asks through it for every tab the strip
/// draws, and remaking it each time showed up.
fn folder() -> Option<&'static Path> {
    static FOLDER: OnceLock<Option<PathBuf>> = OnceLock::new();
    FOLDER
        .get_or_init(|| {
            let folder = store::file("icons");
            std::fs::create_dir_all(&folder).ok().map(|()| folder)
        })
        .as_deref()
}

fn with_index<R>(f: impl FnOnce(&mut Index) -> R) -> R {
    INDEX.with_borrow_mut(|slot| {
        let index = slot.get_or_insert_with(|| {
            folder()
                .and_then(|folder| std::fs::read(folder.join("pages.json")).ok())
                .and_then(|data| Index::load(&data))
                .unwrap_or_default()
        });
        f(index)
    })
}

/// The icon a page wears, if one is kept: the tab strip draws it.
pub fn image_for(address: &str) -> Option<Retained<NSImage>> {
    if let Some(found) = BY_ADDRESS.with_borrow(|cache| cache.get(address).cloned()) {
        return found;
    }
    let found = Url::parse(address)
        .and_then(|url| with_index(|index| index.lookup(&url, false)))
        .and_then(|name| image_named(&name));
    BY_ADDRESS.with_borrow_mut(|cache| cache.insert(address.to_owned(), found.clone()));
    found
}

fn image_named(name: &str) -> Option<Retained<NSImage>> {
    cached_image(name, || {
        let path = folder()?.join(format!("{name}.png"));
        let image = NSImage::initWithContentsOfFile(
            NSImage::alloc(),
            &NSString::from_str(&path.display().to_string()),
        )?;
        // Drawn into the square to prove it is an icon (not, say, wholly
        // transparent); the PNG encode that used to follow was thrown away.
        square_rep(&image)?;
        Some(image)
    })
}

/// A kept icon still inside its week, by the time its PNG was written.
fn fresh(name: &str) -> bool {
    let Some(folder) = folder() else {
        return false;
    };
    std::fs::metadata(folder.join(format!("{name}.png")))
        .and_then(|kept| kept.modified())
        .is_ok_and(|kept| kept.elapsed().is_ok_and(|age| age < FRESH))
}

fn cached_image(
    name: &str,
    load: impl FnOnce() -> Option<Retained<NSImage>>,
) -> Option<Retained<NSImage>> {
    if let Some(image) = IMAGES.with_borrow(|images| images.get(name).cloned()) {
        return Some(image);
    }
    let image = load()?;
    IMAGES.with_borrow_mut(|images| images.insert(name.to_owned(), image.clone()));
    Some(image)
}

/// A hard reload asks for the page again, with nothing cached: its index record and
/// what this run fetched go, so the finished load is probed and fetched anew. An icon
/// another page still wears stays in memory and on disk until a successful fetch
/// replaces it; a failed refresh must not take the neighbour's icon with it.
pub fn evict(web: &WKWebView) {
    let Some(page) = web::url_of(web).and_then(|u| Url::parse(&u)) else {
        return;
    };
    let Some(index) = evict_page(&page, folder()) else {
        return;
    };
    store::save_icons(index);
}

/// The index with the page forgotten, for the write that follows; an icon no other page
/// wears goes with it.
fn evict_page(page: &Url, folder: Option<&Path>) -> Option<Index> {
    let (name, shared) = with_index(|index| {
        let name = index.exact(page, false)?;
        let shared = index.used_by_another_page(page, &name);
        Some((name, shared))
    })?;
    KEPT.with_borrow_mut(|kept| kept.remove(&name));
    if !shared {
        IMAGES.with_borrow_mut(|images| images.remove(&name));
        if let Some(folder) = folder {
            let _ = std::fs::remove_file(folder.join(format!("{name}.png")));
        }
    }
    let index = with_index(|index| {
        index.forget(page);
        index.clone()
    });
    BY_ADDRESS.with_borrow_mut(HashMap::clear);
    Some(index)
}

/// A page finished loading in the tab: it is asked what it declares, and the best icon
/// that comes back is kept.
pub fn fetch(tab: TabId, web: &WKWebView) {
    let Some(page) = web::url_of(web).and_then(|u| Url::parse(&u)) else {
        return;
    };
    if !page
        .scheme()
        .is_some_and(|s| s.eq_ignore_ascii_case("http") || s.eq_ignore_ascii_case("https"))
    {
        return;
    }
    // Fresh and right for this look: nothing to do (Search's `Icons.fetch`). Without
    // this every visit re-probed the page, re-downloaded and redrew its icon, and
    // rewrote the PNG and the whole index JSON on the main thread. Only the page's
    // own record counts: a neighbour's fresh icon is no proof this page was probed.
    if let Some(name) = with_index(|index| index.exact(&page, false))
        && fresh(&name)
        && image_named(&name).is_some()
    {
        return;
    }
    web::evaluate_in_world(web, PROBE, move |value| {
        let declared: Vec<Declared> = value
            .and_then(|v| serde_json::from_value(v).ok())
            .unwrap_or_default();
        let candidates = icons::rank(&declared, &page, false);
        try_next(tab, page.clone(), candidates, 0);
    });
}

/// Fetches the candidates in order until one is an icon.
fn try_next(tab: TabId, page: Url, candidates: Vec<String>, at: usize) {
    let Some(address) = candidates.get(at).cloned() else {
        return;
    };
    // The same icon address another page of this run already brought in and
    // verified: kept as this page's too, without fetching, decoding and
    // redrawing it again. Most of a site's pages declare the one favicon. Only
    // what this run kept is used: a file kept another day may be the site's
    // old icon, and the page would wear that.
    let name = icons::ident(&address);
    if KEPT.with_borrow(|kept| kept.contains(&name)) {
        record(&page, &name);
        rt::dispatch(move |browser| browser.icon_arrived(tab));
        return;
    }
    let Some(url) = NSURL::URLWithString(&NSString::from_str(&address)) else {
        return try_next(tab, page, candidates, at + 1);
    };
    fetch_bytes(&url, move |bytes, mime| {
        // Back on the main thread, where images and the model live.
        dispatch2::DispatchQueue::main().exec_async(move || {
            if keep(&page, &address, &bytes) {
                rt::dispatch(move |browser| browser.icon_arrived(tab));
                return;
            }
            // No raster in it, but an SVG by its mime or its first bytes:
            // drawn in the isolated view, kept the same way (Search's
            // `SVGIcons`). Anything else moves on to the next candidate.
            if !svg::looks_like_svg(&bytes, mime.as_deref()) {
                try_next(tab, page, candidates, at + 1);
                return;
            }
            svg::draw(bytes, move |png| {
                if png.as_deref().is_some_and(|png| keep(&page, &address, png)) {
                    rt::dispatch(move |browser| browser.icon_arrived(tab));
                } else {
                    try_next(tab, page, candidates, at + 1);
                }
            });
        });
    });
}

struct IconBody {
    bytes: Vec<u8>,
    done: Box<dyn FnOnce(Vec<u8>, Option<String>) + Send>,
}

type Transfer = Mutex<Option<IconBody>>;

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = AllocAnyThread]
    #[name = "TapIconDelegate"]
    #[ivars = Transfer]
    struct IconDelegate;

    unsafe impl NSObjectProtocol for IconDelegate {}
    unsafe impl NSURLSessionDelegate for IconDelegate {}

    unsafe impl NSURLSessionTaskDelegate for IconDelegate {
        #[unsafe(method(URLSession:task:didCompleteWithError:))]
        fn finished(
            &self,
            _session: &NSURLSession,
            task: &NSURLSessionTask,
            error: Option<&NSError>,
        ) {
            let transfer = self
                .ivars()
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .take();
            let Some(body) = transfer else { return };
            if error.is_some() {
                (body.done)(Vec::new(), None);
                return;
            }
            let mime = task
                .response()
                .and_then(|r| r.MIMEType())
                .map(|m| m.to_string());
            (body.done)(body.bytes, mime);
        }
    }

    unsafe impl NSURLSessionDataDelegate for IconDelegate {
        #[unsafe(method(URLSession:dataTask:didReceiveResponse:completionHandler:))]
        fn response(
            &self,
            _session: &NSURLSession,
            _task: &NSURLSessionDataTask,
            response: &NSURLResponse,
            handler: &DynBlock<dyn Fn(NSURLSessionResponseDisposition)>,
        ) {
            let too_large =
                usize::try_from(response.expectedContentLength()).is_ok_and(|len| len > LARGEST);
            handler.call((if too_large {
                NSURLSessionResponseDisposition::Cancel
            } else {
                NSURLSessionResponseDisposition::Allow
            },));
        }

        #[unsafe(method(URLSession:dataTask:didReceiveData:))]
        fn received(&self, _session: &NSURLSession, task: &NSURLSessionDataTask, data: &NSData) {
            let mut transfer = self
                .ivars()
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let Some(body) = transfer.as_mut() else {
                return;
            };
            if data.len() > LARGEST - body.bytes.len() {
                let failed = transfer.take();
                drop(transfer);
                task.cancel();
                if let Some(body) = failed {
                    (body.done)(Vec::new(), None);
                }
            } else if body.bytes.is_empty() {
                body.bytes = data.to_vec();
            } else {
                body.bytes.extend(data.to_vec());
            }
        }
    }
);

fn fetch_bytes(url: &NSURL, done: impl FnOnce(Vec<u8>, Option<String>) + Send + 'static) {
    let delegate = crate::session_delegate::<IconDelegate>(Mutex::new(Some(IconBody {
        bytes: Vec::new(),
        done: Box::new(done),
    })));
    // Straight from the origin, cache left out: a re-asked icon is the site's now,
    // not what a shared session cache kept for it.
    let request = NSURLRequest::requestWithURL_cachePolicy_timeoutInterval(
        url,
        NSURLRequestCachePolicy::ReloadIgnoringLocalCacheData,
        30.0,
    );
    let task = NSURLSession::sharedSession().dataTaskWithRequest(&request);
    task.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
    task.resume();
}

/// One of the kinds a tab's icon is: looked at before anything opens it.
fn raster(bytes: &[u8]) -> bool {
    bytes.len() <= LARGEST
        && (bytes.starts_with(b"\x89PNG")
            || bytes.starts_with(&[0, 0, 1, 0])
            || bytes.starts_with(&[0xFF, 0xD8, 0xFF])
            || bytes.starts_with(b"GIF8")
            || (bytes.len() > 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP"))
}

/// Decodes, draws at 32 pixels, keeps the PNG and indexes it. Answers whether it was an
/// icon.
fn keep(page: &Url, address: &str, bytes: &[u8]) -> bool {
    if !raster(bytes) {
        return false;
    }
    let Some(image) = NSImage::initWithData(NSImage::alloc(), &NSData::with_bytes(bytes)) else {
        return false;
    };
    let Some(png) = square_png(&image) else {
        return false;
    };
    let Some(kept) = NSImage::initWithData(NSImage::alloc(), &NSData::with_bytes(&png)) else {
        return false;
    };
    let name = icons::ident(address);
    // The strip can draw immediately, without racing the asynchronous disk write.
    IMAGES.with_borrow_mut(|images| images.insert(name.clone(), kept));
    KEPT.with_borrow_mut(|kept| kept.insert(name.clone()));
    if let Some(folder) = folder() {
        store::save(folder.join(format!("{name}.png")), png);
    }
    record(page, &name);
    true
}

/// The page wears this icon from now on: into the index, for the writer thread to keep,
/// and the strip's per-address answers are stale.
fn record(page: &Url, name: &str) {
    let index = with_index(|index| {
        index.record(page, name, false, history::now());
        index.clone()
    });
    store::save_icons(index);
    BY_ADDRESS.with_borrow_mut(HashMap::clear);
}

/// The image drawn into a 32-pixel square, kept to its proportions, as PNG.
fn square_png(image: &NSImage) -> Option<Vec<u8>> {
    let rep = square_rep(image)?;
    // SAFETY: a bitmap of our own making, encoded with no properties.
    let png = unsafe {
        rep.representationUsingType_properties(NSBitmapImageFileType::PNG, &NSDictionary::new())
    }?;
    Some(png.to_vec())
}

/// The image drawn into a 32-pixel square, kept to its proportions; `None` when
/// nothing opaque landed in it, which is no icon at all.
fn square_rep(image: &NSImage) -> Option<Retained<NSBitmapImageRep>> {
    // SAFETY: a fresh bitmap of the stated geometry, with no planes of its own (AppKit
    // allocates them); drawn into through its own graphics context, then read back.
    unsafe {
        let rep = NSBitmapImageRep::initWithBitmapDataPlanes_pixelsWide_pixelsHigh_bitsPerSample_samplesPerPixel_hasAlpha_isPlanar_colorSpaceName_bytesPerRow_bitsPerPixel(
            NSBitmapImageRep::alloc(),
            ptr::null_mut(),
            SIDE,
            SIDE,
            8,
            4,
            true,
            false,
            NSDeviceRGBColorSpace,
            0,
            0,
        )?;
        let context = NSGraphicsContext::graphicsContextWithBitmapImageRep(&rep)?;
        NSGraphicsContext::saveGraphicsState_class();
        NSGraphicsContext::setCurrentContext(Some(&context));
        let natural = image.size();
        let scale = (EDGE / natural.width.max(1.0)).min(EDGE / natural.height.max(1.0));
        let (w, h) = (natural.width * scale, natural.height * scale);
        image.drawInRect_fromRect_operation_fraction(
            NSRect::new(
                NSPoint::new((EDGE - w) / 2.0, (EDGE - h) / 2.0),
                NSSize::new(w, h),
            ),
            NSRect::ZERO,
            NSCompositingOperation::SourceOver,
            1.0,
        );
        context.flushGraphics();
        NSGraphicsContext::restoreGraphicsState_class();
        let data = rep.bitmapData();
        let row = usize::try_from(rep.bytesPerRow()).ok()?;
        if data.is_null() || row < SIDE as usize * 4 {
            return None;
        }
        let pixels = std::slice::from_raw_parts(data, row * SIDE as usize);
        if !(0..SIDE as usize).any(|y| (0..SIDE as usize).any(|x| pixels[y * row + x * 4 + 3] != 0))
        {
            return None;
        }
        Some(rep)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn receive(header: &str, body: &[u8]) -> (Vec<u8>, Option<String>) {
        use std::{
            io::{Read, Write},
            net::TcpListener,
            sync::mpsc,
        };

        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/icon.png", server.local_addr().unwrap());
        let url = NSURL::URLWithString(&NSString::from_str(&url)).unwrap();
        let (tx, rx) = mpsc::channel();
        fetch_bytes(&url, move |bytes, mime| {
            let _ = tx.send((bytes, mime));
        });
        let (mut stream, _) = server.accept().unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        assert!(stream.read(&mut [0; 4096]).unwrap() > 0);
        write!(
            stream,
            "HTTP/1.1 200 OK\r\nContent-Type: image/png\r\nConnection: close\r\n{header}\r\n\r\n"
        )
        .unwrap();
        stream.write_all(body).unwrap();
        rx.recv_timeout(Duration::from_secs(5))
            .expect("the server is still connected")
    }

    #[test]
    fn rejects_oversize_icons_before_receiving_the_full_body() {
        assert_eq!(
            receive("Content-Length: 1000001", &[1; 4096]),
            (vec![], None)
        );
    }

    #[test]
    fn rejects_chunked_icons_before_the_end_of_the_stream() {
        let mut body = b"f4240\r\n".to_vec();
        body.resize(body.len() + LARGEST, 1);
        body.extend_from_slice(b"\r\n1\r\nx\r\n");
        assert_eq!(receive("Transfer-Encoding: chunked", &body), (vec![], None));
    }

    #[test]
    fn accepts_icons_at_the_limit() {
        let body = vec![1; LARGEST];
        let (bytes, mime) = receive("Content-Length: 1000000", &body);
        assert!(bytes == body);
        assert_eq!(mime.as_deref(), Some("image/png"));
    }

    fn image_with_alpha(alpha: u8) -> Retained<NSImage> {
        // SAFETY: AppKit allocates the bitmap's planes with the stated dimensions.
        let rep = unsafe {
            NSBitmapImageRep::initWithBitmapDataPlanes_pixelsWide_pixelsHigh_bitsPerSample_samplesPerPixel_hasAlpha_isPlanar_colorSpaceName_bytesPerRow_bitsPerPixel(
                NSBitmapImageRep::alloc(), ptr::null_mut(), SIDE, SIDE, 8, 4, true, false,
                NSDeviceRGBColorSpace, 0, 0,
            )
        }.unwrap();
        let row = usize::try_from(rep.bytesPerRow()).unwrap();
        // SAFETY: the allocated bitmap has SIDE rows of row bytes.
        let pixels =
            unsafe { std::slice::from_raw_parts_mut(rep.bitmapData(), row * SIDE as usize) };
        pixels.fill(0);
        pixels[3] = alpha;
        // SAFETY: the bitmap is allocated and the PNG properties are empty.
        let png = unsafe {
            rep.representationUsingType_properties(NSBitmapImageFileType::PNG, &NSDictionary::new())
        }
        .unwrap();
        NSImage::initWithData(NSImage::alloc(), &png).unwrap()
    }

    #[test]
    fn transparent_images_are_not_icons() {
        assert!(square_png(&image_with_alpha(0)).is_none());
        assert!(square_png(&image_with_alpha(255)).is_some());
    }

    #[test]
    fn a_cache_miss_does_not_hide_a_later_image() {
        let name = "test-cache-miss";
        assert!(cached_image(name, || None).is_none());
        assert!(cached_image(name, || Some(image_with_alpha(255))).is_some());
        assert!(cached_image(name, || None).is_some());
        IMAGES.with_borrow_mut(|images| images.remove(name));
    }

    #[test]
    fn a_shared_icon_survives_an_offline_hard_refresh_of_one_page() {
        let first = Url::parse("https://example.com/first").unwrap();
        let second = Url::parse("https://example.com/second").unwrap();
        let name = "test-shared-offline-refresh";
        let mut index = Index::default();
        index.record(&first, name, false, 1.0);
        index.record(&second, name, false, 2.0);
        INDEX.with_borrow_mut(|slot| *slot = Some(index));
        IMAGES.with_borrow_mut(|images| images.insert(name.into(), image_with_alpha(255)));
        KEPT.with_borrow_mut(|kept| kept.insert(name.into()));
        let folder = std::env::temp_dir().join(format!("tap-icons-test-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let path = folder.join(format!("{name}.png"));
        std::fs::write(&path, b"old icon").unwrap();
        assert!(image_for(first.as_str()).is_some());
        assert!(image_for(second.as_str()).is_some());

        evict_page(&first, Some(&folder)).expect("the refreshed page had an icon");

        assert_eq!(std::fs::read(&path).unwrap(), b"old icon");
        assert!(IMAGES.with_borrow(|images| images.contains_key(name)));
        assert!(BY_ADDRESS.with_borrow(HashMap::is_empty));
        assert_eq!(with_index(|index| index.exact(&first, false)), None);
        assert_eq!(
            with_index(|index| index.exact(&second, false)).as_deref(),
            Some(name)
        );
        assert!(!KEPT.with_borrow(|kept| kept.contains(name)));
        assert!(image_for(second.as_str()).is_some());
        std::fs::remove_file(path).unwrap();
    }
}
