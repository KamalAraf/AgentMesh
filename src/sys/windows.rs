//! Windows: named pipes with ACL, user SID, cryptographic random numbers, local time,
//! worker Job Objects, user PATH.

use std::fs::{File, OpenOptions};
use std::io;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::os::windows::process::CommandExt;
use std::process::{Child, Command};
use std::ptr::{null, null_mut};
use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_PIPE_BUSY, ERROR_PIPE_CONNECTED, GetLastError, HANDLE, INVALID_HANDLE_VALUE, LocalFree,
    STILL_ACTIVE, SYSTEMTIME, WAIT_OBJECT_0,
};
use windows_sys::Win32::Security::Authorization::{
    ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
use windows_sys::Win32::Security::Cryptography::{BCRYPT_USE_SYSTEM_PREFERRED_RNG, BCryptGenRandom};
use windows_sys::Win32::Security::{
    GetTokenInformation, PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES, TOKEN_QUERY, TOKEN_USER, TokenUser,
};
use windows_sys::Win32::Storage::FileSystem::{FILE_FLAG_FIRST_PIPE_INSTANCE, FlushFileBuffers, PIPE_ACCESS_DUPLEX};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS, TH32CS_SNAPTHREAD,
    THREADENTRY32, Thread32First, Thread32Next,
};
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    JOBOBJECT_BASIC_ACCOUNTING_INFORMATION, JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectBasicAccountingInformation,
    JobObjectExtendedLimitInformation, QueryInformationJobObject, SetInformationJobObject, TerminateJobObject,
};
use windows_sys::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, PIPE_READMODE_BYTE, PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE,
    PIPE_UNLIMITED_INSTANCES, PIPE_WAIT, WaitNamedPipeW,
};
use windows_sys::Win32::System::Threading::{
    GetCurrentProcess, GetExitCodeProcess, OpenProcess, OpenProcessToken, OpenThread,
    PROCESS_QUERY_LIMITED_INFORMATION, ResumeThread, THREAD_SUSPEND_RESUME, WaitForSingleObject,
};
use windows_sys::Win32::System::Time::SystemTimeToTzSpecificLocalTime;

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn from_wide_ptr(p: *const u16) -> String {
    let mut len = 0;
    // SAFETY: p is a 0-terminated wide string returned by the API.
    unsafe {
        while *p.add(len) != 0 {
            len += 1;
        }
        String::from_utf16_lossy(std::slice::from_raw_parts(p, len))
    }
}

const CREATE_SUSPENDED: u32 = 0x0000_0004;
const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// One client connection to the broker.
pub type Conn = File;

/// The broker's endpoint. Binding it is also the singleton lock (first pipe instance).
pub struct Listener {
    name: String,
    sec: PipeSecurity,
    next: File,
}

impl Listener {
    pub fn bind(name: &str) -> io::Result<Listener> {
        let sec = PipeSecurity::current_user_only()?;
        let next = create_pipe_instance(name, &sec, true)?;
        Ok(Listener { name: name.to_string(), sec, next })
    }

    /// Waits for a client; a new instance is created right away, so later clients do not find the pipe busy.
    pub fn accept(&mut self) -> io::Result<Conn> {
        wait_for_client(&self.next)?;
        let next = create_pipe_instance(&self.name, &self.sec, false)?;
        Ok(std::mem::replace(&mut self.next, next))
    }
}

/// Connects to the broker. NotFound = no broker listening.
pub fn connect(name: &str) -> io::Result<Conn> {
    connect_pipe(name)
}

/// Ensures the written data is read by the client before the process exits.
pub fn flush(conn: &Conn) {
    flush_pipe(conn)
}

/// No console window for a console program started by a windowless process.
pub fn hide_window(cmd: &mut Command) {
    cmd.creation_flags(CREATE_NO_WINDOW);
}

/// For the background broker: invisible console (not DETACHED_PROCESS, so its console children such
/// as git inherit it instead of each opening a window), own process group, no inherited std handles.
pub fn detach(cmd: &mut Command) {
    stop_inheriting_std_handles();
    cmd.creation_flags(CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP);
}

/// Starts the program suspended, puts it in a Job Object and only then resumes it: every process
/// it spawns stays in the job, so the whole tree can be terminated.
pub fn spawn_tree(cmd: &mut Command) -> io::Result<(Child, Job)> {
    let job = Job::new()?;
    let mut child = cmd.creation_flags(CREATE_SUSPENDED | CREATE_NO_WINDOW).spawn()?;
    if let Err(e) = job.assign(&child).and_then(|()| resume_process(child.id())) {
        let _ = child.kill();
        let _ = child.wait();
        return Err(e);
    }
    Ok((child, job))
}

fn pipe_path(name: &str) -> String {
    format!(r"\\.\pipe\{name}")
}

/// Text SID of the process user, for example `S-1-5-21-…`.
fn current_user_sid() -> io::Result<String> {
    // SAFETY: Win32 calls with buffers sized as the API requires; handle closed.
    unsafe {
        let mut token: HANDLE = null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
            return Err(io::Error::last_os_error());
        }
        let mut len = 0u32;
        GetTokenInformation(token, TokenUser, null_mut(), 0, &mut len);
        // u64 buffer to get the correct alignment for TOKEN_USER.
        let mut buf = vec![0u64; (len as usize).div_ceil(8)];
        let ok = GetTokenInformation(token, TokenUser, buf.as_mut_ptr().cast(), len, &mut len);
        CloseHandle(token);
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        let tu = &*(buf.as_ptr() as *const TOKEN_USER);
        let mut s: *mut u16 = null_mut();
        if ConvertSidToStringSidW(tu.User.Sid, &mut s) == 0 {
            return Err(io::Error::last_os_error());
        }
        let out = from_wide_ptr(s);
        LocalFree(s.cast());
        Ok(out)
    }
}

/// Security descriptor: full access for the current user only, nobody else
/// (the default DACL of a pipe would give read access to Everyone and anonymous users).
struct PipeSecurity {
    sd: PSECURITY_DESCRIPTOR,
}

// SAFETY: the descriptor is immutable memory allocated by LocalAlloc, only ever read.
unsafe impl Send for PipeSecurity {}
unsafe impl Sync for PipeSecurity {}

impl PipeSecurity {
    fn current_user_only() -> io::Result<PipeSecurity> {
        let sddl = wide(&format!("D:P(A;;GA;;;{})", current_user_sid()?));
        let mut sd: PSECURITY_DESCRIPTOR = null_mut();
        // SAFETY: sddl is 0-terminated; sd is freed in Drop.
        let ok = unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(sddl.as_ptr(), SDDL_REVISION_1, &mut sd, null_mut())
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(PipeSecurity { sd })
    }
}

impl Drop for PipeSecurity {
    fn drop(&mut self) {
        // SAFETY: allocated by ConvertStringSecurityDescriptorToSecurityDescriptorW.
        unsafe {
            LocalFree(self.sd);
        }
    }
}

/// Creates a server instance of the pipe. With `first = true` it fails if the pipe already exists:
/// this is the singleton lock (no lock file).
fn create_pipe_instance(name: &str, sec: &PipeSecurity, first: bool) -> io::Result<File> {
    let path = wide(&pipe_path(name));
    let attrs = SECURITY_ATTRIBUTES {
        nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: sec.sd,
        bInheritHandle: 0,
    };
    let open_mode = PIPE_ACCESS_DUPLEX | if first { FILE_FLAG_FIRST_PIPE_INSTANCE } else { 0 };
    // SAFETY: valid parameters; the handle goes to File, which closes it.
    let h = unsafe {
        CreateNamedPipeW(
            path.as_ptr(),
            open_mode,
            PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
            PIPE_UNLIMITED_INSTANCES,
            64 * 1024,
            64 * 1024,
            0,
            &attrs,
        )
    };
    if h == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: valid handle owned by us.
    Ok(unsafe { File::from_raw_handle(h) })
}

/// Waits (blocking, without using CPU) for a client to connect to the instance.
fn wait_for_client(pipe: &File) -> io::Result<()> {
    // SAFETY: valid pipe handle, synchronous I/O.
    let ok = unsafe { ConnectNamedPipe(pipe.as_raw_handle(), null_mut()) };
    if ok == 0 && unsafe { GetLastError() } != ERROR_PIPE_CONNECTED {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// Ensures the written data is read by the client before closing.
fn flush_pipe(pipe: &File) {
    // SAFETY: valid handle.
    unsafe {
        FlushFileBuffers(pipe.as_raw_handle());
    }
}

/// Connects to the broker. NotFound = no broker listening.
fn connect_pipe(name: &str) -> io::Result<File> {
    let path = pipe_path(name);
    let wpath = wide(&path);
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        match OpenOptions::new().read(true).write(true).open(&path) {
            Ok(f) => return Ok(f),
            Err(e) if e.raw_os_error() == Some(ERROR_PIPE_BUSY as i32) && Instant::now() < deadline => {
                // All instances busy: wait for the broker to create a new one.
                // SAFETY: 0-terminated string.
                unsafe {
                    WaitNamedPipeW(wpath.as_ptr(), 1000);
                }
            }
            Err(e) => return Err(e),
        }
    }
}

pub fn random_bytes(n: usize) -> io::Result<Vec<u8>> {
    let mut buf = vec![0u8; n];
    // SAFETY: n-byte buffer; no algorithm handle with the system-preferred flag.
    let status = unsafe { BCryptGenRandom(null_mut(), buf.as_mut_ptr(), n as u32, BCRYPT_USE_SYSTEM_PREFERRED_RNG) };
    if status != 0 {
        return Err(io::Error::other(format!("BCryptGenRandom: 0x{status:08x}")));
    }
    Ok(buf)
}

/// `2026-12-09T08:46:39Z` -> `09:46:39` in local time (daylight saving included).
pub fn local_hms(ts: &str) -> String {
    let Some((y, mo, d, h, mi, s)) = crate::model::parse_rfc3339(ts) else {
        return ts.to_string();
    };
    let utc = SYSTEMTIME {
        wYear: y,
        wMonth: mo,
        wDayOfWeek: 0,
        wDay: d,
        wHour: h,
        wMinute: mi,
        wSecond: s,
        wMilliseconds: 0,
    };
    let mut local = utc;
    // SAFETY: valid structures; null = current time zone.
    if unsafe { SystemTimeToTzSpecificLocalTime(null(), &utc, &mut local) } == 0 {
        local = utc;
    }
    format!("{:02}:{:02}:{:02}", local.wHour, local.wMinute, local.wSecond)
}

/// Makes stdin/stdout/stderr of this process non-inheritable. Call it before launching
/// the detached broker: otherwise the broker would inherit the pipe from which whoever ran `start`
/// reads the output (a test, an agent's Bash tool) and that reader would never see the end.
fn stop_inheriting_std_handles() {
    use windows_sys::Win32::Foundation::{HANDLE_FLAG_INHERIT, SetHandleInformation};
    use windows_sys::Win32::System::Console::{GetStdHandle, STD_ERROR_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE};
    for which in [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE] {
        // SAFETY: standard handles of the process; only the inheritance flag is changed.
        unsafe {
            let h = GetStdHandle(which);
            if !h.is_null() && h != INVALID_HANDLE_VALUE {
                SetHandleInformation(h, HANDLE_FLAG_INHERIT, 0);
            }
        }
    }
}

/// Enables ANSI colors in the console; returns false if the output is not a console.
pub fn enable_ansi() -> bool {
    use windows_sys::Win32::System::Console::{
        ENABLE_VIRTUAL_TERMINAL_PROCESSING, GetConsoleMode, GetStdHandle, STD_OUTPUT_HANDLE, SetConsoleMode,
    };
    // SAFETY: standard handle of the process; no memory involved.
    unsafe {
        let h = GetStdHandle(STD_OUTPUT_HANDLE);
        let mut mode = 0;
        if GetConsoleMode(h, &mut mode) == 0 {
            return false;
        }
        SetConsoleMode(h, mode | ENABLE_VIRTUAL_TERMINAL_PROCESSING) != 0
    }
}

/// Job Object holding a worker and all its descendants. Closing it (even because the
/// broker crashed) terminates them all: `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`.
pub struct Job(OwnedHandle);

impl Job {
    fn new() -> io::Result<Job> {
        // SAFETY: handle just created and owned by OwnedHandle; structure zero-initialized.
        unsafe {
            let h = CreateJobObjectW(null(), null());
            if h.is_null() {
                return Err(io::Error::last_os_error());
            }
            let job = Job(OwnedHandle::from_raw_handle(h));
            let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            let size = std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32;
            if SetInformationJobObject(h, JobObjectExtendedLimitInformation, (&raw const info).cast(), size) == 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(job)
        }
    }

    fn assign(&self, process: &impl AsRawHandle) -> io::Result<()> {
        // SAFETY: both handles are valid for the duration of the call.
        if unsafe { AssignProcessToJobObject(self.0.as_raw_handle(), process.as_raw_handle()) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    /// Terminates all processes in the job.
    pub fn terminate(&self) {
        // SAFETY: valid handle; an already empty job is not an error.
        unsafe { TerminateJobObject(self.0.as_raw_handle(), 1) };
    }

    /// Processes still alive in the job.
    pub fn active_processes(&self) -> io::Result<u32> {
        // SAFETY: buffer of the declared size.
        unsafe {
            let mut info: JOBOBJECT_BASIC_ACCOUNTING_INFORMATION = std::mem::zeroed();
            let size = std::mem::size_of::<JOBOBJECT_BASIC_ACCOUNTING_INFORMATION>() as u32;
            if QueryInformationJobObject(
                self.0.as_raw_handle(),
                JobObjectBasicAccountingInformation,
                (&raw mut info).cast(),
                size,
                null_mut(),
            ) == 0
            {
                Err(io::Error::last_os_error())
            } else {
                Ok(info.ActiveProcesses)
            }
        }
    }
}

/// Resumes the threads of a process started with `CREATE_SUSPENDED` (std does not expose the handle
/// of the main thread, so it is found with Toolhelp).
fn resume_process(pid: u32) -> io::Result<()> {
    // SAFETY: snapshot and threads opened here and closed before returning; THREADENTRY32 with dwSize.
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0);
        if snap == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        let snap = OwnedHandle::from_raw_handle(snap);
        let mut entry: THREADENTRY32 = std::mem::zeroed();
        entry.dwSize = std::mem::size_of::<THREADENTRY32>() as u32;
        let mut resumed = 0;
        let mut more = Thread32First(snap.as_raw_handle(), &mut entry) != 0;
        while more {
            if entry.th32OwnerProcessID == pid {
                let t = OpenThread(THREAD_SUSPEND_RESUME, 0, entry.th32ThreadID);
                if !t.is_null() {
                    ResumeThread(t);
                    CloseHandle(t);
                    resumed += 1;
                }
            }
            more = Thread32Next(snap.as_raw_handle(), &mut entry) != 0;
        }
        if resumed == 0 {
            return Err(io::Error::other(format!("no thread to resume for process {pid}")));
        }
    }
    Ok(())
}

/// Waits for a process to end, up to `timeout`; true if it has exited.
pub fn wait_process(child: &mut Child, timeout: Duration) -> bool {
    let ms = timeout.as_millis().min(u128::from(u32::MAX - 1)) as u32;
    // SAFETY: process handle valid for the duration of the call.
    unsafe { WaitForSingleObject(child.as_raw_handle(), ms) == WAIT_OBJECT_0 }
}

/// Chain of ancestor processes of `pid`, from the parent upward (at most `depth`). A reused pid
/// can create apparent cycles: stop at the first repeated one.
pub fn ancestors(pid: u32, depth: usize) -> Vec<u32> {
    let mut parent = std::collections::HashMap::new();
    // SAFETY: snapshot opened here and closed by OwnedHandle; PROCESSENTRY32W with dwSize.
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snap == INVALID_HANDLE_VALUE {
            return vec![];
        }
        let snap = OwnedHandle::from_raw_handle(snap);
        let mut entry: PROCESSENTRY32W = std::mem::zeroed();
        entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
        let mut more = Process32FirstW(snap.as_raw_handle(), &mut entry) != 0;
        while more {
            parent.insert(entry.th32ProcessID, entry.th32ParentProcessID);
            more = Process32NextW(snap.as_raw_handle(), &mut entry) != 0;
        }
    }
    let mut chain = Vec::new();
    let mut cur = pid;
    while chain.len() < depth {
        match parent.get(&cur) {
            Some(&p) if p != 0 && p != pid && !chain.contains(&p) => {
                chain.push(p);
                cur = p;
            }
            _ => break,
        }
    }
    chain
}

/// true if the process exists and is still running.
pub fn process_alive(pid: u32) -> bool {
    // SAFETY: handle opened and closed here.
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if h.is_null() {
            return false;
        }
        let mut code = 0u32;
        let ok = GetExitCodeProcess(h, &mut code) != 0;
        CloseHandle(h);
        ok && code == STILL_ACTIVE as u32
    }
}

/// PATH with `dir` appended, or None if it is already there (comparison ignores case and a trailing `\`).
fn path_with(current: &str, dir: &str) -> Option<String> {
    let norm = |p: &str| p.trim().trim_end_matches(['\\', '/']).to_lowercase();
    if current.split(';').any(|p| norm(p) == norm(dir)) {
        return None;
    }
    let base = current.trim_end_matches(';');
    Some(if base.is_empty() { dir.to_string() } else { format!("{base};{dir}") })
}

/// Adds `dir` to the user's PATH (HKCU\Environment, no administrator rights).
/// The value type stays what it was, so entries with %VARIABLES% keep working.
/// Returns false if it was already there. Terminals already open see the change only if reopened.
pub fn add_to_user_path(dir: &str) -> io::Result<bool> {
    use windows_sys::Win32::Foundation::ERROR_FILE_NOT_FOUND;
    use windows_sys::Win32::System::Registry::{
        HKEY, HKEY_CURRENT_USER, KEY_QUERY_VALUE, KEY_SET_VALUE, REG_EXPAND_SZ, RegCloseKey, RegOpenKeyExW,
        RegQueryValueExW, RegSetValueExW,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        HWND_BROADCAST, SMTO_ABORTIFHUNG, SendMessageTimeoutW, WM_SETTINGCHANGE,
    };
    let wide = |s: &str| s.encode_utf16().chain(Some(0)).collect::<Vec<u16>>();
    let check = |rc: u32| if rc == 0 { Ok(()) } else { Err(io::Error::from_raw_os_error(rc as i32)) };
    let (subkey, name) = (wide("Environment"), wide("Path"));
    let mut key: HKEY = null_mut();
    // SAFETY: valid arguments; the key is always closed before returning.
    check(unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, subkey.as_ptr(), 0, KEY_QUERY_VALUE | KEY_SET_VALUE, &mut key) })?;
    let result = (|| -> io::Result<bool> {
        let (mut kind, mut size) = (REG_EXPAND_SZ, 0u32);
        // SAFETY: first call only for the size, second into a buffer of that size.
        let rc = unsafe { RegQueryValueExW(key, name.as_ptr(), null(), &mut kind, null_mut(), &mut size) };
        let current = if rc == ERROR_FILE_NOT_FOUND {
            kind = REG_EXPAND_SZ;
            String::new()
        } else {
            check(rc)?;
            let mut buf = vec![0u16; (size as usize).div_ceil(2)];
            check(unsafe {
                RegQueryValueExW(key, name.as_ptr(), null(), &mut kind, buf.as_mut_ptr().cast(), &mut size)
            })?;
            buf.truncate(size as usize / 2);
            String::from_utf16_lossy(&buf).trim_end_matches('\0').to_string()
        };
        let Some(updated) = path_with(&current, dir) else { return Ok(false) };
        let data = wide(&updated);
        check(unsafe { RegSetValueExW(key, name.as_ptr(), 0, kind, data.as_ptr().cast(), (data.len() * 2) as u32) })?;
        Ok(true)
    })();
    // SAFETY: key opened above.
    unsafe { RegCloseKey(key) };
    if result.as_ref().is_ok_and(|added| *added) {
        // Notify Explorer: new terminals opened from there see the new PATH right away.
        let env = wide("Environment");
        // SAFETY: standard message with a string valid for the whole call.
        unsafe {
            SendMessageTimeoutW(
                HWND_BROADCAST,
                WM_SETTINGCHANGE,
                0,
                env.as_ptr() as isize,
                SMTO_ABORTIFHUNG,
                5000,
                null_mut(),
            )
        };
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sid() {
        assert!(current_user_sid().unwrap().starts_with("S-1-"));
    }

    #[test]
    fn path_is_extended_only_once() {
        assert_eq!(path_with("", "C:\\a").as_deref(), Some("C:\\a"));
        assert_eq!(path_with("C:\\x;", "C:\\a").as_deref(), Some("C:\\x;C:\\a"));
        assert_eq!(path_with("C:\\x;c:\\A\\;%USERPROFILE%\\b", "C:\\a"), None, "already present");
    }
}
