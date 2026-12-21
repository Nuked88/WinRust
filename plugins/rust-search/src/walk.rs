//! rs: drives that are not NTFS (FAT32, exFAT, ReFS). There is no MFT to read and no journal this code follows, so the
//! index is built by walking the folders, and built again when the drive says that a name on it changed. It is the same
//! `Index`, answered by the same pipe loop: a client cannot tell the two kinds of drive apart.
use super::*;
use std::sync::mpsc::{Receiver, SyncSender, sync_channel};
use windows_sys::Win32::System::Threading::{GetCurrentThread, SetThreadPriority, THREAD_MODE_BACKGROUND_BEGIN, THREAD_MODE_BACKGROUND_END};

/// Marks a snapshot as a walked drive's; the low half is the volume's serial number, so a reformatted or swapped drive
/// does not load the old one. A USN journal id is a FILETIME (0x01D…): the two never meet.
const WALK_ID: u64 = 0x5741_4C4B << 32; // "WALK"
/// `full_path` gives up after 256 names; nothing below that could be shown whole.
const MAX_DEPTH: u16 = 255;
/// A busy drive (a copy, a build) is walked again no sooner than this after the last walk…
const RESCAN_MIN: Duration = Duration::from_secs(30);
/// …and a huge one no later than this.
const RESCAN_MAX: Duration = Duration::from_secs(1800);
/// A drive that cannot be watched is walked on a timer.
const RESCAN_BLIND: Duration = Duration::from_secs(900);

/// One name in a folder. `dir`: a real folder, to be walked too.
struct Item {
    name: String,
    dir: bool,
}

/// A junction or a symlink is listed like a file and never entered: its target is indexed where it really is (or is on
/// another drive, which has its own index), and a link to its own parent would never end.
fn enter(attrs: u32) -> bool {
    attrs & (FILE_ATTRIBUTE_DIRECTORY | FILE_ATTRIBUTE_REPARSE_POINT) == FILE_ATTRIBUTE_DIRECTORY
}

/// The index of a tree. `list(folder path ending in '\', out)` adds what is in the folder and says whether it could be
/// read. Records are numbered from 1 as they are met; parent 0 is the root, as in an index read from the MFT. None when
/// the root itself cannot be read. Hidden and system names are kept, as the MFT scan keeps them.
fn walk_with(root: &str, mut list: impl FnMut(&str, &mut Vec<Item>) -> bool) -> Option<Index> {
    let mut idx = Index::new();
    let mut todo: Vec<(String, u32, u16)> = vec![(root.to_string(), 0, 0)]; // folder, its record, its depth
    let (mut next, mut items) = (1u32, Vec::new());
    while let Some((dir, rec, depth)) = todo.pop() {
        if !list(&dir, &mut items) && rec == 0 {
            return None;
        }
        for it in items.drain(..) {
            if next as usize >= MAX_REC {
                break;
            }
            idx.insert(next as u64, rec as u64, &it.name);
            if it.dir && depth < MAX_DEPTH {
                todo.push((format!("{dir}{}\\", it.name), next, depth + 1));
            }
            next += 1;
        }
    }
    // no shrink(): every record was written once, so there is no garbage to copy the arena for
    idx.ents.shrink_to_fit();
    idx.arena.shrink_to_fit();
    Some(idx)
}

fn list_dir(dir: &str, out: &mut Vec<Item>) -> bool {
    let pat: Vec<u16> = format!("\\\\?\\{dir}*").encode_utf16().chain([0]).collect(); // \\?\: paths past 260 characters
    let mut fd: WIN32_FIND_DATAW = unsafe { std::mem::zeroed() };
    // Basic: no 8.3 names; LARGE_FETCH: a folder of 100 000 files comes in few round trips
    let h = unsafe { FindFirstFileExW(pat.as_ptr(), FindExInfoBasic, &mut fd as *mut _ as _, FindExSearchNameMatch, ptr::null(), FIND_FIRST_EX_LARGE_FETCH) };
    if h == INVALID_HANDLE_VALUE {
        // an empty FAT root has not even "." in it; anything else: access denied, or gone since its parent was listed
        return unsafe { GetLastError() } == ERROR_FILE_NOT_FOUND;
    }
    loop {
        let name = &fd.cFileName[..fd.cFileName.iter().position(|&c| c == 0).unwrap_or(fd.cFileName.len())];
        if name != [b'.' as u16] && name != [b'.' as u16; 2] {
            out.push(Item { name: String::from_utf16_lossy(name), dir: enter(fd.dwFileAttributes) });
        }
        if unsafe { FindNextFileW(h, &mut fd) } == 0 {
            break;
        }
    }
    unsafe { FindClose(h) };
    true
}

/// Every file and folder name on `drive`. Needs no admin rights, but sees only the folders the caller may list.
pub(crate) fn scan(drive: char) -> Result<Index, String> {
    walk_with(&format!("{drive}:\\"), list_dir).ok_or_else(|| format!("cannot list the folders of {drive}:"))
}

/// The pause after a walk that took `took`: walking costs at most a tenth of the time, however busy the drive is.
fn rescan_gap(took: Duration) -> Duration {
    (took * 10).clamp(RESCAN_MIN, RESCAN_MAX)
}

/// Says "walk again" whenever a file or folder on the drive is made, deleted, renamed or moved. What changed is not read
/// (the buffer may overflow freely): the walk finds out. One message is kept at most; a second means the same.
fn watch(drive: char, tx: SyncSender<()>) {
    let root: Vec<u16> = format!("{drive}:\\").encode_utf16().chain([0]).collect();
    let mut buf = [0u32; 1024]; // DWORD-aligned, as the call wants it
    loop {
        let h = unsafe { CreateFileW(root.as_ptr(), FILE_LIST_DIRECTORY, FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE, ptr::null(), OPEN_EXISTING, FILE_FLAG_BACKUP_SEMANTICS, ptr::null_mut()) };
        if h != INVALID_HANDLE_VALUE {
            let mut n = 0u32;
            // Between two calls Windows keeps collecting for this handle, so nothing is lost while a walk runs.
            while unsafe { ReadDirectoryChangesW(h, buf.as_mut_ptr() as _, size_of_val(&buf) as u32, 1, FILE_NOTIFY_CHANGE_FILE_NAME | FILE_NOTIFY_CHANGE_DIR_NAME, &mut n, ptr::null_mut(), None) } != 0 || unsafe { GetLastError() } == ERROR_NOTIFY_ENUM_DIR {
                let _ = tx.try_send(());
            }
            unsafe { CloseHandle(h) };
        }
        // No change notices from this file system, or the volume went away: a walk now and then, and another try.
        thread::sleep(RESCAN_BLIND);
        let _ = tx.try_send(());
    }
}

/// Keeps the index current for as long as the process lives: one more walk for every `watch` message, the new index
/// swapped in whole. Queries are answered from the old one meanwhile; for the length of a walk both are in memory.
fn maintain(drive: char, sh: Arc<Mutex<Shared>>, rx: Receiver<()>) {
    while rx.recv().is_ok() {
        let t = Instant::now();
        // the walk must not be felt: lowest CPU, disk and memory priority (the first walk, before any answer, runs at full speed)
        unsafe { SetThreadPriority(GetCurrentThread(), THREAD_MODE_BACKGROUND_BEGIN) };
        let r = scan(drive);
        unsafe { SetThreadPriority(GetCurrentThread(), THREAD_MODE_BACKGROUND_END) };
        match r {
            Ok(idx) => {
                let mut g = sh.lock().unwrap();
                g.idx = idx;
                g.dirty = true;
            }
            Err(e) => eprintln!("{e}; the index stays as it was"),
        }
        thread::sleep(rescan_gap(t.elapsed())); // a change in the meantime waits in `rx`
    }
}

/// The saved index of this very volume. Only a head start: nobody recorded what changed since it was written.
fn load_saved(drive: char, id: u64) -> Option<Index> {
    let (idx, jid, _) = Index::read_from(&fs::read(index_path(drive)?).ok()?)?;
    (jid == id).then_some(idx)
}

/// The index of a walked drive, kept current from now on. The caller answers queries from it and saves it.
pub(crate) fn start(drive: char) -> Result<Arc<Mutex<Shared>>, String> {
    let id = WALK_ID | volume(drive).ok_or_else(|| format!("cannot read the volume in {drive}:"))?.1 as u64;
    let (tx, rx) = sync_channel(1);
    let t2 = tx.clone();
    thread::spawn(move || watch(drive, t2)); // before the first walk: what changes during it is walked again
    let t = Instant::now();
    let (idx, how) = match load_saved(drive, id) {
        Some(idx) => {
            let _ = tx.try_send(()); // answer from the snapshot at once, walk right behind it
            (idx, "loaded")
        }
        None => (scan(drive)?, "walked"),
    };
    eprintln!("{how} {} entries in {:?}", idx.len(), t.elapsed());
    let sh = Arc::new(Mutex::new(Shared { idx, jid: id, usn: 0, dirty: how == "walked" }));
    let s2 = sh.clone();
    thread::spawn(move || maintain(drive, s2, rx));
    Ok(sh)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn it(name: &str, dir: bool) -> Item {
        Item { name: name.into(), dir }
    }

    /// E:\ with Music\song.mp3, Music\Live\Song Live.MP3, readme.txt, a junction and a folder that cannot be read.
    fn tree(dir: &str, out: &mut Vec<Item>) -> bool {
        match dir {
            "E:\\" => out.extend([it("Music", true), it("readme.txt", false), it("Link to Music", false), it("Locked", true)]),
            "E:\\Music\\" => out.extend([it("song.mp3", false), it("Live", true)]),
            "E:\\Music\\Live\\" => out.push(it("Song Live.MP3", false)),
            "E:\\Locked\\" => return false,
            _ => panic!("{dir} was never listed as a folder"),
        }
        true
    }

    #[test]
    fn a_walked_tree_answers_like_a_scanned_one() {
        let idx = walk_with("E:\\", tree).unwrap();
        assert_eq!(idx.len(), 7);
        let (p, total) = query(&idx, 'E', &["song".into()], &[]);
        assert_eq!((total, p), (2, vec![r"E:\Music\song.mp3".to_string(), r"E:\Music\Live\Song Live.MP3".to_string()]));
        assert_eq!(query(&idx, 'E', &["readme".into()], &[]).0, vec![r"E:\readme.txt".to_string()], "a file in the root");
        assert_eq!(query(&idx, 'E', &["locked".into()], &[]).1, 1, "an unreadable folder is still a name");
        assert_eq!(query(&idx, 'E', &["link".into()], &[]).1, 1, "so is a junction");
        assert_eq!(idx.garbage, 0);
    }

    #[test]
    fn exclusions_hide_walked_paths_too() {
        let idx = walk_with("E:\\", tree).unwrap();
        assert_eq!(query(&idx, 'E', &["song".into()], &parse_excludes("live")).0, vec![r"E:\Music\song.mp3".to_string()]);
        assert_eq!(query(&idx, 'E', &["song".into()], &parse_excludes(r"E:\Music")).1, 0);
        assert_eq!(query(&idx, 'E', &["song".into()], &parse_excludes(r"C:\Music")).1, 2, "another drive's folder");
    }

    #[test]
    fn a_walked_index_survives_its_snapshot() {
        let idx = walk_with("E:\\", tree).unwrap();
        let (mut b, id) = (Vec::new(), WALK_ID | 0x1234_ABCD);
        idx.write_to(&mut b, id, 0).unwrap();
        let (back, jid, usn) = Index::read_from(&b).unwrap();
        assert_eq!((jid, usn, back.len()), (id, 0, 7));
        assert_eq!(query(&back, 'E', &["live.mp3".into()], &[]).0, vec![r"E:\Music\Live\Song Live.MP3".to_string()]);
    }

    #[test]
    fn links_are_not_entered_and_endless_trees_end() {
        assert!(enter(FILE_ATTRIBUTE_DIRECTORY) && enter(FILE_ATTRIBUTE_DIRECTORY | FILE_ATTRIBUTE_HIDDEN | FILE_ATTRIBUTE_SYSTEM));
        assert!(!enter(FILE_ATTRIBUTE_DIRECTORY | FILE_ATTRIBUTE_REPARSE_POINT), "a junction or a folder symlink");
        assert!(!enter(FILE_ATTRIBUTE_ARCHIVE) && !enter(FILE_ATTRIBUTE_REPARSE_POINT));
        // a folder in a folder in a folder… (a broken file system): the walk stops where no path could be shown any more
        let idx = walk_with("E:\\", |_, out| {
            out.push(it("d", true));
            true
        })
        .unwrap();
        assert_eq!(idx.len(), MAX_DEPTH as usize + 1);
        assert!(full_path(&idx, 'E', MAX_DEPTH as u32 + 1).starts_with(r"E:\d\d\"));
    }

    #[test]
    fn an_unreadable_root_is_an_error_and_an_empty_one_is_not() {
        assert!(walk_with("E:\\", |_, _| false).is_none());
        assert_eq!(walk_with("E:\\", |_, _| true).unwrap().len(), 0);
    }

    #[test]
    fn a_walk_takes_a_tenth_of_the_time_at_most() {
        assert_eq!(rescan_gap(Duration::from_millis(40)), RESCAN_MIN);
        assert_eq!(rescan_gap(Duration::from_secs(20)), Duration::from_secs(200));
        assert_eq!(rescan_gap(Duration::from_secs(3600)), RESCAN_MAX);
    }
}
