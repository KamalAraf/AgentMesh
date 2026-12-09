//! Tutto il codice Windows/unsafe in un posto: named pipe con ACL, SID utente,
//! numeri casuali crittografici, ora locale, Job Object dei worker.

use std::fs::{File, OpenOptions};
use std::io;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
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
    // SAFETY: p è una stringa wide terminata da 0 restituita dall'API.
    unsafe {
        while *p.add(len) != 0 {
            len += 1;
        }
        String::from_utf16_lossy(std::slice::from_raw_parts(p, len))
    }
}

pub fn pipe_path(name: &str) -> String {
    format!(r"\\.\pipe\{name}")
}

/// SID testuale dell'utente del processo, per esempio `S-1-5-21-…`.
pub fn current_user_sid() -> io::Result<String> {
    // SAFETY: chiamate Win32 con buffer dimensionati come richiesto dall'API; handle chiuso.
    unsafe {
        let mut token: HANDLE = null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
            return Err(io::Error::last_os_error());
        }
        let mut len = 0u32;
        GetTokenInformation(token, TokenUser, null_mut(), 0, &mut len);
        // Buffer di u64 per avere l'allineamento corretto per TOKEN_USER.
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

/// Descrittore di sicurezza: accesso completo solo all'utente corrente, nessun altro
/// (il DACL predefinito di una pipe darebbe lettura a Everyone e agli anonimi).
pub struct PipeSecurity {
    sd: PSECURITY_DESCRIPTOR,
}

// SAFETY: il descrittore è memoria immutabile allocata da LocalAlloc, usata solo in lettura.
unsafe impl Send for PipeSecurity {}
unsafe impl Sync for PipeSecurity {}

impl PipeSecurity {
    pub fn current_user_only() -> io::Result<PipeSecurity> {
        let sddl = wide(&format!("D:P(A;;GA;;;{})", current_user_sid()?));
        let mut sd: PSECURITY_DESCRIPTOR = null_mut();
        // SAFETY: sddl è terminata da 0; sd viene liberato in Drop.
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
        // SAFETY: allocato da ConvertStringSecurityDescriptorToSecurityDescriptorW.
        unsafe {
            LocalFree(self.sd);
        }
    }
}

/// Crea un'istanza server della pipe. Con `first = true` fallisce se la pipe esiste già:
/// è il lock del singleton (nessun lock file).
pub fn create_pipe_instance(name: &str, sec: &PipeSecurity, first: bool) -> io::Result<File> {
    let path = wide(&pipe_path(name));
    let attrs = SECURITY_ATTRIBUTES {
        nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: sec.sd,
        bInheritHandle: 0,
    };
    let open_mode = PIPE_ACCESS_DUPLEX | if first { FILE_FLAG_FIRST_PIPE_INSTANCE } else { 0 };
    // SAFETY: parametri validi; l'handle passa a File che lo chiude.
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
    // SAFETY: handle valido e posseduto da noi.
    Ok(unsafe { File::from_raw_handle(h) })
}

/// Attende (bloccando, senza consumare CPU) che un client si colleghi all'istanza.
pub fn wait_for_client(pipe: &File) -> io::Result<()> {
    // SAFETY: handle di pipe valido, I/O sincrono.
    let ok = unsafe { ConnectNamedPipe(pipe.as_raw_handle(), null_mut()) };
    if ok == 0 && unsafe { GetLastError() } != ERROR_PIPE_CONNECTED {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// Assicura che i dati scritti siano letti dal client prima di chiudere.
pub fn flush_pipe(pipe: &File) {
    // SAFETY: handle valido.
    unsafe {
        FlushFileBuffers(pipe.as_raw_handle());
    }
}

/// Si collega al broker. NotFound = nessun broker in ascolto.
pub fn connect_pipe(name: &str) -> io::Result<File> {
    let path = pipe_path(name);
    let wpath = wide(&path);
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        match OpenOptions::new().read(true).write(true).open(&path) {
            Ok(f) => return Ok(f),
            Err(e) if e.raw_os_error() == Some(ERROR_PIPE_BUSY as i32) && Instant::now() < deadline => {
                // Tutte le istanze occupate: si aspetta che il broker ne crei una nuova.
                // SAFETY: stringa terminata da 0.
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
    // SAFETY: buffer di n byte; nessun handle di algoritmo con il flag system-preferred.
    let status = unsafe { BCryptGenRandom(null_mut(), buf.as_mut_ptr(), n as u32, BCRYPT_USE_SYSTEM_PREFERRED_RNG) };
    if status != 0 {
        return Err(io::Error::other(format!("BCryptGenRandom: 0x{status:08x}")));
    }
    Ok(buf)
}

pub fn random_hex(nbytes: usize) -> io::Result<String> {
    Ok(random_bytes(nbytes)?.iter().map(|b| format!("{b:02x}")).collect())
}

/// `2026-12-09T08:46:39Z` -> `09:46:39` nell'ora locale (ora legale inclusa).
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
    // SAFETY: strutture valide; null = fuso orario corrente.
    if unsafe { SystemTimeToTzSpecificLocalTime(null(), &utc, &mut local) } == 0 {
        local = utc;
    }
    format!("{:02}:{:02}:{:02}", local.wHour, local.wMinute, local.wSecond)
}

/// Rende non ereditabili stdin/stdout/stderr di questo processo. Va chiamata prima di lanciare
/// il broker staccato: altrimenti il broker erediterebbe la pipe da cui chi ha eseguito `start`
/// legge l'output (un test, il tool Bash di un agente) e quel lettore non vedrebbe mai la fine.
pub fn stop_inheriting_std_handles() {
    use windows_sys::Win32::Foundation::{HANDLE_FLAG_INHERIT, SetHandleInformation};
    use windows_sys::Win32::System::Console::{GetStdHandle, STD_ERROR_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE};
    for which in [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE] {
        // SAFETY: handle standard del processo; si cambia solo il flag di ereditarietà.
        unsafe {
            let h = GetStdHandle(which);
            if !h.is_null() && h != INVALID_HANDLE_VALUE {
                SetHandleInformation(h, HANDLE_FLAG_INHERIT, 0);
            }
        }
    }
}

/// Attiva i colori ANSI nella console; restituisce false se l'output non è una console.
pub fn enable_ansi() -> bool {
    use windows_sys::Win32::System::Console::{
        ENABLE_VIRTUAL_TERMINAL_PROCESSING, GetConsoleMode, GetStdHandle, STD_OUTPUT_HANDLE, SetConsoleMode,
    };
    // SAFETY: handle standard del processo; nessuna memoria coinvolta.
    unsafe {
        let h = GetStdHandle(STD_OUTPUT_HANDLE);
        let mut mode = 0;
        if GetConsoleMode(h, &mut mode) == 0 {
            return false;
        }
        SetConsoleMode(h, mode | ENABLE_VIRTUAL_TERMINAL_PROCESSING) != 0
    }
}

/// Job Object con un worker e tutti i suoi discendenti. Chiuderlo (anche per un crash del
/// broker) li termina tutti: `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`.
pub struct Job(OwnedHandle);

impl Job {
    pub fn new() -> io::Result<Job> {
        // SAFETY: handle appena creato e posseduto da OwnedHandle; struttura inizializzata a zero.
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

    pub fn assign(&self, process: &impl AsRawHandle) -> io::Result<()> {
        // SAFETY: entrambi gli handle sono validi per la durata della chiamata.
        if unsafe { AssignProcessToJobObject(self.0.as_raw_handle(), process.as_raw_handle()) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    /// Termina tutti i processi del job.
    pub fn terminate(&self) {
        // SAFETY: handle valido; un job già vuoto non è un errore.
        unsafe { TerminateJobObject(self.0.as_raw_handle(), 1) };
    }

    /// Processi ancora vivi nel job (0 se l'informazione non è disponibile).
    pub fn active_processes(&self) -> u32 {
        // SAFETY: buffer della dimensione dichiarata.
        unsafe {
            let mut info: JOBOBJECT_BASIC_ACCOUNTING_INFORMATION = std::mem::zeroed();
            let size = std::mem::size_of::<JOBOBJECT_BASIC_ACCOUNTING_INFORMATION>() as u32;
            let ok = QueryInformationJobObject(
                self.0.as_raw_handle(),
                JobObjectBasicAccountingInformation,
                (&raw mut info).cast(),
                size,
                null_mut(),
            );
            if ok == 0 { 0 } else { info.ActiveProcesses }
        }
    }
}

/// Riprende i thread di un processo avviato con `CREATE_SUSPENDED` (la std non espone l'handle
/// del thread principale, quindi lo si trova con Toolhelp).
pub fn resume_process(pid: u32) -> io::Result<()> {
    // SAFETY: snapshot e thread aperti qui e chiusi prima di uscire; THREADENTRY32 con dwSize.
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
            return Err(io::Error::other(format!("nessun thread da riprendere per il processo {pid}")));
        }
    }
    Ok(())
}

/// Attende la fine di un processo fino a `timeout`; true se è terminato.
pub fn wait_process(process: &impl AsRawHandle, timeout: Duration) -> bool {
    let ms = timeout.as_millis().min(u128::from(u32::MAX - 1)) as u32;
    // SAFETY: handle di processo valido per la durata della chiamata.
    unsafe { WaitForSingleObject(process.as_raw_handle(), ms) == WAIT_OBJECT_0 }
}

/// Catena dei processi antenati di `pid`, dal padre in su (al massimo `depth`). Un pid riusato
/// può creare cicli apparenti: ci si ferma al primo ripetuto.
pub fn ancestors(pid: u32, depth: usize) -> Vec<u32> {
    let mut parent = std::collections::HashMap::new();
    // SAFETY: snapshot aperto qui e chiuso da OwnedHandle; PROCESSENTRY32W con dwSize.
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

/// true se il processo esiste ed è ancora in esecuzione.
pub fn process_alive(pid: u32) -> bool {
    // SAFETY: handle aperto e chiuso qui.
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

/// PATH con `dir` in fondo, oppure None se c'è già (confronto senza maiuscole né `\` finale).
pub fn path_with(current: &str, dir: &str) -> Option<String> {
    let norm = |p: &str| p.trim().trim_end_matches(['\\', '/']).to_lowercase();
    if current.split(';').any(|p| norm(p) == norm(dir)) {
        return None;
    }
    let base = current.trim_end_matches(';');
    Some(if base.is_empty() { dir.to_string() } else { format!("{base};{dir}") })
}

/// Aggiunge `dir` al PATH dell'utente (HKCU\Environment, niente permessi di amministratore).
/// Il tipo del valore resta quello che era, così le voci con %VARIABILI% continuano a funzionare.
/// Restituisce false se c'era già. I terminali già aperti vedono il cambio solo se riaperti.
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
    // SAFETY: argomenti validi; la chiave si chiude sempre prima di uscire.
    check(unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, subkey.as_ptr(), 0, KEY_QUERY_VALUE | KEY_SET_VALUE, &mut key) })?;
    let result = (|| -> io::Result<bool> {
        let (mut kind, mut size) = (REG_EXPAND_SZ, 0u32);
        // SAFETY: prima chiamata solo per la dimensione, seconda in un buffer di quella dimensione.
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
    // SAFETY: chiave aperta sopra.
    unsafe { RegCloseKey(key) };
    if result.as_ref().is_ok_and(|added| *added) {
        // Avvisa Esplora risorse: i nuovi terminali aperti da lì vedono subito il PATH nuovo.
        let env = wide("Environment");
        // SAFETY: messaggio standard con una stringa valida per tutta la chiamata.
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
    use std::io::{BufRead, BufReader, Write};

    #[test]
    fn sid_and_random() {
        assert!(current_user_sid().unwrap().starts_with("S-1-"));
        let a = random_hex(16).unwrap();
        assert_eq!(a.len(), 32);
        assert_ne!(a, random_hex(16).unwrap());
    }

    #[test]
    fn pipe_singleton_and_roundtrip() {
        let name = format!("agentmesh-test-{}", random_hex(8).unwrap());
        let sec = PipeSecurity::current_user_only().unwrap();
        let server = create_pipe_instance(&name, &sec, true).unwrap();
        // Seconda istanza "first": deve fallire, è il lock del singleton.
        assert!(create_pipe_instance(&name, &sec, true).is_err());
        let n2 = name.clone();
        let t = std::thread::spawn(move || {
            let mut c = connect_pipe(&n2).unwrap();
            c.write_all(b"ping\n").unwrap();
            let mut line = String::new();
            BufReader::new(&c).read_line(&mut line).unwrap();
            line
        });
        wait_for_client(&server).unwrap();
        let mut line = String::new();
        let mut r = BufReader::new(&server);
        r.read_line(&mut line).unwrap();
        assert_eq!(line, "ping\n");
        (&server).write_all(b"pong\n").unwrap();
        assert_eq!(t.join().unwrap(), "pong\n");
    }

    #[test]
    fn connect_to_missing_pipe_is_not_found() {
        let err = connect_pipe("agentmesh-test-does-not-exist").unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::NotFound);
    }

    #[test]
    fn local_time_format() {
        assert_eq!(local_hms("garbage"), "garbage");
        assert_eq!(local_hms("2026-12-09T08:46:39Z").len(), 8);
    }

    #[test]
    fn path_is_extended_only_once() {
        assert_eq!(path_with("", "C:\\a").as_deref(), Some("C:\\a"));
        assert_eq!(path_with("C:\\x;", "C:\\a").as_deref(), Some("C:\\x;C:\\a"));
        assert_eq!(path_with("C:\\x;c:\\A\\;%USERPROFILE%\\b", "C:\\a"), None, "già presente");
    }
}
