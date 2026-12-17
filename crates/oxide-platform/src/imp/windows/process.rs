//! Process supervision on Windows: Job Objects instead of process groups.

use crate::{ListeningPort, ProcessIdentity, ProcessRow};
use std::io;
use std::process::Command;
use std::time::Duration;
use windows_sys::Win32::System::Threading::{
    CREATE_NEW_PROCESS_GROUP, CREATE_NO_WINDOW, CREATE_SUSPENDED,
};

/// Background CLI calls must not create a visible console in the Windows app.
pub fn hide_console(command: &mut Command) -> &mut Command {
    use std::os::windows::process::CommandExt;
    command.creation_flags(CREATE_NO_WINDOW);
    command
}

/// Makes `command` start suspended in a new process group, so it can be put in its job before it
/// runs. Windows stdio children run without a console window; PTY shells own their console.
pub fn spawn_in_own_group(command: &mut Command) -> &mut Command {
    use std::os::windows::process::CommandExt;
    command.creation_flags(CREATE_NEW_PROCESS_GROUP | CREATE_SUSPENDED | CREATE_NO_WINDOW);
    command
}

/// Print mode has no input channel, so interrupting ends the whole contained process tree.
pub fn interrupt_group(pgid: i32) -> io::Result<()> {
    terminate_group(pgid, Duration::ZERO, || {});
    Ok(())
}

/// Ends the job of `pgid` at once without waiting for it; used when its stdout turned hostile.
pub fn kill_group(pgid: i32) {
    terminate_group(pgid, Duration::ZERO, || {});
}

/// Whether any process of the job of `pgid` still exists.
pub fn group_alive(pgid: i32) -> bool {
    job::group_alive(pgid)
}

/// Whether the single process `pid` still exists.
pub fn process_alive(pid: i32) -> bool {
    job::process_alive(pid)
}

/// Terminates the job of `pgid`, then waits up to five seconds for it to empty. `reap` runs on
/// every poll so the caller can `wait` on the leader. The grace period is not used: a Job Object
/// has no gentler signal than termination.
pub fn terminate_group(pgid: i32, _grace: Duration, mut reap: impl FnMut()) {
    job::terminate_group(pgid);
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    loop {
        reap();
        if !group_alive(pgid) || std::time::Instant::now() >= deadline {
            job::close_job(pgid);
            return;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// Attach a spawned child to a kill-on-close Job Object. Descendants inherit the job, so closing
/// Oxide or terminating the leader also terminates its process tree.
pub fn attach_to_job(pid: u32) -> io::Result<()> {
    job::attach(pid as i32, true)
}

/// Attach an already running child, such as a PTY shell, to a Job Object.
pub fn attach_running_to_job(pid: u32) -> io::Result<()> {
    job::attach(pid as i32, false)
}

/// Releases the process job after a child has exited.
pub fn release_job(pid: i32) {
    job::close_job(pid);
}

/// Force-terminates every descendant process of `root_pid`, leaving `root_pid` itself running.
pub(crate) fn terminate_descendants(root_pid: u32) -> io::Result<()> {
    job::terminate_descendants(root_pid)
}

/// Ends the program `pid` and everything it started: Windows has no interrupt to send it. It is
/// never the shell, which Core has checked, and Windows has no process groups.
pub fn interrupt_program(pid: u32, _group: Option<u32>, shell_pid: u32) -> io::Result<()> {
    if pid == shell_pid {
        return Err(io::Error::from(io::ErrorKind::InvalidInput));
    }
    job::terminate_tree(pid)
}

/// The executable names of every descendant process of `root_pids`, from one process snapshot.
pub(crate) fn descendant_programs(root_pids: &[u32]) -> io::Result<Vec<String>> {
    job::descendant_programs(root_pids)
}

/// The current user's processes from one ToolHelp snapshot, with each one's working set.
pub fn process_table() -> io::Result<Vec<ProcessRow>> {
    job::user_processes()
}

/// The listening sockets of the current user's processes, from `GetExtendedTcpTable`.
pub fn listening_ports() -> io::Result<Vec<ListeningPort>> {
    job::user_listening_ports()
}

/// The image a process runs and when it started, which tell a reused pid from the original.
pub fn process_identity(pid: i32) -> Option<ProcessIdentity> {
    job::process_identity(pid)
}

/// Whether `pid` is the process Oxide recorded: same start time and image when an identity was
/// recorded, else the same executable name.
pub fn leader_runs(pid: i32, executable: &str, identity: Option<&ProcessIdentity>) -> bool {
    job::leader_runs(pid, executable, identity)
}

mod job {
    use crate::sync::LockExt as _;
    use crate::{ListeningPort, ProcessIdentity, ProcessRow};
    use std::collections::HashMap;
    use std::collections::HashSet;
    use std::io;
    use std::mem::{size_of, zeroed};
    use std::ptr::{null, null_mut};
    use std::sync::{Mutex, OnceLock};
    use windows_sys::Win32::Foundation::{
        CloseHandle, ERROR_ACCESS_DENIED, ERROR_INSUFFICIENT_BUFFER, FILETIME, HANDLE, NO_ERROR,
        WAIT_TIMEOUT,
    };
    use windows_sys::Win32::NetworkManagement::IpHelper::{
        GetExtendedTcpTable, MIB_TCP6ROW_OWNER_PID, MIB_TCP6TABLE_OWNER_PID, MIB_TCPROW_OWNER_PID,
        MIB_TCPTABLE_OWNER_PID, TCP_TABLE_OWNER_PID_LISTENER,
    };
    use windows_sys::Win32::Networking::WinSock::{AF_INET, AF_INET6};
    use windows_sys::Win32::Security::{
        EqualSid, GetTokenInformation, PSID, TOKEN_QUERY, TOKEN_USER, TokenUser,
    };
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
        TH32CS_SNAPPROCESS, TH32CS_SNAPTHREAD, THREADENTRY32, Thread32First, Thread32Next,
    };
    use windows_sys::Win32::System::JobObjects::IsProcessInJob;
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        JOBOBJECT_BASIC_ACCOUNTING_INFORMATION, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
        JobObjectBasicAccountingInformation, JobObjectExtendedLimitInformation,
        QueryInformationJobObject, SetInformationJobObject, TerminateJobObject,
    };
    use windows_sys::Win32::System::ProcessStatus::{
        K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS,
    };
    use windows_sys::Win32::System::Threading::{
        GetProcessTimes, OpenProcess, OpenProcessToken, OpenThread,
        PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SET_QUOTA, PROCESS_SYNCHRONIZE,
        PROCESS_TERMINATE, QueryFullProcessImageNameW, ResumeThread, THREAD_SUSPEND_RESUME,
        WaitForSingleObject,
    };

    static JOBS: OnceLock<Mutex<HashMap<i32, usize>>> = OnceLock::new();

    fn jobs() -> &'static Mutex<HashMap<i32, usize>> {
        JOBS.get_or_init(|| Mutex::new(HashMap::new()))
    }

    pub(super) fn attach(pid: i32, resume_suspended: bool) -> io::Result<()> {
        if pid <= 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid process id",
            ));
        }
        if jobs().lock_recover().contains_key(&pid) {
            if group_alive(pid) {
                return Ok(());
            }
            close_job(pid);
        }
        // SAFETY: every Win32 call in this block gets a handle created here, is checked for
        // null or failure before use, and the handles are closed on every exit path. The zeroed
        // limits struct is plain C data that is fully initialised before it is passed in.
        unsafe {
            let job = CreateJobObjectW(null(), null());
            if job.is_null() {
                return Err(io::Error::last_os_error());
            }
            let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = zeroed();
            limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            if SetInformationJobObject(
                job,
                JobObjectExtendedLimitInformation,
                &limits as *const _ as *const _,
                size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            ) == 0
            {
                let error = io::Error::last_os_error();
                CloseHandle(job);
                return Err(error);
            }
            let process = OpenProcess(
                PROCESS_SET_QUOTA | PROCESS_TERMINATE | PROCESS_QUERY_LIMITED_INFORMATION,
                0,
                pid as u32,
            );
            if process.is_null() {
                let error = io::Error::last_os_error();
                CloseHandle(job);
                return Err(error);
            }
            let assigned = AssignProcessToJobObject(job, process) != 0;
            let error = (!assigned).then(io::Error::last_os_error);
            CloseHandle(process);
            if let Some(error) = error {
                CloseHandle(job);
                return Err(error);
            }
            if resume_suspended {
                if let Err(error) = resume_primary_thread(pid as u32) {
                    CloseHandle(job);
                    return Err(error);
                }
            } else if let Err(error) = attach_existing_descendants(pid as u32, job) {
                CloseHandle(job);
                return Err(error);
            }
            let old = jobs().lock_recover().insert(pid, job as usize);
            if let Some(old) = old {
                CloseHandle(old as HANDLE);
            }
            Ok(())
        }
    }

    /// Every process as (pid, parent pid, executable name).
    fn process_table() -> io::Result<Vec<(u32, u32, String)>> {
        // SAFETY: plain flags; the snapshot handle is checked before use and closed below.
        let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
        if snapshot == -1_isize as HANDLE {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: `PROCESSENTRY32W` is plain C data for which all-zero is valid.
        let mut entry: PROCESSENTRY32W = unsafe { zeroed() };
        entry.dwSize = size_of::<PROCESSENTRY32W>() as u32;
        let mut table = Vec::new();
        // SAFETY: `snapshot` is a valid handle and `entry.dwSize` is set, as the API requires.
        let mut found = unsafe { Process32FirstW(snapshot, &mut entry) } != 0;
        while found {
            let len = entry
                .szExeFile
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(entry.szExeFile.len());
            let name = String::from_utf16_lossy(&entry.szExeFile[..len]);
            table.push((entry.th32ProcessID, entry.th32ParentProcessID, name));
            // SAFETY: same as above.
            found = unsafe { Process32NextW(snapshot, &mut entry) } != 0;
        }
        // SAFETY: `snapshot` is a valid handle that is closed exactly once.
        unsafe { CloseHandle(snapshot) };
        Ok(table)
    }

    /// The snapshot narrowed to the current user's processes, with their memory. A process that
    /// Oxide may not query (another user's, a protected one) is left out. Windows keeps the pid of
    /// a parent that ended, which a later process can get, so a parent that started after its
    /// child is none.
    pub(super) fn user_processes() -> io::Result<Vec<ProcessRow>> {
        let user = user_of(std::process::id())
            .ok_or_else(|| io::Error::other("the current user is unknown"))?;
        let active_jobs: Vec<(u32, usize)> = jobs()
            .lock_recover()
            .iter()
            .filter_map(|(&shell_pid, &job)| (shell_pid > 0).then_some((shell_pid as u32, job)))
            .collect();
        let found: Vec<(u32, u32, Option<u32>, String, u64, u64)> = process_table()?
            .into_iter()
            .filter_map(|(pid, parent, name)| {
                let owner = user_of(pid)?;
                // SAFETY: both buffers hold a `TOKEN_USER` the system filled, whose SID points
                // into the same buffer, which lives for this call.
                let same = unsafe { EqualSid(owner.sid(), user.sid()) } != 0;
                let (memory, created, session) =
                    same.then(|| memory_and_start(pid, &active_jobs))??;
                Some((pid, parent, session, without_exe(name), memory, created))
            })
            .collect();
        let started: HashMap<u32, u64> = found
            .iter()
            .map(|&(pid, .., created)| (pid, created))
            .collect();
        Ok(found
            .into_iter()
            .map(|(pid, parent, session, name, memory, created)| ProcessRow {
                pid,
                parent: if started.get(&parent).is_some_and(|&start| start > created) {
                    0
                } else {
                    parent
                },
                session,
                group: None,
                name,
                memory,
            })
            .collect())
    }

    /// The largest TCP table read, far above what a desktop listens on.
    const MAX_TCP_TABLE: u32 = 4 * 1024 * 1024;

    /// The IPv4 and IPv6 listeners whose process belongs to the current user.
    pub(super) fn user_listening_ports() -> io::Result<Vec<ListeningPort>> {
        let user = user_of(std::process::id())
            .ok_or_else(|| io::Error::other("the current user is unknown"))?;
        let mut listening = Vec::new();

        let table = tcp_table(u32::from(AF_INET))?;
        listening.extend(
            rows::<MIB_TCPROW_OWNER_PID>(
                &table,
                std::mem::offset_of!(MIB_TCPTABLE_OWNER_PID, table),
            )
            .map(|row| (row.dwOwningPid, row.dwLocalPort)),
        );
        let table = tcp_table(u32::from(AF_INET6))?;
        listening.extend(
            rows::<MIB_TCP6ROW_OWNER_PID>(
                &table,
                std::mem::offset_of!(MIB_TCP6TABLE_OWNER_PID, table),
            )
            .map(|row| (row.dwOwningPid, row.dwLocalPort)),
        );

        let mut ours: HashMap<u32, bool> = HashMap::new();
        Ok(listening
            .into_iter()
            .filter(|&(pid, _)| {
                *ours.entry(pid).or_insert_with(|| {
                    user_of(pid).is_some_and(|owner| {
                        // SAFETY: both buffers hold a `TOKEN_USER` the system filled, whose SID
                        // points into the same buffer, which lives for this call.
                        unsafe { EqualSid(owner.sid(), user.sid()) != 0 }
                    })
                })
            })
            .map(|(pid, port)| ListeningPort {
                pid,
                // The port is in network byte order in the low 16 bits.
                port: u16::from_be(port as u16),
            })
            .collect())
    }

    /// The owner-pid table of the listeners of one address family, in a buffer aligned for it.
    fn tcp_table(family: u32) -> io::Result<Vec<u32>> {
        let mut buffer: Vec<u32> = Vec::new();
        let mut size = 0_u32;
        // The table can grow between the call that sizes it and the one that fills it.
        for _ in 0..4 {
            // SAFETY: `buffer` holds at least `size` bytes (a null pointer with size 0 only asks
            // for the size), and `size` is valid for reads and writes.
            let result = unsafe {
                GetExtendedTcpTable(
                    if buffer.is_empty() {
                        null_mut()
                    } else {
                        buffer.as_mut_ptr().cast()
                    },
                    &mut size,
                    0,
                    family,
                    TCP_TABLE_OWNER_PID_LISTENER,
                    0,
                )
            };
            match result {
                NO_ERROR => return Ok(buffer),
                ERROR_INSUFFICIENT_BUFFER if size <= MAX_TCP_TABLE => {
                    buffer = vec![0; (size as usize).div_ceil(size_of::<u32>())];
                }
                _ => return Err(io::Error::from_raw_os_error(result as i32)),
            }
        }
        Err(io::Error::other("the TCP table kept growing"))
    }

    /// The rows of a table that starts with their count, `first` bytes before the first one. Never
    /// past the buffer, whatever the count says.
    fn rows<Row: Copy>(table: &[u32], first: usize) -> impl Iterator<Item = Row> {
        let bytes = size_of_val(table);
        let fits = bytes.saturating_sub(first) / size_of::<Row>();
        let count = table.first().map_or(0, |&count| count as usize).min(fits);
        (0..count).map(move |index| {
            // SAFETY: `first + (index + 1) * size_of::<Row>()` is within `table`, as `count` is at
            // most `fits`, and every bit pattern is a valid `Row` of integers.
            unsafe {
                table
                    .as_ptr()
                    .cast::<u8>()
                    .add(first + index * size_of::<Row>())
                    .cast::<Row>()
                    .read_unaligned()
            }
        })
    }

    /// The `TOKEN_USER` of a process, kept in an 8-byte aligned buffer.
    struct User(Vec<u64>);

    impl User {
        fn sid(&self) -> PSID {
            // SAFETY: the buffer was filled by `GetTokenInformation(TokenUser)`, so it starts
            // with a `TOKEN_USER`, and `u64` alignment satisfies it.
            unsafe { (*self.0.as_ptr().cast::<TOKEN_USER>()).User.Sid }
        }
    }

    fn user_of(pid: u32) -> Option<User> {
        // SAFETY: `OpenProcess` takes plain values; a null result is handled.
        let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
        if process.is_null() {
            return None;
        }
        let mut token: HANDLE = null_mut();
        // SAFETY: `process` is a valid handle and `token` receives a new one on success.
        let opened = unsafe { OpenProcessToken(process, TOKEN_QUERY, &mut token) } != 0;
        // SAFETY: `process` is a valid handle that is closed exactly once.
        unsafe { CloseHandle(process) };
        if !opened {
            return None;
        }
        // A `TOKEN_USER` and the largest SID fit well inside 256 bytes.
        let mut buffer = vec![0_u64; 32];
        let mut length = 0;
        // SAFETY: `token` is valid and the buffer is as long as the size passed.
        let read = unsafe {
            GetTokenInformation(
                token,
                TokenUser,
                buffer.as_mut_ptr().cast(),
                (buffer.len() * size_of::<u64>()) as u32,
                &mut length,
            )
        } != 0;
        // SAFETY: `token` is a valid handle that is closed exactly once.
        unsafe { CloseHandle(token) };
        read.then_some(User(buffer))
    }

    /// The working set of `pid` in bytes, when it started, and the terminal shell pid whose job
    /// contains it (if any).
    fn memory_and_start(pid: u32, active_jobs: &[(u32, usize)]) -> Option<(u64, u64, Option<u32>)> {
        // SAFETY: `OpenProcess` takes plain values; a null result is handled.
        let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
        if process.is_null() {
            return None;
        }
        // SAFETY: `PROCESS_MEMORY_COUNTERS` and `FILETIME` are plain C data for which all-zero
        // is valid, `process` is a valid handle and the size passed is the struct's.
        let read = unsafe {
            let mut counters: PROCESS_MEMORY_COUNTERS = zeroed();
            let mut created: FILETIME = zeroed();
            let mut unused: [FILETIME; 3] = zeroed();
            let [exit, kernel, user] = &mut unused;
            (K32GetProcessMemoryInfo(
                process,
                &mut counters,
                size_of::<PROCESS_MEMORY_COUNTERS>() as u32,
            ) != 0
                && GetProcessTimes(process, &mut created, exit, kernel, user) != 0)
                .then(|| {
                    let created = (u64::from(created.dwHighDateTime) << 32)
                        | u64::from(created.dwLowDateTime);
                    let session = active_jobs.iter().find_map(|&(shell_pid, job)| {
                        let mut in_job = 0;
                        (IsProcessInJob(job as HANDLE, process, &mut in_job) != 0 && in_job != 0)
                            .then_some(shell_pid)
                    });
                    (counters.WorkingSetSize as u64, created, session)
                })
        };
        // SAFETY: `process` is a valid handle that is closed exactly once.
        unsafe { CloseHandle(process) };
        read
    }

    fn without_exe(name: String) -> String {
        match name
            .len()
            .checked_sub(4)
            .and_then(|at| name.split_at_checked(at))
        {
            Some((stem, suffix)) if suffix.eq_ignore_ascii_case(".exe") => stem.to_string(),
            _ => name,
        }
    }

    /// When `pid` started, or `None` when it cannot be asked (gone, or another user's).
    fn start_of(pid: u32) -> Option<u64> {
        memory_and_start(pid, &[]).map(|(_, started, _)| started)
    }

    /// The processes under `root_pid` in `table`. A process counts as a child only if it started
    /// after the parent it names: Windows keeps the parent pid of an orphan, so a reused pid would
    /// otherwise adopt every older orphan of the process that had it before. `started` tells when
    /// a process started; one it cannot tell is left out.
    fn descendants_in(
        table: &[(u32, u32, String)],
        root_pid: u32,
        started: impl Fn(u32) -> Option<u64>,
    ) -> HashSet<u32> {
        let mut starts: HashMap<u32, Option<u64>> = HashMap::new();
        let mut start = |pid: u32| *starts.entry(pid).or_insert_with(|| started(pid));
        let mut descendants = HashSet::new();
        loop {
            let before = descendants.len();
            for &(pid, parent, _) in table {
                if pid == root_pid
                    || descendants.contains(&pid)
                    || (parent != root_pid && !descendants.contains(&parent))
                {
                    continue;
                }
                let (child, parent) = (start(pid), start(parent));
                if matches!((child, parent), (Some(child), Some(parent)) if child >= parent) {
                    descendants.insert(pid);
                }
            }
            if descendants.len() == before {
                break;
            }
        }
        descendants
    }

    fn descendants_of(root_pid: u32) -> io::Result<HashSet<u32>> {
        Ok(descendants_in(&process_table()?, root_pid, start_of))
    }

    pub(super) fn descendant_programs(root_pids: &[u32]) -> io::Result<Vec<String>> {
        let table = process_table()?;
        let descendants: HashSet<u32> = root_pids
            .iter()
            .flat_map(|&root| descendants_in(&table, root, start_of))
            .collect();
        Ok(table
            .into_iter()
            .filter(|(pid, _, _)| descendants.contains(pid))
            .map(|(_, _, name)| without_exe(name))
            .collect())
    }

    pub(super) fn terminate_descendants(root_pid: u32) -> io::Result<()> {
        for pid in descendants_of(root_pid)? {
            // SAFETY: `OpenProcess` takes plain values; a null handle is skipped and valid
            // handles are terminated and closed once.
            unsafe {
                let process = OpenProcess(PROCESS_TERMINATE, 0, pid);
                if !process.is_null() {
                    windows_sys::Win32::System::Threading::TerminateProcess(process, 1);
                    CloseHandle(process);
                }
            }
        }
        Ok(())
    }

    pub(super) fn terminate_tree(pid: u32) -> io::Result<()> {
        // The descendants first, found while their parent still names them.
        terminate_descendants(pid)?;
        // SAFETY: `OpenProcess` takes plain values; a null handle is reported and a valid one
        // is terminated and closed once.
        unsafe {
            let process = OpenProcess(PROCESS_TERMINATE, 0, pid);
            if process.is_null() {
                let error = io::Error::last_os_error();
                // A process that already ended needs no ending.
                return if process_alive(pid.cast_signed()) {
                    Err(error)
                } else {
                    Ok(())
                };
            }
            let terminated = windows_sys::Win32::System::Threading::TerminateProcess(process, 1);
            let error = io::Error::last_os_error();
            CloseHandle(process);
            // A process that ended meanwhile needs no ending.
            if terminated == 0 && process_alive(pid.cast_signed()) {
                return Err(error);
            }
        }
        Ok(())
    }

    /// # Safety
    ///
    /// `job` must be a live job object handle.
    unsafe fn attach_existing_descendants(root_pid: u32, job: HANDLE) -> io::Result<()> {
        let mut attached = HashSet::from([root_pid]);
        loop {
            let descendants = descendants_of(root_pid)?;
            let mut added = false;
            for pid in descendants
                .difference(&attached)
                .copied()
                .collect::<Vec<_>>()
            {
                attached.insert(pid);
                // SAFETY: `OpenProcess` takes plain values; a null result is handled below.
                let process = unsafe {
                    OpenProcess(
                        PROCESS_SET_QUOTA | PROCESS_TERMINATE | PROCESS_QUERY_LIMITED_INFORMATION,
                        0,
                        pid,
                    )
                };
                if process.is_null() {
                    continue;
                }
                let mut already_in_job = 0;
                // SAFETY: `process` is a valid, non-null handle and `job` is the caller's live job.
                let checked = unsafe { IsProcessInJob(process, job, &mut already_in_job) } != 0;
                let assigned = checked
                    && (already_in_job != 0
                        // SAFETY: same handles as the check above.
                        || unsafe { AssignProcessToJobObject(job, process) } != 0);
                // SAFETY: `process` is a valid handle that is closed exactly once.
                unsafe { CloseHandle(process) };
                added |= assigned;
            }
            if !added {
                return Ok(());
            }
        }
    }

    /// # Safety
    ///
    /// `pid` must name a process created suspended by this module.
    unsafe fn resume_primary_thread(pid: u32) -> io::Result<()> {
        // SAFETY: plain flags and a pid; the snapshot handle is checked before use.
        let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0) };
        if snapshot == -1_isize as HANDLE {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: `THREADENTRY32` is plain C data for which all-zero is valid.
        let mut entry: THREADENTRY32 = unsafe { zeroed() };
        entry.dwSize = size_of::<THREADENTRY32>() as u32;
        let mut thread_id = None;
        // SAFETY: `snapshot` is a valid handle and `entry.dwSize` is set, as the API requires.
        let mut found = unsafe { Thread32First(snapshot, &mut entry) } != 0;
        while found {
            if entry.th32OwnerProcessID == pid {
                thread_id = Some(entry.th32ThreadID);
                break;
            }
            // SAFETY: same as above.
            found = unsafe { Thread32Next(snapshot, &mut entry) } != 0;
        }
        // SAFETY: `snapshot` is a valid handle that is closed exactly once.
        unsafe { CloseHandle(snapshot) };
        let Some(thread_id) = thread_id else {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                "suspended process thread was not found",
            ));
        };
        // SAFETY: `OpenThread` takes plain values; a null result is handled just below.
        let thread = unsafe { OpenThread(THREAD_SUSPEND_RESUME, 0, thread_id) };
        if thread.is_null() {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: `thread` is a valid, non-null handle.
        let resumed = unsafe { ResumeThread(thread) } != u32::MAX;
        let error = (!resumed).then(io::Error::last_os_error);
        // SAFETY: `thread` is a valid handle that is closed exactly once.
        unsafe { CloseHandle(thread) };
        error.map_or(Ok(()), Err)
    }

    pub(super) fn group_alive(pid: i32) -> bool {
        if pid <= 0 {
            return false;
        }
        let jobs = jobs().lock_recover();
        if let Some(&job) = jobs.get(&pid) {
            let job = job as HANDLE;
            // SAFETY: `job` is a live job handle owned by the registry (guarded by the lock held
            // here), and the zeroed accounting struct is plain C data the call fills in.
            unsafe {
                let mut accounting: JOBOBJECT_BASIC_ACCOUNTING_INFORMATION = zeroed();
                return QueryInformationJobObject(
                    job,
                    JobObjectBasicAccountingInformation,
                    &mut accounting as *mut _ as *mut _,
                    size_of::<JOBOBJECT_BASIC_ACCOUNTING_INFORMATION>() as u32,
                    null_mut(),
                ) != 0
                    && accounting.ActiveProcesses != 0;
            }
        }
        // SAFETY: `OpenProcess` takes plain values; the handle is checked for null and closed
        // once.
        process_alive(pid)
    }

    pub(super) fn process_alive(pid: i32) -> bool {
        if pid <= 0 {
            return false;
        }
        // SAFETY: `OpenProcess` takes plain values; the handle is checked for null and closed
        // once.
        unsafe {
            let process = OpenProcess(PROCESS_SYNCHRONIZE, 0, pid as u32);
            if process.is_null() {
                return io::Error::last_os_error().raw_os_error()
                    == Some(ERROR_ACCESS_DENIED as i32);
            }
            let alive = WaitForSingleObject(process, 0) == WAIT_TIMEOUT;
            CloseHandle(process);
            alive
        }
    }

    pub(super) fn terminate_group(pid: i32) {
        if pid <= 0 {
            return;
        }
        let job = jobs().lock_recover().get(&pid).copied();
        if let Some(job) = job {
            let job = job as HANDLE;
            // SAFETY: `job` is a live job handle owned by the registry.
            unsafe { TerminateJobObject(job, 1) };
            return;
        }
        // SAFETY: `OpenProcess` takes plain values; the handle is checked for null and closed
        // once.
        unsafe {
            let process = OpenProcess(PROCESS_TERMINATE, 0, pid as u32);
            if !process.is_null() {
                windows_sys::Win32::System::Threading::TerminateProcess(process, 1);
                CloseHandle(process);
            }
        }
    }

    pub(super) fn close_job(pid: i32) {
        if let Some(job) = jobs().lock_recover().remove(&pid) {
            // SAFETY: the handle was just removed from the registry, so this is its only close.
            unsafe { CloseHandle(job as HANDLE) };
        }
    }

    pub(super) fn leader_runs(
        pid: i32,
        executable: &str,
        identity: Option<&ProcessIdentity>,
    ) -> bool {
        if pid <= 0 {
            return false;
        }
        let Some(actual_identity) = process_identity(pid) else {
            return false;
        };
        if identity.is_some_and(|identity| identity.creation_time != actual_identity.creation_time)
        {
            return false;
        }
        if let Some(identity) = identity {
            return identity.image.eq_ignore_ascii_case(&actual_identity.image);
        }
        fn strip_exe(name: &str) -> &str {
            if name.len() >= 4 && name[name.len() - 4..].eq_ignore_ascii_case(".exe") {
                &name[..name.len() - 4]
            } else {
                name
            }
        }
        let actual_name = actual_identity
            .image
            .rsplit(['\\', '/'])
            .next()
            .unwrap_or(&actual_identity.image);
        let wanted = executable.rsplit(['\\', '/']).next().unwrap_or(executable);
        strip_exe(actual_name).eq_ignore_ascii_case(strip_exe(wanted))
    }

    pub(super) fn process_identity(pid: i32) -> Option<ProcessIdentity> {
        if pid <= 0 {
            return None;
        }
        // SAFETY: the handle is checked for null and closed once; the buffers outlive the calls
        // and `length` holds the buffer size in characters, as the API requires.
        unsafe {
            let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid as u32);
            if process.is_null() {
                return None;
            }
            let mut image = vec![0u16; 32_768];
            let mut length = image.len() as u32;
            let image_ok =
                QueryFullProcessImageNameW(process, 0, image.as_mut_ptr(), &mut length) != 0;
            let mut created = zeroed();
            let mut exited = zeroed();
            let mut kernel = zeroed();
            let mut user = zeroed();
            let times_ok =
                GetProcessTimes(process, &mut created, &mut exited, &mut kernel, &mut user) != 0;
            CloseHandle(process);
            if !image_ok || !times_ok {
                return None;
            }
            let created: FILETIME = created;
            let created = ((created.dwHighDateTime as u64) << 32) | created.dwLowDateTime as u64;
            Some(ProcessIdentity {
                image: String::from_utf16_lossy(&image[..length as usize]),
                creation_time: created,
            })
        }
    }

    #[cfg(test)]
    mod tests {
        use std::collections::HashSet;

        use super::descendants_in;

        #[test]
        fn an_orphan_older_than_a_reused_pid_is_not_its_child() {
            // 30 names 10 as its parent, but started before 10: its parent was an older process
            // whose pid 10 now has.
            let table = [
                (10, 1, "root".to_string()),
                (20, 10, "child".to_string()),
                (30, 10, "orphan".to_string()),
                (40, 20, "grandchild".to_string()),
                (50, 30, "orphan's child".to_string()),
            ];
            let started = |pid| match pid {
                10 => Some(100),
                20 => Some(110),
                30 => Some(50),
                40 => Some(120),
                50 => Some(130),
                _ => None,
            };
            assert_eq!(descendants_in(&table, 10, started), HashSet::from([20, 40]));
        }

        #[test]
        fn a_process_whose_start_is_unknown_is_left_out() {
            let table = [(10, 1, "root".to_string()), (20, 10, "child".to_string())];
            assert!(descendants_in(&table, 10, |pid| (pid == 10).then_some(100)).is_empty());
        }
    }
}
