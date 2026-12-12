//! An app's own entries for the right-click menu: what the Windows
//! taskbar shows above "pin" and "close" (Chrome's "New incognito
//! window", recently closed tabs, a program's recent files...).
//!
//! Two sources, both read-only:
//!   - The tasks and custom lists a program registers. Windows keeps them
//!     as a file per program in `Recent\CustomDestinations`, each a
//!     sequence of saved shortcuts. The files are named by a hash of the
//!     program's id; rather than rely on that hash, every file is read and
//!     the one whose shortcuts start this program is taken.
//!   - Recent files, through the shell's own "application document lists"
//!     for programs that have an app id.
//!
//! Everything here answers "nothing" on any error: a menu without extra
//! entries is fine, a crash is not. No indexing, no unwrap.

use std::collections::HashMap;
use std::ffi::c_void;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::SystemTime;

use windows::core::{Interface, GUID, PCWSTR};
use windows::Win32::Foundation::PROPERTYKEY;
use windows::Win32::System::Com::StructuredStorage::PropVariantToStringAlloc;
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, IPersistStream, IStream, CLSCTX_INPROC_SERVER,
    COINIT_APARTMENTTHREADED, STREAM_SEEK_SET,
};
use windows::Win32::UI::Shell::Common::IObjectArray;
use windows::Win32::UI::Shell::PropertiesSystem::IPropertyStore;
use windows::Win32::UI::Shell::{
    ApplicationDocumentLists, IApplicationDocumentLists, IShellItem, IShellLinkW, SHCreateMemStream,
    SHLoadIndirectString, ShellLink, ADLT_RECENT, SIGDN_FILESYSPATH, SIGDN_NORMALDISPLAY,
};

use crate::util;

/// One entry: what the menu shows and what it starts.
#[derive(Clone)]
pub struct JumpItem {
    pub title: String,
    /// Heading it belongs under ("" for the program's tasks).
    pub group: String,
    pub target: String,
    pub args: String,
    pub dir: String,
}

/// System.Title: the text of a jump-list entry.
const PKEY_TITLE: PROPERTYKEY = PROPERTYKEY {
    fmtid: GUID::from_u128(0xF29F85E0_4FF9_1068_AB91_08002B27B3D9),
    pid: 2,
};

const MAX_FILE: u64 = 2 * 1024 * 1024;
const MAX_CATEGORIES: u32 = 24;
const MAX_PER_CATEGORY: u32 = 40;
const MAX_ITEMS: usize = 14;
const MAX_RECENT: u32 = 6;
/// Marks the end of each category in a CustomDestinations file.
const FOOTER: u32 = 0xBABF_FBAB;

/// Parsed files, kept until the file changes.
static CACHE: Mutex<Option<HashMap<PathBuf, (Option<SystemTime>, Vec<JumpItem>)>>> = Mutex::new(None);

unsafe fn read_exact(stream: &IStream, buf: &mut [u8]) -> bool {
    let mut got = 0u32;
    let hr = stream.Read(buf.as_mut_ptr() as *mut c_void, buf.len() as u32, Some(&mut got));
    hr.is_ok() && got as usize == buf.len()
}

unsafe fn read_u32(stream: &IStream) -> Option<u32> {
    let mut b = [0u8; 4];
    read_exact(stream, &mut b).then(|| u32::from_le_bytes(b))
}

unsafe fn read_u16(stream: &IStream) -> Option<u16> {
    let mut b = [0u8; 2];
    read_exact(stream, &mut b).then(|| u16::from_le_bytes(b))
}

/// "@C:\...\app.dll,-123" style texts name a string inside a file.
unsafe fn plain_text(s: String) -> String {
    if !s.starts_with('@') {
        return s;
    }
    let src = util::wide(&s);
    let mut out = [0u16; 512];
    match SHLoadIndirectString(PCWSTR(src.as_ptr()), &mut out, None) {
        Ok(()) => util::from_wide(&out),
        Err(_) => String::new(),
    }
}

/// What a saved shortcut shows and starts. None for separators and for
/// shortcuts without a text or a target.
unsafe fn item_of(link: &IShellLinkW, group: &str) -> Option<JumpItem> {
    let mut title = String::new();
    if let Ok(store) = link.cast::<IPropertyStore>() {
        if let Ok(value) = store.GetValue(&PKEY_TITLE) {
            if let Ok(p) = PropVariantToStringAlloc(&value) {
                title = p.to_string().unwrap_or_default();
                CoTaskMemFree(Some(p.0 as *const c_void));
            }
        }
    }
    if title.is_empty() {
        let mut buf = [0u16; 1024];
        if link.GetDescription(&mut buf).is_ok() {
            title = util::from_wide(&buf);
        }
    }
    let title = plain_text(title).trim().to_string();

    let mut path = [0u16; 1024];
    let _ = link.GetPath(&mut path, std::ptr::null_mut(), 0);
    let target = util::from_wide(&path);
    if title.is_empty() || target.is_empty() {
        return None;
    }
    let mut args = vec![0u16; 8192];
    let args = if link.GetArguments(&mut args).is_ok() { util::from_wide(&args) } else { String::new() };
    let mut dir = [0u16; 1024];
    let dir = if link.GetWorkingDirectory(&mut dir).is_ok() { util::from_wide(&dir) } else { String::new() };
    Some(JumpItem {
        title: title.chars().take(120).collect(),
        group: group.to_string(),
        target,
        args,
        dir,
    })
}

/// Reads `count` saved shortcuts from the stream. False if the stream did
/// not hold what was expected (then nothing after it can be trusted).
unsafe fn read_links(stream: &IStream, count: u32, group: &str, out: &mut Vec<JumpItem>) -> bool {
    for _ in 0..count.min(MAX_PER_CATEGORY) {
        let mut clsid = [0u8; 16];
        if !read_exact(stream, &mut clsid) {
            return false;
        }
        if GUID::from_u128(u128::from_be_bytes(guid_be(&clsid))) != ShellLink {
            return false;
        }
        let Ok(link) = CoCreateInstance::<_, IShellLinkW>(&ShellLink, None, CLSCTX_INPROC_SERVER) else {
            return false;
        };
        let Ok(persist) = link.cast::<IPersistStream>() else { return false };
        if persist.Load(stream).is_err() {
            return false;
        }
        if let Some(item) = item_of(&link, group) {
            out.push(item);
        }
    }
    count <= MAX_PER_CATEGORY
}

/// A GUID as stored in a file (first three fields little-endian) turned
/// into the byte order `GUID::from_u128` expects.
fn guid_be(b: &[u8; 16]) -> [u8; 16] {
    [
        b[3], b[2], b[1], b[0], b[5], b[4], b[7], b[6], b[8], b[9], b[10], b[11], b[12], b[13], b[14], b[15],
    ]
}

/// Every entry of one CustomDestinations file, as far as it can be read.
unsafe fn parse_custom(bytes: &[u8]) -> Vec<JumpItem> {
    let mut out = Vec::new();
    let Some(stream) = SHCreateMemStream(Some(bytes)) else { return out };
    // Header: version, number of categories, reserved.
    let (Some(_version), Some(categories), Some(_)) = (read_u32(&stream), read_u32(&stream), read_u32(&stream))
    else {
        return out;
    };
    for _ in 0..categories.min(MAX_CATEGORIES) {
        let Some(kind) = read_u32(&stream) else { break };
        let ok = match kind {
            // A list with a name of the program's choosing.
            0 => {
                let Some(len) = read_u16(&stream) else { break };
                let mut raw = vec![0u8; len as usize * 2];
                if !read_exact(&stream, &mut raw) {
                    break;
                }
                let name: Vec<u16> = raw.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
                let name = plain_text(String::from_utf16_lossy(&name)).trim().to_string();
                let Some(count) = read_u32(&stream) else { break };
                read_links(&stream, count, &name, &mut out)
            }
            // "Frequent" / "Recent": only a number, the entries live elsewhere.
            1 => read_u32(&stream).is_some(),
            // The program's tasks.
            2 => {
                let Some(count) = read_u32(&stream) else { break };
                read_links(&stream, count, "", &mut out)
            }
            _ => false,
        };
        if !ok || read_u32(&stream) != Some(FOOTER) {
            break;
        }
    }
    if out.is_empty() {
        scan_links(bytes, &stream, &mut out);
    }
    out
}

/// A second way to read such a file, for when it is not laid out as
/// expected: every saved shortcut starts with the same 20 bytes (the
/// shortcut class id and the shortcut header), so look for those and load
/// from there. The headings are lost this way.
unsafe fn scan_links(bytes: &[u8], stream: &IStream, out: &mut Vec<JumpItem>) {
    const MARK: [u8; 20] = [
        0x01, 0x14, 0x02, 0x00, 0x00, 0x00, 0x00, 0x00, 0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46, 0x4C, 0x00,
        0x00, 0x00,
    ];
    let mut at = 0usize;
    while out.len() < MAX_PER_CATEGORY as usize {
        let Some(rest) = bytes.get(at..) else { break };
        let Some(found) = rest.windows(MARK.len()).position(|w| w == MARK) else { break };
        let start = at + found + 16; // the shortcut itself, after the class id
        at = start;
        if stream.Seek(start as i64, STREAM_SEEK_SET, None).is_err() {
            break;
        }
        let Ok(link) = CoCreateInstance::<_, IShellLinkW>(&ShellLink, None, CLSCTX_INPROC_SERVER) else { break };
        let Ok(persist) = link.cast::<IPersistStream>() else { break };
        if persist.Load(stream).is_ok() {
            if let Some(item) = item_of(&link, "") {
                out.push(item);
            }
        }
    }
}

fn custom_dir() -> Option<PathBuf> {
    Some(PathBuf::from(std::env::var_os("APPDATA")?).join("Microsoft\\Windows\\Recent\\CustomDestinations"))
}

/// The registered entries of the program that runs from one of `exes`
/// (full paths, lower case).
unsafe fn custom_items(exes: &[String]) -> Vec<JumpItem> {
    let Some(dir) = custom_dir() else { return Vec::new() };
    let Ok(rd) = std::fs::read_dir(dir) else { return Vec::new() };
    let mut guard = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    let cache = guard.get_or_insert_with(HashMap::new);
    let mut seen: Vec<PathBuf> = Vec::new();
    let mut best: Vec<JumpItem> = Vec::new();
    for entry in rd.flatten().take(400) {
        let path = entry.path();
        let named_right = path
            .extension()
            .map(|x| x.to_string_lossy().eq_ignore_ascii_case("customDestinations-ms"))
            .unwrap_or(false);
        let Ok(meta) = entry.metadata() else { continue };
        if !named_right || meta.len() == 0 || meta.len() > MAX_FILE {
            continue;
        }
        let modified = meta.modified().ok();
        let fresh = cache.get(&path).map(|(m, _)| *m == modified).unwrap_or(false);
        if !fresh {
            let items = std::fs::read(&path).map(|b| parse_custom(&b)).unwrap_or_default();
            cache.insert(path.clone(), (modified, items));
        }
        if let Some((_, items)) = cache.get(&path) {
            let own = items.iter().filter(|i| exes.contains(&i.target.to_lowercase())).count();
            // The file whose entries start this program; if several do,
            // the one with the most.
            if own > 0 && own * 2 >= items.len() && items.len() > best.len() {
                best = items.clone();
            }
        }
        seen.push(path);
    }
    cache.retain(|p, _| seen.contains(p));
    best
}

/// The program's recent files, for programs with an app id.
unsafe fn recent_items(aumid: &str) -> Vec<JumpItem> {
    let mut out = Vec::new();
    let Ok(lists) = CoCreateInstance::<_, IApplicationDocumentLists>(&ApplicationDocumentLists, None, CLSCTX_INPROC_SERVER)
    else {
        return out;
    };
    let id = util::wide(aumid);
    if lists.SetAppID(PCWSTR(id.as_ptr())).is_err() {
        return out;
    }
    let Ok(array) = lists.GetList::<IObjectArray>(ADLT_RECENT, MAX_RECENT) else { return out };
    let count = array.GetCount().unwrap_or(0).min(MAX_RECENT);
    for i in 0..count {
        if let Ok(item) = array.GetAt::<IShellItem>(i) {
            let text = |kind| -> String {
                match item.GetDisplayName(kind) {
                    Ok(p) => {
                        let s = p.to_string().unwrap_or_default();
                        CoTaskMemFree(Some(p.0 as *const c_void));
                        s
                    }
                    Err(_) => String::new(),
                }
            };
            let (title, target) = (text(SIGDN_NORMALDISPLAY), text(SIGDN_FILESYSPATH));
            if !title.is_empty() && !target.is_empty() {
                out.push(JumpItem {
                    title: title.chars().take(120).collect(),
                    group: "Son kullanılanlar".to_string(),
                    target,
                    args: String::new(),
                    dir: String::new(),
                });
            }
        } else if let Ok(link) = array.GetAt::<IShellLinkW>(i) {
            if let Some(item) = item_of(&link, "Son kullanılanlar") {
                out.push(item);
            }
        }
    }
    out
}

/// The entries for a program: `exes` are the files it may run from (full
/// paths, lower case), `aumid` its app id if it has one. Runs on a thread
/// of its own, set up for the shell, and never takes long: a menu waits
/// for it.
pub fn read(exes: Vec<String>, aumid: Option<String>) -> Vec<JumpItem> {
    let worker = std::thread::spawn(move || unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let mut items = if exes.is_empty() { Vec::new() } else { custom_items(&exes) };
        if let Some(id) = aumid.filter(|a| !a.is_empty()) {
            // Programs that list their own recent entries are not doubled.
            if !items.iter().any(|i| !i.group.is_empty()) {
                items.extend(recent_items(&id));
            }
        }
        // Tasks first, then the lists, as on the taskbar.
        items.sort_by_key(|i| !i.group.is_empty());
        items.truncate(MAX_ITEMS);
        items
    });
    worker.join().unwrap_or_default()
}
