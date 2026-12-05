#![no_std]
#![no_main]

use core::arch::asm;
use core::fmt::{self, Write};
use core::net::Ipv4Addr;
use core::panic::PanicInfo;

const SYS_CLOSE: u64 = 57;
const SYS_READ: u64 = 63;
const SYS_WRITE: u64 = 64;
const SYS_EXIT: u64 = 93;
const SYS_OPEN: u64 = 201;
const SYS_PIPE: u64 = 202;
const SYS_SPAWN: u64 = 203;
const SYS_WAITPID: u64 = 204;
const SYS_UNLINK: u64 = 206;
const SYS_FSINFO: u64 = 207;
const SYS_DUP2: u64 = 208;
const SYS_GETRANDOM: u64 = 209;
const SYS_KILL: u64 = 210;
const SYS_READDIR: u64 = 211;
const SYS_GETPID: u64 = 214;
const SYS_NETINFO: u64 = 216;
const SYS_CLOCK_GETTIME: u64 = 222;
const SYS_PROCINFO: u64 = 223;
const SYS_CHDIR: u64 = 227;
const SYS_GETCWD: u64 = 228;

const O_RDONLY: usize = 0;
const O_WRONLY: usize = 1;
const O_CREAT: usize = 0x40;
const O_TRUNC: usize = 0x200;
const O_APPEND: usize = 0x400;

const STDIN: usize = 0;
const STDOUT: usize = 1;
const STDERR: usize = 2;
const NEXT_INPUT: usize = 12;
const WORKER_COMMAND: usize = 13;
const SAVED_STDIN: usize = 14;
const SAVED_STDOUT: usize = 15;
const MAX_PIPELINE_STAGES: usize = 15;
const MAX_BG_JOBS: usize = 8;
const LINE_BUF_LEN: usize = 128;
const MAX_ARGS: usize = 16;
const NAME_CAPACITY: usize = 48;

#[repr(C)]
#[derive(Default)]
struct NetInfo {
    available: u8,
    mac: [u8; 6],
    _pad: u8,
    ip: [u8; 4],
    netmask: [u8; 4],
    gateway: [u8; 4],
}

const _: () = assert!(size_of::<NetInfo>() == 20);

#[repr(C)]
#[derive(Default)]
struct TimeSpec {
    tv_sec: u64,
    tv_nsec: u64,
}

#[repr(C)]
struct ProcInfo {
    pid: u32,
    ppid: u32,
    state: u32,
    pages: u32,
    name_len: u32,
    name: [u8; 44],
}

const _: () = assert!(size_of::<TimeSpec>() == 16);
const _: () = assert!(size_of::<ProcInfo>() == 64);

// SAFETY: Callers must supply arguments and valid buffers for the selected syscall.
unsafe fn syscall(number: u64, arg0: usize, arg1: usize, arg2: usize, arg3: usize) -> i64 {
    let result: i64;
    // SAFETY: Arguments follow the syscall ABI, which preserves registers other than x0.
    unsafe {
        asm!(
            "svc #0",
            in("x8") number,
            inlateout("x0") arg0 => result,
            in("x1") arg1,
            in("x2") arg2,
            in("x3") arg3,
            options(nostack),
        );
    }
    result
}

fn sys_read(fd: usize, buf: &mut [u8]) -> i64 {
    // SAFETY: The syscall can write up to buf.len() bytes into this writable slice.
    unsafe { syscall(SYS_READ, fd, buf.as_mut_ptr() as usize, buf.len(), 0) }
}

fn sys_write(fd: usize, buf: &[u8]) -> i64 {
    // SAFETY: This slice is readable for the duration of the syscall.
    unsafe { syscall(SYS_WRITE, fd, buf.as_ptr() as usize, buf.len(), 0) }
}

fn sys_open(path: &str, flags: usize) -> i64 {
    // SAFETY: The path points to readable UTF-8 bytes for the duration of the syscall.
    unsafe { syscall(SYS_OPEN, path.as_ptr() as usize, path.len(), flags, 0) }
}

fn sys_unlink(path: &str) -> i64 {
    // SAFETY: The path points to readable UTF-8 bytes for the duration of the syscall.
    unsafe { syscall(SYS_UNLINK, path.as_ptr() as usize, path.len(), 0, 0) }
}

fn sys_chdir(path: &str) -> i64 {
    // SAFETY: The path bytes are readable for the duration of the syscall.
    unsafe { syscall(SYS_CHDIR, path.as_ptr() as usize, path.len(), 0, 0) }
}

fn sys_getcwd(buf: &mut [u8]) -> i64 {
    // SAFETY: The buffer is writable for the duration of the syscall.
    unsafe { syscall(SYS_GETCWD, buf.as_mut_ptr() as usize, buf.len(), 0, 0) }
}

fn sys_fsinfo(stats: &mut [u32; 5]) -> i64 {
    // SAFETY: The syscall writes five u32 counters into this writable array.
    unsafe { syscall(SYS_FSINFO, stats.as_mut_ptr() as usize, 0, 0, 0) }
}

fn sys_close(fd: usize) -> i64 {
    // SAFETY: The kernel checks the descriptor number and takes no pointer arguments.
    unsafe { syscall(SYS_CLOSE, fd, 0, 0, 0) }
}

fn sys_dup2(oldfd: usize, newfd: usize) -> i64 {
    // SAFETY: The kernel validates both descriptor numbers.
    unsafe { syscall(SYS_DUP2, oldfd, newfd, 0, 0) }
}

fn sys_getrandom(buf: &mut [u8]) -> i64 {
    // SAFETY: The slice is writable for the full requested length.
    unsafe { syscall(SYS_GETRANDOM, buf.as_mut_ptr() as usize, buf.len(), 0, 0) }
}

fn sys_pipe(pair: &mut [u32; 2]) -> i64 {
    // SAFETY: The syscall writes two u32 descriptors into this writable array.
    unsafe { syscall(SYS_PIPE, pair.as_mut_ptr() as usize, 0, 0, 0) }
}

fn sys_spawn(path: &str, argv: &[[usize; 2]]) -> i64 {
    // SAFETY: The path, argument pairs, and strings are readable for the call.
    unsafe {
        syscall(
            SYS_SPAWN,
            path.as_ptr() as usize,
            path.len(),
            argv.as_ptr() as usize,
            argv.len(),
        )
    }
}

fn sys_kill(pid: usize, signal: usize) -> i64 {
    // SAFETY: SYS_KILL takes a PID and a signal number, with no pointers.
    unsafe { syscall(SYS_KILL, pid, signal, 0, 0) }
}

fn sys_readdir(index: usize, name: &mut [u8], size: &mut usize) -> i64 {
    // SAFETY: The name slice and size word are writable for the call.
    unsafe {
        syscall(
            SYS_READDIR,
            index,
            name.as_mut_ptr() as usize,
            name.len(),
            size as *mut usize as usize,
        )
    }
}

fn sys_waitpid(pid: usize) -> i64 {
    // SAFETY: The kernel checks the PID and takes no pointer arguments.
    unsafe { syscall(SYS_WAITPID, pid, 0, 0, 0) }
}

fn sys_clock_gettime(time: &mut TimeSpec) -> i64 {
    // SAFETY: x0 points to a writable record with the kernel's TimeSpec layout.
    unsafe { syscall(SYS_CLOCK_GETTIME, time as *mut TimeSpec as usize, 0, 0, 0) }
}

fn sys_procinfo(index: usize, info: &mut ProcInfo) -> i64 {
    // SAFETY: x1 points to a writable record with the kernel's ProcInfo layout.
    unsafe { syscall(SYS_PROCINFO, index, info as *mut ProcInfo as usize, 0, 0) }
}

fn sys_getpid() -> i64 {
    // SAFETY: SYS_GETPID takes no arguments.
    unsafe { syscall(SYS_GETPID, 0, 0, 0, 0) }
}

fn sys_netinfo(info: &mut NetInfo) -> i64 {
    // SAFETY: The syscall writes a C-layout NetInfo into this writable buffer.
    unsafe { syscall(SYS_NETINFO, info as *mut NetInfo as usize, 0, 0, 0) }
}

fn sys_exit(code: i32) -> ! {
    // SAFETY: SYS_EXIT accepts the exit status in x0 and never returns.
    unsafe {
        asm!(
            "svc #0",
            in("x8") SYS_EXIT,
            in("x0") code as u64,
            options(noreturn, nostack),
        );
    }
}

fn write_all(fd: usize, mut buf: &[u8]) -> Result<(), fmt::Error> {
    while !buf.is_empty() {
        let written = sys_write(fd, buf);
        if written <= 0 || written as usize > buf.len() {
            return Err(fmt::Error);
        }
        buf = &buf[written as usize..];
    }
    Ok(())
}

struct Output(usize);

impl Write for Output {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        write_all(self.0, text.as_bytes())
    }
}

fn print(text: &str) {
    let _ = Output(STDOUT).write_str(text);
}

struct Fd(usize);

impl Fd {
    fn duplicate(fd: usize, target: usize) -> Result<Self, &'static str> {
        if sys_dup2(fd, target) < 0 {
            return Err("could not duplicate descriptor");
        }
        Ok(Self(target))
    }

    fn move_to(self, target: usize) -> Result<(), &'static str> {
        if sys_dup2(self.0, target) < 0 {
            return Err("could not duplicate descriptor");
        }
        Ok(())
    }
}

impl Drop for Fd {
    fn drop(&mut self) {
        let _ = sys_close(self.0);
    }
}

fn cat(path: &str, has_input: bool, interactive: bool) {
    let file = if path.is_empty() {
        if !has_input {
            let _ = Output(STDERR).write_str("usage: cat <file>\n");
            return;
        }
        None
    } else {
        let fd = sys_open(path, O_RDONLY);
        if fd < 0 {
            let _ = writeln!(Output(STDERR), "cat: cannot open {path} ({fd})");
            return;
        }
        Some(Fd(fd as usize))
    };
    let fd = file.as_ref().map_or(STDIN, |file| file.0);
    let mut buf = [0; 256];
    let mut last = None;
    loop {
        let count = sys_read(fd, &mut buf);
        if count == 0 {
            break;
        }
        if count < 0 || count as usize > buf.len() {
            let _ = Output(STDERR).write_str("cat: read failed\n");
            return;
        }
        if write_all(STDOUT, &buf[..count as usize]).is_err() {
            let _ = Output(STDERR).write_str("cat: write failed\n");
            break;
        }
        last = Some(buf[count as usize - 1]);
    }
    if interactive && last.is_some_and(|byte| byte != b'\n') {
        print("\n");
    }
}

fn fsinfo() {
    let mut stats = [0; 5];
    let result = sys_fsinfo(&mut stats);
    let [total, used, free, active, max] = stats;
    if result < 0 || total == 0 {
        print("fsinfo: AegisFS not mounted\n");
        return;
    }
    let _ = writeln!(
        Output(STDOUT),
        "AegisFS: {total} sectors ({used} used, {free} free), {active}/{max} files"
    );
}

fn netinfo() {
    let mut info = NetInfo::default();
    let result = sys_netinfo(&mut info);
    if result < 0 {
        let _ = writeln!(
            Output(STDOUT),
            "netinfo: cannot get interface status ({result})"
        );
        return;
    }
    let status = if info.available != 0 {
        "up"
    } else {
        "unavailable"
    };
    let [a, b, c, d, e, f] = info.mac;
    let ip = Ipv4Addr::from(info.ip);
    let prefix = u32::from_be_bytes(info.netmask).count_ones();
    let gateway = Ipv4Addr::from(info.gateway);
    let _ = writeln!(
        Output(STDOUT),
        "virtio-net: {status}\n  MAC     : {a:02x}:{b:02x}:{c:02x}:{d:02x}:{e:02x}:{f:02x}\n  IPv4    : {ip}/{prefix}\n  gateway : {gateway}"
    );
}

fn ls() {
    let mut name = [0; NAME_CAPACITY];
    for index in 0.. {
        let mut size = 0;
        let len = sys_readdir(index, &mut name, &mut size);
        if len == 0 {
            break;
        }
        if len < 0 || len as usize > name.len() {
            let _ = writeln!(Output(STDERR), "ls: readdir failed ({len})");
            break;
        }
        let Ok(name) = core::str::from_utf8(&name[..len as usize]) else {
            let _ = writeln!(Output(STDERR), "ls: invalid filename");
            break;
        };
        if writeln!(Output(STDOUT), "{name}  ({size} bytes)").is_err() {
            break;
        }
    }
}

fn write_file(command: &str, path: &str, flags: usize, text: &str) {
    let fd = sys_open(path, O_WRONLY | O_CREAT | flags);
    if fd < 0 {
        let _ = writeln!(Output(STDERR), "{command}: cannot open {path} ({fd})");
        return;
    }
    let fd = fd as usize;
    let wrote = write_all(fd, text.as_bytes());
    let closed = sys_close(fd);
    if wrote.is_err() || closed < 0 {
        let _ = writeln!(Output(STDERR), "{command}: I/O failed");
    }
}

struct Child {
    pid: usize,
    report_exit: bool,
}

fn spawn(path: &str, args: &str, report_exit: bool) -> Option<Child> {
    let mut argv = [[0; 2]; MAX_ARGS];
    let mut argc = 0;
    for word in core::iter::once(path).chain(args.split_whitespace()) {
        let Some(pair) = argv.get_mut(argc) else {
            let _ = writeln!(Output(STDERR), "run: too many arguments (max {MAX_ARGS})");
            return None;
        };
        *pair = [word.as_ptr() as usize, word.len()];
        argc += 1;
    }
    let pid = sys_spawn(path, &argv[..argc]);
    if pid < 0 {
        let _ = writeln!(Output(STDERR), "run: cannot spawn {path} ({pid})");
        return None;
    }
    Some(Child {
        pid: pid as usize,
        report_exit,
    })
}

fn kill(args: &str) {
    let mut words = args.split_whitespace();
    let pid = words.next().and_then(|word| word.parse::<usize>().ok());
    let signal = words.next().map_or(Ok(9), str::parse::<usize>);
    match (pid, signal, words.next()) {
        (Some(pid), Ok(signal @ (2 | 9)), None) => {
            let result = sys_kill(pid, signal);
            if result < 0 {
                let _ = writeln!(Output(STDERR), "kill: cannot signal {pid} ({result})");
            }
        }
        _ => {
            let _ = writeln!(Output(STDERR), "usage: kill <pid> [sig]");
        }
    }
}

impl Child {
    fn wait(self, output: usize) -> i32 {
        let code = sys_waitpid(self.pid);
        if self.report_exit {
            let _ = writeln!(Output(output), "[sh] exited with code {code}");
        } else if code != 0 {
            let _ = writeln!(Output(STDERR), "[sh] process exited with code {code}");
        }
        code as i32
    }
}

struct Job {
    pids: [usize; MAX_PIPELINE_STAGES],
    len: usize,
}

impl Job {
    const fn new() -> Self {
        Self {
            pids: [0; MAX_PIPELINE_STAGES],
            len: 0,
        }
    }

    fn push(&mut self, pid: usize) {
        self.pids[self.len] = pid;
        self.len += 1;
    }

    fn children(&self) -> &[usize] {
        &self.pids[..self.len]
    }

    fn pid(&self) -> Option<usize> {
        self.children().last().copied()
    }

    fn wait(&mut self) -> i64 {
        let mut status = 0;
        for &pid in self.children() {
            status = sys_waitpid(pid);
        }
        self.len = 0;
        status
    }

    fn reap(&mut self) {
        if let Some(pid) = self.pid() {
            let status = self.wait();
            let _ = writeln!(Output(STDOUT), "[done] pid={pid} status={status}");
        }
    }
}

struct BackgroundJobs([Job; MAX_BG_JOBS]);

impl BackgroundJobs {
    const fn new() -> Self {
        Self([const { Job::new() }; MAX_BG_JOBS])
    }

    fn add(&mut self, slot: usize, job: Job) {
        if let Some(pid) = job.pid() {
            self.0[slot] = job;
            let _ = writeln!(Output(STDOUT), "[bg] pid={pid}");
        }
    }

    fn active_jobs(&self) -> Option<[bool; MAX_BG_JOBS]> {
        let mut active = [false; MAX_BG_JOBS];
        let mut info = ProcInfo {
            pid: 0,
            ppid: 0,
            state: 0,
            pages: 0,
            name_len: 0,
            name: [0; 44],
        };
        for index in 0.. {
            match sys_procinfo(index, &mut info) {
                0 => return Some(active),
                1 => {}
                _ => return None,
            }
            for (job, active) in self.0.iter().zip(&mut active) {
                *active |= job.children().contains(&(info.pid as usize));
            }
        }
        Some(active)
    }

    fn reap_finished(&mut self) {
        if self.0.iter().all(|job| job.len == 0) {
            return;
        }
        let Some(first) = self.active_jobs() else {
            return;
        };
        if self
            .0
            .iter()
            .zip(first)
            .all(|(job, active)| active || job.len == 0)
        {
            return;
        }
        let Some(second) = self.active_jobs() else {
            return;
        };
        for (job, (first, second)) in self.0.iter_mut().zip(first.into_iter().zip(second)) {
            if !first && !second {
                job.reap();
            }
        }
    }

    fn list(&mut self) {
        self.reap_finished();
        for pid in self.0.iter().filter_map(Job::pid) {
            let _ = writeln!(Output(STDOUT), "[bg] pid={pid}");
        }
    }

    fn wait(&mut self, arg: &str) {
        let arg = arg.trim_end();
        if arg.is_empty() {
            for job in &mut self.0 {
                job.reap();
            }
            return;
        }
        let Ok(pid) = arg.parse::<usize>() else {
            print("usage: wait [pid]\n");
            return;
        };
        if let Some(job) = self.0.iter_mut().find(|job| job.pid() == Some(pid)) {
            job.reap();
        } else {
            let _ = writeln!(Output(STDERR), "wait: unknown background pid {pid}");
        }
    }

    fn exit(&mut self, code: i32) -> ! {
        self.reap_finished();
        sys_exit(code)
    }
}

fn rand(arg: &str) {
    let count = if arg.is_empty() {
        Some(4)
    } else {
        arg.trim_end().parse::<usize>().ok().map(|n| n.clamp(1, 16))
    };
    let Some(count) = count else {
        let _ = Output(STDERR).write_str("usage: rand [N]\n");
        return;
    };
    let mut bytes = [0; 16 * size_of::<u64>()];
    let bytes = &mut bytes[..count * size_of::<u64>()];
    let result = sys_getrandom(bytes);
    if result != bytes.len() as i64 {
        let _ = writeln!(Output(STDERR), "rand: getrandom failed ({result})");
        return;
    }
    for word in bytes.chunks_exact(size_of::<u64>()) {
        let value = u64::from_le_bytes(word.try_into().unwrap());
        if writeln!(Output(STDOUT), "0x{value:016x}").is_err() {
            break;
        }
    }
}

fn pipe_matches(read_fd: usize, mut expected: &[u8]) -> bool {
    let mut buf = [0; 8];
    let mut matches = true;
    loop {
        let count = sys_read(read_fd, &mut buf);
        if count <= 0 {
            return count == 0 && matches && expected.is_empty();
        }
        let bytes = &buf[..count as usize];
        if let Some(rest) = expected.strip_prefix(bytes) {
            expected = rest;
        } else {
            matches = false;
        }
    }
}

fn pipetest() {
    let mut pair = [0; 2];
    if sys_pipe(&mut pair) != 0 {
        print("[pipetest] could not create pipe\n");
        return;
    }

    let [read_fd, write_fd] = pair.map(|fd| fd as usize);
    let message = b"ping-over-pipe";
    let wrote = write_all(write_fd, message).is_ok();
    let closed = sys_close(write_fd) == 0;
    let matches = closed && pipe_matches(read_fd, message);
    let read_closed = sys_close(read_fd) == 0;

    if wrote && matches && read_closed {
        print("[pipetest] ok\n");
    } else {
        print("[pipetest] failed\n");
    }
}

fn split_command(line: &str) -> (&str, &str) {
    let line = line.trim_start();
    let end = line.find(char::is_whitespace).unwrap_or(line.len());
    let (command, rest) = line.split_at(end);
    (command, rest.trim_start())
}

fn execute_stage(
    line: &str,
    has_input: bool,
    interactive: bool,
    jobs: Option<&mut BackgroundJobs>,
) -> Option<Child> {
    let (command, arg) = split_command(line);

    match command {
        "" => {}
        "help" => print(concat!(
            "help\necho <text>\nfsinfo\nls\ncd [path]\npwd\ncat <file>\ntouch <file>\n",
            "write <file> <text>\nappend <file> <text>\nrm <file>\n",
            "uptime\npid\nnetinfo\nrand [N]\nrun <file> [args ...]\nkill <pid> [sig]\npipetest\nexit [code]\n",
            "jobs\nwait [pid]\n",
            "<file.elf> [args ...]\ncmd1 | cmd2\ncmd < infile > outfile\ncmd >> outfile\ncmd &\n",
        )),
        "echo" => {
            print(arg);
            print("\n");
        }
        "fsinfo" if arg.is_empty() => fsinfo(),
        "fsinfo" => print("usage: fsinfo\n"),
        "netinfo" if arg.is_empty() => netinfo(),
        "netinfo" => print("usage: netinfo\n"),
        "ls" if arg.is_empty() => ls(),
        "ls" => print("usage: ls\n"),
        "cd" => {
            let path = if arg.is_empty() { "/" } else { arg.trim_end() };
            let result = sys_chdir(path);
            if result < 0 {
                let _ = writeln!(
                    Output(STDERR),
                    "cd: cannot change directory to {path} ({result})"
                );
            }
        }
        "pwd" if arg.is_empty() => {
            let mut cwd = [0; NAME_CAPACITY];
            let len = sys_getcwd(&mut cwd);
            if len > 0 && len as usize <= cwd.len() {
                let _ =
                    write_all(STDOUT, &cwd[..len as usize]).and_then(|()| write_all(STDOUT, b"\n"));
            } else {
                let _ = writeln!(Output(STDERR), "pwd: cannot read working directory ({len})");
            }
        }
        "pwd" => {
            let _ = Output(STDERR).write_str("usage: pwd\n");
        }
        "cat" => cat(arg.trim_end(), has_input, interactive),
        "touch" | "rm" => {
            let path = arg.trim_end();
            if path.is_empty() || path.contains(char::is_whitespace) {
                let _ = writeln!(Output(STDERR), "usage: {command} <file>");
            } else if command == "touch" {
                write_file(command, path, 0, "");
            } else {
                let result = sys_unlink(path);
                if result < 0 {
                    let _ = writeln!(Output(STDERR), "rm: cannot remove {path} ({result})");
                }
            }
        }
        "write" | "append" => {
            if let Some((path, text)) = arg.trim_end().split_once(char::is_whitespace) {
                let flags = if command == "write" {
                    O_TRUNC
                } else {
                    O_APPEND
                };
                write_file(command, path, flags, text.trim_start());
            } else {
                let _ = writeln!(Output(STDERR), "usage: {command} <file> <text>");
            }
        }
        "uptime" => {
            let mut time = TimeSpec::default();
            let result = sys_clock_gettime(&mut time);
            if result == 0 {
                let millis = time.tv_sec * 1_000 + time.tv_nsec / 1_000_000;
                let _ = writeln!(Output(STDOUT), "uptime: {millis} ms");
            } else {
                let _ = writeln!(Output(STDERR), "uptime: cannot read clock ({result})");
            }
        }
        "pid" => {
            let pid = sys_getpid();
            if pid < 0 {
                let _ = writeln!(Output(STDERR), "pid: cannot get process ID ({pid})");
            } else {
                let _ = writeln!(Output(STDOUT), "[sh] pid={pid}");
            }
        }
        "rand" => rand(arg),
        "run" if arg.is_empty() => print("usage: run <file> [args ...]\n"),
        "run" => {
            let (path, args) = arg.split_once(char::is_whitespace).unwrap_or((arg, ""));
            return spawn(path, args, true);
        }
        "kill" => kill(arg),
        "jobs" if !arg.is_empty() => print("usage: jobs\n"),
        "jobs" | "wait" => match jobs {
            Some(jobs) if command == "jobs" => jobs.list(),
            Some(jobs) => jobs.wait(arg),
            None => {
                let _ = writeln!(Output(STDERR), "{command}: requires the interactive shell");
            }
        },
        "pipetest" => pipetest(),
        "exit" => {
            let code = if arg.is_empty() {
                Ok(0)
            } else {
                arg.trim_end().parse()
            };
            match (code, jobs) {
                (Ok(code), Some(jobs)) => jobs.exit(code),
                (Ok(code), None) => sys_exit(code),
                (Err(_), _) => print("usage: exit [code]\n"),
            }
        }
        _ if command.ends_with(".elf") => return spawn(command, arg, false),
        _ => {
            let _ = Output(STDERR).write_str("unknown command (type 'help')\n");
        }
    }
    None
}

struct Stage<'a> {
    command: &'a str,
    input: Option<&'a str>,
    output: Option<(&'a str, usize)>,
}

impl<'a> Stage<'a> {
    fn parse(line: &'a str) -> Result<Self, &'static str> {
        let (command, mut redirects) = line.split_at(line.find(['<', '>']).unwrap_or(line.len()));
        let mut stage = Self {
            command: command.trim(),
            input: None,
            output: None,
        };
        if stage.command.is_empty() {
            return Err("missing command");
        }
        while !redirects.is_empty() {
            let (op, rest) = if let Some(rest) = redirects.strip_prefix(">>") {
                (">>", rest)
            } else {
                redirects.split_at(1)
            };
            let (path, next) = rest.split_at(rest.find(['<', '>']).unwrap_or(rest.len()));
            let path = path.trim();
            if path.is_empty() || path.contains(char::is_whitespace) {
                return Err("redirection requires one file name");
            }
            match op {
                "<" if stage.input.is_none() => stage.input = Some(path),
                ">" | ">>" if stage.output.is_none() => {
                    let mode = if op == ">>" { O_APPEND } else { O_TRUNC };
                    stage.output = Some((path, O_WRONLY | O_CREAT | mode));
                }
                _ => return Err("duplicate redirection"),
            }
            redirects = next;
        }
        Ok(stage)
    }

    fn redirect(&self) -> Result<(), &'static str> {
        if let Some(path) = self.input {
            redirect_file(path, O_RDONLY, STDIN)?;
        }
        if let Some((path, flags)) = self.output {
            redirect_file(path, flags, STDOUT)?;
        }
        Ok(())
    }
}

fn redirect_file(path: &str, flags: usize, target: usize) -> Result<(), &'static str> {
    let fd = sys_open(path, flags);
    if fd < 0 {
        let _ = writeln!(Output(STDERR), "[sh] cannot open {path} ({fd})");
        return Err("redirection failed");
    }
    Fd(fd as usize).move_to(target)
}

struct SavedStdio {
    input: Fd,
    output: Fd,
}

impl SavedStdio {
    fn save() -> Result<Self, &'static str> {
        Ok(Self {
            input: Fd::duplicate(STDIN, SAVED_STDIN)?,
            output: Fd::duplicate(STDOUT, SAVED_STDOUT)?,
        })
    }

    fn restore(&self) {
        let _ = sys_dup2(self.input.0, STDIN);
        let _ = sys_dup2(self.output.0, STDOUT);
    }
}

fn new_pipe() -> Result<(Fd, Fd), &'static str> {
    let mut pair = [0; 2];
    if sys_pipe(&mut pair) < 0 {
        return Err("could not create pipe");
    }
    Ok((Fd(pair[0] as usize), Fd(pair[1] as usize)))
}

fn launch_stage(
    stage: Stage<'_>,
    input: Option<Fd>,
    has_next: bool,
    background: bool,
) -> Result<(Option<usize>, Option<Fd>), &'static str> {
    let has_input = input.is_some() || stage.input.is_some();
    if let Some(reader) = input {
        reader.move_to(STDIN)?;
    }
    let mut next = None;
    if has_next {
        let (reader, writer) = new_pipe()?;
        next = Some(Fd::duplicate(reader.0, NEXT_INPUT)?);
        drop(reader);
        writer.move_to(STDOUT)?;
    }
    stage.redirect()?;

    if background {
        if !has_input {
            let (reader, writer) = new_pipe()?;
            drop(writer);
            reader.move_to(STDIN)?;
        }
        let (command, _) = split_command(stage.command);
        if !has_next && (command == "run" || command.ends_with(".elf")) {
            let child = execute_stage(stage.command, has_input, false, None);
            return Ok((child.map(|child| child.pid), None));
        }
    }

    let (reader, writer) = new_pipe()?;
    let command = Fd::duplicate(reader.0, WORKER_COMMAND)?;
    drop(reader);
    write_all(writer.0, &[u8::from(has_input)]).map_err(|_| "could not send stage input flag")?;
    write_all(writer.0, stage.command.as_bytes()).map_err(|_| "could not send stage command")?;
    drop(writer);
    let pid = sys_spawn("sh.elf", &[]);
    drop(command);
    if pid < 0 {
        let _ = writeln!(Output(STDERR), "[sh] cannot start pipeline stage ({pid})");
        return Err("pipeline launch failed");
    }
    Ok((Some(pid as usize), next))
}

fn launch_pipeline(line: &str, saved: &SavedStdio, background: bool, job: &mut Job) {
    let mut stages = line.split('|').peekable();
    let mut input = None;
    while let Some(stage) = stages.next() {
        let result = Stage::parse(stage).and_then(|stage| {
            launch_stage(stage, input.take(), stages.peek().is_some(), background)
        });
        saved.restore();
        match result {
            Ok((pid, next)) => {
                if let Some(pid) = pid {
                    job.push(pid);
                }
                input = next;
            }
            Err(error) => {
                let _ = writeln!(Output(STDERR), "[sh] {error}");
                break;
            }
        }
    }
}

fn execute(line: &str, jobs: &mut BackgroundJobs) {
    let line = line.trim_end();
    if line.is_empty() {
        return;
    }
    let background = line
        .strip_suffix('&')
        .filter(|command| command.is_empty() || command.ends_with(char::is_whitespace));
    let line = background.unwrap_or(line);
    let mut count = 0;
    for stage in line.split('|') {
        if let Err(error) = Stage::parse(stage) {
            let _ = writeln!(Output(STDERR), "[sh] {error}");
            return;
        }
        count += 1;
    }
    if count > MAX_PIPELINE_STAGES {
        let _ = writeln!(Output(STDERR), "[sh] too many pipeline stages");
        return;
    }
    if background.is_none() && !line.contains(['|', '<', '>']) {
        if let Some(child) = execute_stage(line, false, true, Some(jobs)) {
            child.wait(STDOUT);
        }
        return;
    }
    let slot = if background.is_some() {
        let Some(slot) = jobs.0.iter().position(|job| job.len == 0) else {
            print("[sh] background job table is full\n");
            return;
        };
        Some(slot)
    } else {
        None
    };
    let saved = match SavedStdio::save() {
        Ok(saved) => saved,
        Err(error) => {
            let _ = writeln!(Output(STDERR), "[sh] {error}");
            return;
        }
    };
    if count > 1 || slot.is_some() {
        let mut job = Job::new();
        launch_pipeline(line, &saved, slot.is_some(), &mut job);
        drop(saved);
        if let Some(slot) = slot {
            jobs.add(slot, job);
        } else {
            job.wait();
        }
    } else {
        let stage = Stage::parse(line).unwrap();
        let child = match stage.redirect() {
            Ok(()) => execute_stage(stage.command, stage.input.is_some(), false, Some(jobs)),
            Err(error) => {
                let _ = writeln!(Output(STDERR), "[sh] {error}");
                None
            }
        };
        saved.restore();
        drop(saved);
        if let Some(child) = child {
            child.wait(STDERR);
        }
    }
}

fn run_worker() {
    let mut flag = [0];
    let read = sys_read(WORKER_COMMAND, &mut flag);
    if read == -9 {
        return;
    }
    for fd in [NEXT_INPUT, SAVED_STDIN, SAVED_STDOUT] {
        let _ = sys_close(fd);
    }
    let mut command = [0; LINE_BUF_LEN];
    let len = sys_read(WORKER_COMMAND, &mut command);
    let _ = sys_close(WORKER_COMMAND);
    if read != 1 || len <= 0 || len as usize > command.len() {
        sys_exit(1);
    }
    let Ok(command) = core::str::from_utf8(&command[..len as usize]) else {
        sys_exit(1);
    };
    if let Some(child) = execute_stage(command, flag[0] != 0, false, None) {
        let _ = sys_close(STDIN);
        let _ = sys_close(STDOUT);
        sys_exit(child.wait(STDERR));
    }
    sys_exit(0);
}

#[unsafe(no_mangle)]
pub extern "C" fn _start() -> ! {
    run_worker();
    print("Aegis EL0 shell (sh.elf) — type 'help'\n");
    print("sh> ");

    let mut line = [0; LINE_BUF_LEN];
    let mut len = 0;
    let mut last_cr = false;
    let mut input = [0];
    let mut jobs = BackgroundJobs::new();

    loop {
        match sys_read(STDIN, &mut input) {
            1 => {}
            0 => jobs.exit(0),
            _ => {
                print("[sh] input failed\n");
                sys_exit(1);
            }
        }

        let byte = input[0];
        if byte == b'\n' && last_cr {
            last_cr = false;
            continue;
        }
        last_cr = byte == b'\r';
        match byte {
            b'\r' | b'\n' => {
                print("\n");
                if let Ok(command) = core::str::from_utf8(&line[..len]) {
                    execute(command, &mut jobs);
                }
                len = 0;
                jobs.reap_finished();
                print("sh> ");
            }
            0x08 | 0x7f if len > 0 => {
                len -= 1;
                print("\x08 \x08");
            }
            0x20..=0x7e if len < line.len() => {
                line[len] = byte;
                len += 1;
                let _ = write_all(STDOUT, &input);
            }
            _ => {}
        }
    }
}

#[panic_handler]
fn panic(_info: &PanicInfo) -> ! {
    sys_exit(1);
}
