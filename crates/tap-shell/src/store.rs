//! Where Tap keeps its files, and the one thread that writes them (Search's `Store.swift`
//! and `Disk`).
//!
//! `~/Library/Application Support/Tap`, or `Tap (<world>)` for a test run (`TAP_PROBE`),
//! so a test run never reaches the real session. Writes go through one serial writer
//! that keeps only the newest not-yet-started write for each file, and replaces each file
//! in one rename so a crash mid-write never leaves half a session. With no writer thread,
//! or one that doesn't come back, the file is written by the caller instead.

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{
        Arc, Condvar, Mutex, OnceLock,
        mpsc::{self, Sender},
    },
    thread,
    time::Duration,
};

use tap_core::{bookmarks::Bookmarks, history::History, icons, identity, session};

/// The store folder, made on first use.
pub fn folder() -> &'static Path {
    static FOLDER: OnceLock<PathBuf> = OnceLock::new();
    FOLDER.get_or_init(|| {
        let home = std::env::var_os("HOME").map_or_else(|| PathBuf::from("/tmp"), PathBuf::from);
        let world = identity::world(std::env::var(identity::PROBE_ENV).ok().as_deref());
        let folder = home
            .join("Library/Application Support")
            .join(identity::folder_name(world.as_deref()));
        let _ = std::fs::create_dir_all(&folder);
        folder
    })
}

/// A file in the store folder.
pub fn file(name: &str) -> PathBuf {
    folder().join(name)
}

fn session_file() -> PathBuf {
    file("session.json")
}

/// Last time's session. A file that is there but won't decode is moved aside rather than
/// overwritten on the next save: something wrote it, and overwriting it without a trace
/// is how yesterday's tabs actually disappear.
pub fn read_session() -> session::Shape {
    let path = session_file();
    let Ok(data) = std::fs::read(&path) else {
        return session::Shape::default();
    };
    if let Some(shape) = session::Shape::decode(&data) {
        return shape;
    }
    quarantine(&path);
    session::Shape::default()
}

fn quarantine(path: &Path) {
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let name = path
        .file_name()
        .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
    let _ = std::fs::rename(
        path,
        path.with_file_name(format!("{name}.unreadable-{stamp}")),
    );
}

/// Where you have been. A file that won't decode is moved aside, as the session is. The
/// second value says it was cleaned on the way in and should be written again now.
pub fn read_history() -> (History, bool) {
    let path = file("history.json");
    let Ok(data) = std::fs::read(&path) else {
        return (History::default(), false);
    };
    History::load(&data).unwrap_or_else(|| {
        quarantine(&path);
        (History::default(), false)
    })
}

/// Writes `history.json` on the writer thread, encoded there.
pub fn save_history(history: History, now: f64) {
    write_body(Body::History(history, now), false);
}

/// The places you kept. A file that won't decode is moved aside, as the session is.
pub fn read_bookmarks() -> Bookmarks {
    let path = file("bookmarks.json");
    let Ok(data) = std::fs::read(&path) else {
        return Bookmarks::default();
    };
    Bookmarks::load(&data).unwrap_or_else(|| {
        quarantine(&path);
        Bookmarks::default()
    })
}

/// Writes `bookmarks.json` on the writer thread, encoded there.
pub fn save_bookmarks(bookmarks: Bookmarks) {
    write_body(Body::Bookmarks(bookmarks), false);
}

/// Writes `icons/pages.json` on the writer thread, encoded there: the snapshot is a
/// pointer bump to hand over, so the main thread never walks the map to JSON.
pub fn save_icons(index: icons::Index) {
    write_body(Body::Icons(index), false);
}

/// Writes any of Tap's files on the writer thread, newest winning.
pub fn save(path: PathBuf, data: Vec<u8>) {
    write_body(Body::Bytes(path, data), false);
}

/// Writes the session on the writer thread, encoded there: a load's ticks change the
/// page many times, and the main thread only hands over the shape.
pub fn save_session(shape: session::Shape) {
    write_body(Body::Session(shape), false);
}

/// Writes the session before returning: quitting doesn't wait for a background thread.
pub fn save_session_now(shape: &session::Shape) {
    write_body(Body::Session(shape.clone()), true);
}

/// What a job writes, and where: the fixed files know their own place, and the rest
/// (an icon, a profile) say theirs.
#[derive(Clone)]
enum Body {
    Bytes(PathBuf, Vec<u8>),
    Session(session::Shape),
    History(History, f64),
    Bookmarks(Bookmarks),
    Icons(icons::Index),
}

impl Body {
    fn path(&self) -> PathBuf {
        match self {
            Body::Bytes(path, _) => path.clone(),
            Body::Session(_) => session_file(),
            Body::History(_, _) => file("history.json"),
            Body::Bookmarks(_) => file("bookmarks.json"),
            Body::Icons(_) => file("icons").join("pages.json"),
        }
    }

    /// The file's contents. Encoding runs here, on the writer thread.
    fn encode(self) -> Vec<u8> {
        match self {
            Body::Bytes(_, data) => data,
            Body::Session(shape) => shape.encode(),
            Body::History(history, now) => history.encode(now),
            Body::Bookmarks(bookmarks) => bookmarks.encode(),
            Body::Icons(index) => index.encode(),
        }
    }
}

struct Job {
    body: Body,
    /// Replaced jobs keep their waiters on the write that overtook them.
    done: Vec<Sender<()>>,
}

type Pending = Arc<(Mutex<HashMap<PathBuf, Job>>, Condvar)>;

struct Writer {
    pending: Pending,
    /// `None` when the thread could not be started; it ends once the thread has gone.
    background: Option<thread::JoinHandle<()>>,
}

impl Writer {
    fn start(pending: Pending) -> Writer {
        let background = pending.clone();
        Writer {
            background: thread::Builder::new()
                .name("tap.disk".into())
                .spawn(move || drain(&background))
                .ok(),
            pending,
        }
    }

    /// Whether the writer thread is there to take what is sent.
    fn alive(&self) -> bool {
        self.background
            .as_ref()
            .is_some_and(|thread| !thread.is_finished())
    }

    /// Hands a job to the writer thread, replacing any not yet started for the same file.
    /// Only for a living thread: a job left in the map with nobody to take it would
    /// hold its waiter forever.
    fn send(&self, mut job: Job) {
        let path = job.body.path();
        let (jobs, wake) = &*self.pending;
        let previous = {
            let mut pending = jobs
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let mut previous = pending.remove(&path);
            if let Some(previous) = previous.as_mut() {
                job.done.append(&mut previous.done);
            }
            pending.insert(path, job);
            previous
        };
        // A replaced Shape is dropped here, not left queued behind a slow write.
        drop(previous);
        wake.notify_one();
    }
}

fn writer() -> &'static Writer {
    static WRITER: OnceLock<Writer> = OnceLock::new();
    WRITER.get_or_init(|| Writer::start(Pending::default()))
}

fn drain(pending: &Pending) {
    let (jobs, wake) = &**pending;
    let mut pending = jobs
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    loop {
        while pending.is_empty() {
            pending = wake
                .wait(pending)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        }
        // Taking the map marks these jobs started. Each path has at most one other job
        // pending while this batch encodes and writes, without the queue lock held.
        let batch = std::mem::take(&mut *pending);
        drop(pending);
        write_jobs(batch);
        pending = jobs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
    }
}

fn write_jobs(jobs: HashMap<PathBuf, Job>) {
    for job in jobs.into_values() {
        let path = job.body.path();
        replace(&path, &job.body.encode());
        for done in job.done {
            let _ = done.send(());
        }
    }
}

/// How long a synchronous save waits for the writer thread before writing itself. The
/// write takes milliseconds; this long means the thread started the job and never
/// finished it, and quitting must not hang on that.
const SYNC_WAIT: Duration = Duration::from_secs(5);

fn write_body(body: Body, now: bool) {
    write_through(writer(), body, now, SYNC_WAIT);
}

/// `now`: the file is in place when this returns. Without a writer thread the file is
/// written here, and a waiter is never left for a thread that cannot answer it.
fn write_through(writer: &Writer, body: Body, now: bool, wait: Duration) {
    if !writer.alive() {
        replace(&body.path(), &body.encode());
        return;
    }
    if !now {
        writer.send(Job {
            body,
            done: Vec::new(),
        });
        return;
    }
    let (done, written) = mpsc::channel();
    // Held back: a thread that never answers leaves this save to write the file itself.
    let spare = body.clone();
    writer.send(Job {
        body,
        done: vec![done],
    });
    if written.recv_timeout(wait) != Ok(()) {
        replace(&spare.path(), &spare.encode());
    }
}

/// The file's new contents, whole or not at all.
fn replace(path: &Path, data: &[u8]) {
    let temporary = path.with_extension("tmp");
    if std::fs::write(&temporary, data).is_ok() {
        let _ = std::fs::rename(&temporary, path);
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

    use super::*;

    fn temp_file(name: &str) -> PathBuf {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        std::env::temp_dir().join(format!(
            "tap-store-{name}-{}-{stamp}.json",
            std::process::id()
        ))
    }

    /// A writer thread that is alive but never takes a job, as one stuck mid-write is.
    fn stalled_writer() -> Writer {
        Writer {
            pending: Pending::default(),
            background: Some(thread::spawn(|| {
                loop {
                    thread::park();
                }
            })),
        }
    }

    fn pending_jobs(writer: &Writer) -> usize {
        writer
            .pending
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .len()
    }

    /// A thread was there to start with, and then went (here: never started at all).
    fn gone_writer() -> Writer {
        let gone = thread::spawn(|| {});
        while !gone.is_finished() {
            thread::yield_now();
        }
        Writer {
            pending: Pending::default(),
            background: Some(gone),
        }
    }

    /// The save runs on its own thread, so a wait that never ends fails the test
    /// instead of hanging the run. Hands the writer back with the time the save took.
    fn saves_without_waiting(
        writer: Writer,
        body: Body,
        now: bool,
        wait: Duration,
    ) -> (Writer, Duration) {
        let (saved, is_saved) = mpsc::channel();
        let started = Instant::now();
        thread::spawn(move || {
            write_through(&writer, body, now, wait);
            let _ = saved.send((writer, started.elapsed()));
        });
        is_saved
            .recv_timeout(Duration::from_secs(5))
            .expect("the save returns")
    }

    #[test]
    fn a_pending_path_keeps_only_latest_and_every_done_fires_once() {
        let path = temp_file("latest");
        let pending = Pending::default();
        let writer = Writer {
            pending: pending.clone(),
            background: None,
        };
        assert!(!writer.alive());
        let (old_done, old_wait) = mpsc::channel();
        writer.send(Job {
            body: Body::Bytes(path.clone(), b"old".to_vec()),
            done: vec![old_done],
        });
        writer.send(Job {
            body: Body::Bytes(path.clone(), b"newer".to_vec()),
            done: Vec::new(),
        });
        let (latest_done, latest_wait) = mpsc::channel();
        writer.send(Job {
            body: Body::Bytes(path.clone(), b"latest".to_vec()),
            done: vec![latest_done],
        });

        let jobs = {
            let mut jobs = pending
                .0
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            assert_eq!(jobs.len(), 1, "one not-yet-started job for the path");
            let job = jobs.get(&path).expect("the path is pending");
            assert_eq!(job.done.len(), 2, "both replaced waiters are retained");
            match &job.body {
                Body::Bytes(_, data) => assert_eq!(data, b"latest"),
                _ => panic!("a byte job"),
            }
            std::mem::take(&mut *jobs)
        };
        write_jobs(jobs);
        assert_eq!(std::fs::read(&path).unwrap_or_default(), b"latest");
        assert_eq!(old_wait.try_iter().count(), 1);
        assert_eq!(latest_wait.try_iter().count(), 1);

        let writer = Writer::start(pending);
        assert!(writer.alive());
        let (_, waited) = saves_without_waiting(
            writer,
            Body::Bytes(path.clone(), b"sync".to_vec()),
            true,
            Duration::from_secs(5),
        );
        assert!(
            waited < Duration::from_secs(4),
            "the writer thread does the write"
        );
        assert_eq!(std::fs::read(&path).unwrap_or_default(), b"sync");
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(path.with_extension("tmp"));
    }

    #[test]
    fn a_save_with_no_writer_thread_writes_the_file_here_and_leaves_nothing_waiting() {
        for writer in [
            Writer {
                pending: Pending::default(),
                background: None,
            },
            gone_writer(),
        ] {
            let path = temp_file("nowriter");
            let (writer, waited) = saves_without_waiting(
                writer,
                Body::Bytes(path.clone(), b"now".to_vec()),
                true,
                Duration::from_secs(60),
            );
            assert!(waited < Duration::from_secs(4), "nothing is waited for");
            assert_eq!(std::fs::read(&path).unwrap_or_default(), b"now");
            assert_eq!(pending_jobs(&writer), 0, "no job is left for no one");

            // An ordinary save with no thread behind it still reaches the file.
            let (writer, _) = saves_without_waiting(
                writer,
                Body::Bytes(path.clone(), b"later".to_vec()),
                false,
                Duration::from_secs(60),
            );
            assert_eq!(std::fs::read(&path).unwrap_or_default(), b"later");
            assert_eq!(pending_jobs(&writer), 0);
            let _ = std::fs::remove_file(&path);
            let _ = std::fs::remove_file(path.with_extension("tmp"));
        }
    }

    #[test]
    fn a_sync_save_whose_writer_never_answers_gives_up_waiting_and_writes_the_file_here() {
        let path = temp_file("stalled");
        let writer = stalled_writer();
        assert!(writer.alive());
        let (_, waited) = saves_without_waiting(
            writer,
            Body::Bytes(path.clone(), b"late".to_vec()),
            true,
            Duration::from_millis(50),
        );
        assert!(waited < Duration::from_secs(4), "the wait is bounded");
        assert_eq!(std::fs::read(&path).unwrap_or_default(), b"late");
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(path.with_extension("tmp"));
    }
}
