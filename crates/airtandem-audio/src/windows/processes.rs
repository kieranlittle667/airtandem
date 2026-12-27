//! Which processes belong to which app.

use std::{collections::HashMap, path::Path};

use windows::Win32::{
    Foundation::{CloseHandle, FILETIME, MAX_PATH},
    System::{
        Diagnostics::ToolHelp::{
            CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
        },
        Threading::{
            GetProcessTimes, OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
            QueryFullProcessImageNameW,
        },
    },
};

/// Web page components that many apps are built on. Their sound comes from a process of the
/// component's, so the app that started it is the one to name.
const WEB_VIEWS: [&str; 3] = ["msedgewebview2", "qtwebengineprocess", "cefsharp.browsersubprocess"];

/// The file name of a process, without its extension.
pub(super) fn process_name(pid: u32) -> Option<String> {
    // SAFETY: the handle is checked and closed; the buffer is as long as we say.
    unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buffer = [0u16; MAX_PATH as usize * 2];
        let mut length = buffer.len() as u32;
        let found = QueryFullProcessImageNameW(
            process,
            PROCESS_NAME_WIN32,
            windows_core::PWSTR(buffer.as_mut_ptr()),
            &mut length,
        );
        let _ = CloseHandle(process);
        found.ok()?;
        let path = String::from_utf16_lossy(&buffer[..length as usize]);
        Path::new(&path).file_stem().map(|s| s.to_string_lossy().into_owned())
    }
}

/// The app a process belongs to, and its file name: the process itself, or for a web page
/// component, the app showing the page. That app may play sound of its own too, so it's the one to
/// capture.
pub(super) fn app(pid: u32) -> Option<(u32, String)> {
    let name = process_name(pid)?;
    if !is_web_view(&name) {
        return Some((pid, name));
    }
    Some(host(pid, &parents(), started, process_name).unwrap_or((pid, name)))
}

fn is_web_view(name: &str) -> bool {
    WEB_VIEWS.iter().any(|view| name.eq_ignore_ascii_case(view))
}

/// The first program above `pid` that isn't a web page component. `None` if it has closed.
fn host(
    mut pid: u32,
    parents: &HashMap<u32, u32>,
    started: impl Fn(u32) -> Option<u64>,
    name: impl Fn(u32) -> Option<String>,
) -> Option<(u32, String)> {
    for _ in 0..32 {
        pid = parent(pid, parents, &started)?;
        let found = name(pid)?;
        if !is_web_view(&found) {
            return Some((pid, found));
        }
    }
    None
}

/// The process that started `pid`. One that began after it is a different process with a reused
/// number.
fn parent(pid: u32, parents: &HashMap<u32, u32>, started: impl Fn(u32) -> Option<u64>) -> Option<u32> {
    let parent = parents.get(&pid).copied().filter(|p| *p != 0)?;
    (started(parent)? <= started(pid)?).then_some(parent)
}

/// Whether `pid` is `root` or was started by it, however indirectly. `started` gives when a
/// process began.
pub(super) fn descends(pid: u32, root: u32, parents: &HashMap<u32, u32>, started: impl Fn(u32) -> Option<u64>) -> bool {
    generation(pid, root, parents, started).is_some()
}

/// How many steps below `root` a process is, if it's `root` or was started by it.
fn generation(
    mut pid: u32,
    root: u32,
    parents: &HashMap<u32, u32>,
    started: impl Fn(u32) -> Option<u64>,
) -> Option<usize> {
    for steps in 0..32 {
        if pid == root {
            return Some(steps);
        }
        pid = parent(pid, parents, &started)?;
    }
    None
}

/// Which of the processes `playing` have to be captured as well to hear all of `root`. Capturing a
/// process takes in the ones it started itself, but not the ones those started. None is taken in
/// twice, as it would be heard twice.
pub(super) fn left_out(
    playing: &[u32],
    root: u32,
    parents: &HashMap<u32, u32>,
    started: impl Fn(u32) -> Option<u64>,
) -> Vec<u32> {
    let mut below: Vec<(usize, u32)> =
        playing.iter().filter_map(|pid| Some((generation(*pid, root, parents, &started)?, *pid))).collect();
    // From the top down, so whatever takes in a process is settled before it is.
    below.sort_unstable();
    let mut captured = vec![root];
    for (_, pid) in below {
        if !captured.contains(&pid) && !parents.get(&pid).is_some_and(|parent| captured.contains(parent)) {
            captured.push(pid);
        }
    }
    captured.split_off(1)
}

/// Every process's parent.
pub(super) fn parents() -> HashMap<u32, u32> {
    let mut found = HashMap::new();
    // SAFETY: the entry's size is set as the API asks, and the snapshot is closed.
    unsafe {
        let Ok(snapshot) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else { return found };
        let mut entry = PROCESSENTRY32W { dwSize: size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
        let mut more = Process32FirstW(snapshot, &mut entry).is_ok();
        while more {
            found.insert(entry.th32ProcessID, entry.th32ParentProcessID);
            more = Process32NextW(snapshot, &mut entry).is_ok();
        }
        let _ = CloseHandle(snapshot);
    }
    found
}

/// When a process began.
pub(super) fn started(pid: u32) -> Option<u64> {
    let (mut created, mut other) = (FILETIME::default(), [FILETIME::default(); 3]);
    let [exited, kernel, user] = &mut other;
    // SAFETY: the handle is checked and closed; the times outlive the call.
    unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let read = GetProcessTimes(process, &mut created, exited, kernel, user);
        let _ = CloseHandle(process);
        read.ok()?;
    }
    Some((u64::from(created.dwHighDateTime) << 32) | u64::from(created.dwLowDateTime))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_web_view_is_named_after_the_app_showing_it() {
        // 1 is the app, 2 its web view, and 3 the web view's sound. 4's app has closed, and 5 now
        // has its number.
        let parents = HashMap::from([(1, 0), (2, 1), (3, 2), (4, 5), (5, 0)]);
        let started = |pid: u32| Some(u64::from(pid));
        let name = |pid: u32| Some(if [2, 3, 4].contains(&pid) { "msedgewebview2" } else { "Player" }.to_owned());
        assert_eq!(host(3, &parents, started, name), Some((1, "Player".to_owned())));
        assert_eq!(host(4, &parents, started, name), None);
        assert!(is_web_view("MSEdgeWebView2") && !is_web_view("msedge"));
    }

    #[test]
    fn only_processes_the_app_started_belong_to_it() {
        // 1 started 2, which started 3. 5 says 1 started it, but began before 1 did.
        let parents = HashMap::from([(1, 0), (2, 1), (3, 2), (4, 0), (5, 1)]);
        let started = |pid: u32| Some(if pid == 5 { 0 } else { u64::from(pid) });
        for (pid, ours) in [(1, true), (2, true), (3, true), (4, false), (5, false), (6, false)] {
            assert_eq!(descends(pid, 1, &parents, started), ours, "{pid}");
        }
    }

    #[test]
    fn every_process_is_captured_once() {
        // 1 started 2, which started 3, which started 4, which started 5. 6 is another app.
        let parents = HashMap::from([(1, 0), (2, 1), (3, 2), (4, 3), (5, 4), (6, 0)]);
        let left_out = |playing: &[u32]| left_out(playing, 1, &parents, |pid| Some(u64::from(pid)));
        assert_eq!(left_out(&[1, 2, 6]), []);
        assert_eq!(left_out(&[3]), [3]);
        assert_eq!(left_out(&[4, 3, 3, 1]), [3]);
        assert_eq!(left_out(&[4, 2]), [4]);
        assert_eq!(left_out(&[5, 3]), [3, 5]);
    }
}
