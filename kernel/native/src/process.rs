//! Processes: isolated Mantis machines that the JavaScript scheduler runs.
//!
//! This is the mechanism only. A process is a machine with its own heap, its
//! own timers and a mailbox, and it never sees the hardware. The policy, who
//! runs next and for how long, belongs to the scheduler written in
//! JavaScript, which calls `run` with a time slice in milliseconds.
//!
//! A turn delivers the waiting messages to `process.onmessage`, runs the
//! promise jobs and the timers that are due. On the bare machine every process
//! has a thread of its own, so the timer takes the processor away from it when
//! the slice is over, even in the middle of a native function, and the process
//! goes on from the same place at its next turn. Where there are no threads,
//! as in the host tests, the machine of the process pauses by instruction
//! count instead. A total limit of processor time, set by the spawner, ends a
//! process that never stops.
//!
//! Messages are copied as JSON text, so processes share nothing.

use crate::preempt::Guard;
use alloc::boxed::Box;
use alloc::collections::VecDeque;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::cell::UnsafeCell;
use mantis::value::Value;
use mantis::vm::{Error, RuntimeError, Vm};

#[cfg(all(target_arch = "x86_64", not(test)))]
use crate::thread::Thread;
/// Where there are no threads a process has none, this stands in for the type.
#[cfg(not(all(target_arch = "x86_64", not(test))))]
pub struct Thread;

/// The most messages waiting for one process.
const MAX_MAIL: usize = 1024;
/// Heap limit of a new process unless the spawner says otherwise, 16 MiB.
pub const DEFAULT_MEMORY: usize = 16 << 20;
/// Milliseconds the first run of a script may take unless the spawner says
/// otherwise. A script that needs more goes on at the next turn.
pub const DEFAULT_START_MS: u64 = 4;
/// Without threads a millisecond is this many instructions of the machine.
#[cfg(not(all(target_arch = "x86_64", not(test))))]
const FUEL_PER_MS: u64 = 20_000;

/// What the machine provides to the processes it hosts.
#[derive(Clone, Copy)]
pub struct Environment {
    pub print: fn(&str),
    pub clock: fn() -> f64,
    pub monotonic: fn() -> f64,
    pub entropy: fn() -> u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    /// Has work to do now: a script that was interrupted, messages, promise
    /// jobs or a timer that is due.
    Ready,
    /// Only waits for a timer.
    Waiting,
    /// Has nothing to do until a message arrives.
    Idle,
    Exited,
    Crashed,
}

impl State {
    pub fn name(self) -> &'static str {
        match self {
            State::Ready => "ready",
            State::Waiting => "waiting",
            State::Idle => "idle",
            State::Exited => "exited",
            State::Crashed => "crashed",
        }
    }
}

struct Process {
    vm: Box<Vm>,
}

/// What a turn found out.
pub struct Report {
    pub state: State,
    /// The reason when the process ended badly.
    pub error: Option<String>,
    /// Milliseconds until the next timer, when one is set.
    pub wake_in: Option<f64>,
}

/// A line of the process list.
pub struct Info {
    pub pid: u32,
    pub name: String,
    pub state: State,
    pub mail: usize,
    pub wake_in: Option<f64>,
    pub heap_bytes: usize,
    /// Milliseconds of processor time used so far.
    pub cpu: u64,
}

/// What the process itself found out at the end of a turn.
struct Executed {
    state: State,
    error: Option<String>,
    wake_in: Option<f64>,
    heap_bytes: usize,
    /// The script was interrupted and has work left.
    paused: bool,
}

struct Slot {
    process: Option<Box<Process>>,
    thread: Option<Box<Thread>>,
    /// The script that the first turn runs.
    #[cfg_attr(not(all(target_arch = "x86_64", not(test))), allow(dead_code))]
    source: Option<String>,
    /// What the thread found out, waiting for the kernel thread to read it.
    #[cfg_attr(not(all(target_arch = "x86_64", not(test))), allow(dead_code))]
    result: Option<Executed>,
    /// The process asked to end with `process.exit`.
    exit_requested: bool,
    /// Set while the process is dead, with the way it ended.
    ended: Option<(State, Option<String>)>,
    mail: VecDeque<(u32, String)>,
    /// When the next timer is due, on the monotonic clock.
    wake_at: Option<f64>,
    /// The script was interrupted in the middle and has work left.
    paused: bool,
    /// Microseconds of processor time used so far.
    cpu_us: u64,
    /// The process is ended when it has used this much.
    cpu_limit_us: Option<u64>,
    heap_bytes: usize,
    name: String,
}

struct Table {
    slots: Vec<Slot>,
    environment: Option<Environment>,
    /// The process whose code is running, 0 for the kernel itself.
    current: u32,
}

struct Global(UnsafeCell<Table>);

// SAFETY: the kernel runs on one core, and a process thread only touches the
// table inside a preemption guard, so the kernel thread never sees it half changed.
unsafe impl Sync for Global {}

static TABLE: Global = Global(UnsafeCell::new(Table {
    slots: Vec::new(),
    environment: None,
    current: 0,
}));

fn table() -> &'static mut Table {
    // SAFETY: see the Sync impl, and no reference outlives a call.
    unsafe { &mut *TABLE.0.get() }
}

/// Tells the process layer what the machine offers. Call it once, before `spawn`.
pub fn init(environment: Environment) {
    table().environment = Some(environment);
}

fn slot(pid: u32) -> Option<&'static mut Slot> {
    // Process 1 is the first one, 0 is the kernel.
    let index = (pid as usize).checked_sub(1)?;
    table().slots.get_mut(index)
}

/// The process whose code is running, 0 for the kernel.
pub fn current() -> u32 {
    table().current
}

fn print_prefixed(text: &str) {
    let _guard = Guard::new();
    let table = table();
    let Some(environment) = table.environment else {
        return;
    };
    let pid = table.current;
    let name = slot(pid).map(|s| s.name.clone()).unwrap_or_default();
    for line in text.split_inclusive('\n') {
        (environment.print)(&format!("[{pid} {name}] {line}"));
    }
}

// What process code asks of the kernel. On the machine itself a process runs
// in ring 3 and every one of these is a system call. Where there are no
// threads (the host tests) they call the kernel directly.

#[cfg(all(target_arch = "x86_64", not(test)))]
mod ask {
    use crate::syscall::{self, call};
    use alloc::boxed::Box;
    use alloc::string::String;

    pub fn say(text: &str) {
        call(syscall::PRINT, text.as_ptr() as u64, text.len() as u64, 0);
    }

    pub fn clock() -> f64 {
        f64::from_bits(call(syscall::CLOCK, 0, 0, 0))
    }

    pub fn post(to: u32, text: &str) -> Result<(), &'static str> {
        match call(
            syscall::SEND,
            u64::from(to),
            text.as_ptr() as u64,
            text.len() as u64,
        ) {
            0 => Ok(()),
            1 => Err("no such process"),
            2 => Err("the process has ended"),
            _ => Err("the mailbox is full"),
        }
    }

    pub fn request_exit(pid: u32) {
        call(syscall::EXIT, u64::from(pid), 0, 0);
    }

    pub fn take_exit(pid: u32) -> bool {
        call(syscall::EXIT, u64::from(pid), 1, 0) != 0
    }

    pub fn mail_count(pid: u32) -> usize {
        call(syscall::MAIL_COUNT, u64::from(pid), 0, 0) as usize
    }

    pub fn mail_take(pid: u32) -> Option<(u32, String)> {
        let pointer = call(syscall::MAIL_TAKE, u64::from(pid), 0, 0) as *mut (u32, String);
        // SAFETY: the kernel boxed the pair and gave up its ownership.
        (!pointer.is_null()).then(|| *unsafe { Box::from_raw(pointer) })
    }
}

#[cfg(not(all(target_arch = "x86_64", not(test))))]
mod ask {
    use super::*;

    pub fn say(text: &str) {
        print_prefixed(text);
    }

    pub fn clock() -> f64 {
        table().environment.map_or(0.0, |e| (e.clock)())
    }

    pub fn post(to: u32, text: &str) -> Result<(), &'static str> {
        send(current(), to, text.to_string())
    }

    pub fn request_exit(pid: u32) {
        if let Some(s) = slot(pid) {
            s.exit_requested = true;
        }
    }

    pub fn take_exit(pid: u32) -> bool {
        slot(pid).is_some_and(|s| core::mem::take(&mut s.exit_requested))
    }

    pub fn mail_count(pid: u32) -> usize {
        slot(pid).map_or(0, |s| s.mail.len())
    }

    pub fn mail_take(pid: u32) -> Option<(u32, String)> {
        next_mail(pid)
    }
}

/// Starts a process from source text. The script runs at once for up to
/// `start_ms` milliseconds, and goes on at the next turn when it is not
/// finished. `cpu_limit_ms` ends the process when it has used that much
/// processor time. Returns the process number.
pub fn spawn(
    name: &str,
    source: &str,
    memory: usize,
    start_ms: u64,
    cpu_limit_ms: Option<u64>,
) -> Result<u32, String> {
    let environment = table().environment.ok_or("processes are not set up")?;
    let mut vm = Box::new(Vm::new());
    vm.set_output(ask::say);
    vm.set_clock(ask::clock);
    vm.set_monotonic(environment.monotonic);
    vm.seed_random((environment.entropy)());
    vm.set_memory_limit(Some(memory));
    vm.set_preemptible(true);
    vm.set_script_name(name);
    let pid = table().slots.len() as u32 + 1;
    install_process_object(&mut vm, pid, name);
    let thread = make_thread(pid)?;
    table().slots.push(Slot {
        process: Some(Box::new(Process { vm })),
        thread,
        source: None,
        result: None,
        exit_requested: false,
        ended: None,
        mail: VecDeque::new(),
        wake_at: None,
        paused: false,
        cpu_us: 0,
        cpu_limit_us: cpu_limit_ms.map(|ms| ms.saturating_mul(1000)),
        heap_bytes: 0,
        name: name.to_string(),
    });
    let report = turn(pid, start_ms, Some(source));
    match report.state {
        State::Crashed => Err(report.error.unwrap_or_else(|| "the script failed".into())),
        _ => Ok(pid),
    }
}

fn install_process_object(vm: &mut Vm, pid: u32, name: &str) {
    let process = vm.host_object("process");
    vm.host_set(process, "pid", Value::number(f64::from(pid)));
    let text = vm.host_string(name);
    vm.host_set(process, "name", text);
    vm.host_function(process, "send", |vm, _, args| {
        let to = vm.to_number(args.first().copied().unwrap_or(Value::UNDEFINED))?;
        let value = args.get(1).copied().unwrap_or(Value::UNDEFINED);
        let Ok(Some(text)) = vm.host_json_stringify(value) else {
            return Err(RuntimeError::Type("the message cannot be sent"));
        };
        ask::post(to as u32, &text).map_err(RuntimeError::Range)?;
        Ok(Value::UNDEFINED)
    });
    vm.host_function(process, "exit", |_, _, _| {
        ask::request_exit(current());
        Err(RuntimeError::Terminated)
    });
    vm.host_function(process, "breakIn", |_, _, _| {
        #[cfg(all(target_arch = "x86_64", not(test)))]
        // SAFETY: none, this is meant to fault. Ring 3 may not disable interrupts.
        unsafe {
            core::arch::asm!("cli");
        }
        Ok(Value::UNDEFINED)
    });
    vm.host_function(process, "overflowStack", |_, _, _| {
        #[cfg(all(target_arch = "x86_64", not(test)))]
        return Ok(Value::number(eat_stack(0) as f64));
        #[cfg(not(all(target_arch = "x86_64", not(test))))]
        Err(RuntimeError::Type("this machine has no stack guard"))
    });
}

/// Recurses until the stack is gone, which the guard page turns into the end
/// of the process. Used to check that the guard works.
#[cfg(all(target_arch = "x86_64", not(test)))]
#[inline(never)]
#[allow(unconditional_recursion)]
fn eat_stack(depth: usize) -> usize {
    let mut block = [0u8; 1024];
    // SAFETY: writing the first byte of a local array.
    unsafe { core::ptr::write_volatile(block.as_mut_ptr(), depth as u8) };
    let below = eat_stack(depth + 1);
    // SAFETY: reading it back keeps the array alive across the call.
    below + unsafe { core::ptr::read_volatile(block.as_ptr()) } as usize
}

/// Puts a message in the mailbox of a process.
pub fn send(from: u32, to: u32, text: String) -> Result<(), &'static str> {
    let _guard = Guard::new();
    let Some(target) = slot(to) else {
        return Err("no such process");
    };
    if target.ended.is_some() {
        return Err("the process has ended");
    }
    if target.mail.len() >= MAX_MAIL {
        return Err("the mailbox is full");
    }
    target.mail.push_back((from, text));
    Ok(())
}

/// Ends a process. Returns false when there is no such process or it already ended.
pub fn kill(pid: u32) -> bool {
    let Some(s) = slot(pid) else {
        return false;
    };
    if s.ended.is_some() || (s.process.is_none() && s.thread.is_none()) {
        // Gone already, or running right now in an inline turn.
        return false;
    }
    end(pid, State::Exited, Some("killed".to_string()));
    true
}

fn end(pid: u32, state: State, error: Option<String>) {
    if let Some(s) = slot(pid) {
        s.process = None;
        s.thread = None;
        s.mail.clear();
        s.wake_at = None;
        s.paused = false;
        s.heap_bytes = 0;
        s.ended = Some((state, error));
    }
}

/// Runs one turn of a process for at most `ms` milliseconds.
pub fn run(pid: u32, ms: u64) -> Option<Report> {
    let s = slot(pid)?;
    if let Some((state, error)) = &s.ended {
        return Some(Report {
            state: *state,
            error: error.clone(),
            wake_in: None,
        });
    }
    if s.process.is_none() && s.thread.is_none() {
        return None;
    }
    Some(turn(pid, ms, None))
}

/// Applies what a turn found out to the table and tells the caller.
fn apply(pid: u32, executed: Executed, used_us: u64, put_back: Option<Box<Process>>) -> Report {
    let Executed {
        mut state,
        mut error,
        wake_in,
        heap_bytes,
        paused,
    } = executed;
    let Some(s) = slot(pid) else {
        return Report {
            state,
            error,
            wake_in,
        };
    };
    s.cpu_us = s.cpu_us.saturating_add(used_us);
    if !matches!(state, State::Exited | State::Crashed)
        && s.cpu_limit_us.is_some_and(|l| s.cpu_us >= l)
    {
        state = State::Crashed;
        error = Some("the cpu limit was reached".to_string());
    }
    if matches!(state, State::Exited | State::Crashed) {
        end(pid, state, error.clone());
        return Report {
            state,
            error,
            wake_in: None,
        };
    }
    s.wake_at = wake_in.map(|w| now() + w);
    s.paused = paused;
    s.heap_bytes = heap_bytes;
    if put_back.is_some() {
        s.process = put_back;
    }
    Report {
        state,
        error,
        wake_in,
    }
}

// Where there are threads

#[cfg(all(target_arch = "x86_64", not(test)))]
fn make_thread(pid: u32) -> Result<Option<Box<Thread>>, String> {
    Thread::new(process_thread, pid as usize)
        .map(Some)
        .ok_or_else(|| "there is no memory for another thread".to_string())
}

/// The body of every process thread, which runs in ring 3. Runs a turn, tells
/// the kernel what it found out, parks, and does it again when the kernel
/// thread calls for it.
#[cfg(all(target_arch = "x86_64", not(test)))]
extern "sysv64" fn process_thread(pid: usize) -> ! {
    use crate::syscall::{self, call};
    let pid = pid as u32;
    loop {
        let process = call(syscall::BEGIN, u64::from(pid), 0, 0) as *mut Process;
        let source = call(syscall::SOURCE, u64::from(pid), 0, 0) as *mut Option<String>;
        // SAFETY: the kernel boxed the option and gave up its ownership.
        let source = *unsafe { Box::from_raw(source) };
        // SAFETY: the process stays in its slot while its thread exists, and
        // only this thread uses it.
        let executed = execute(unsafe { &mut *process }, pid, source.as_deref());
        let executed = Box::into_raw(Box::new(executed));
        call(syscall::REPORT, u64::from(pid), executed as u64, 0);
        crate::thread::park();
    }
}

/// The kernel side of the system calls that processes make.
#[cfg(all(target_arch = "x86_64", not(test)))]
pub(crate) fn syscall(number: u64, a: u64, b: u64, c: u64) -> u64 {
    use crate::syscall as n;
    let pid = a as u32;
    match number {
        n::PRINT => {
            // SAFETY: the caller passes a text of its own, in memory it shares with us.
            let bytes = unsafe { core::slice::from_raw_parts(a as *const u8, b as usize) };
            print_prefixed(&String::from_utf8_lossy(bytes));
            0
        }
        n::SEND => {
            // SAFETY: as above.
            let bytes = unsafe { core::slice::from_raw_parts(b as *const u8, c as usize) };
            match send(current(), pid, String::from_utf8_lossy(bytes).into_owned()) {
                Ok(()) => 0,
                Err("no such process") => 1,
                Err("the process has ended") => 2,
                Err(_) => 3,
            }
        }
        n::MAIL_COUNT => {
            let _guard = Guard::new();
            slot(pid).map_or(0, |s| s.mail.len() as u64)
        }
        n::MAIL_TAKE => match next_mail(pid) {
            Some(mail) => Box::into_raw(Box::new(mail)) as u64,
            None => 0,
        },
        n::EXIT => {
            let _guard = Guard::new();
            match slot(pid) {
                Some(s) if b == 1 => u64::from(core::mem::take(&mut s.exit_requested)),
                Some(s) => {
                    s.exit_requested = true;
                    0
                }
                None => 0,
            }
        }
        n::REPORT => {
            // SAFETY: the process boxed the result and gave up its ownership.
            let executed = *unsafe { Box::from_raw(b as *mut Executed) };
            let _guard = Guard::new();
            if let Some(s) = slot(pid) {
                s.result = Some(executed);
            }
            0
        }
        n::BEGIN => {
            let _guard = Guard::new();
            match slot(pid).and_then(|s| s.process.as_mut()) {
                Some(p) => &mut **p as *mut Process as u64,
                None => 0,
            }
        }
        n::SOURCE => {
            let _guard = Guard::new();
            let source = slot(pid).and_then(|s| s.source.take());
            Box::into_raw(Box::new(source)) as u64
        }
        n::CLOCK => table().environment.map_or(0.0, |e| (e.clock)()).to_bits(),
        _ => u64::MAX,
    }
}

#[cfg(all(target_arch = "x86_64", not(test)))]
fn turn(pid: u32, ms: u64, source: Option<&str>) -> Report {
    let previous = table().current;
    let thread: *const Thread = {
        let Some(s) = slot(pid) else {
            return crashed("no such process");
        };
        s.result = None;
        if let Some(source) = source {
            s.source = Some(source.to_string());
        }
        match s.thread.as_deref() {
            Some(t) => t,
            None => return crashed("the process has no thread"),
        }
    };
    table().current = pid;
    let start = crate::cpu::ticks();
    // SAFETY: the thread stays alive until the process ends, and nothing ends
    // it while it runs.
    let exit = crate::thread::run(unsafe { &*thread }, ms);
    let used_us = (crate::cpu::ticks() - start) * 1000;
    table().current = previous;
    let executed = match slot(pid).and_then(|s| s.result.take()) {
        _ if exit == crate::thread::Exit::Faulted => Executed {
            state: State::Crashed,
            error: Some("the process caused an exception".to_string()),
            wake_in: None,
            heap_bytes: 0,
            paused: false,
        },
        _ if exit == crate::thread::Exit::Overflowed => Executed {
            state: State::Crashed,
            error: Some("the stack of the process overflowed".to_string()),
            wake_in: None,
            heap_bytes: 0,
            paused: false,
        },
        Some(executed) => executed,
        // The slice ended in the middle of the turn.
        None => Executed {
            state: State::Ready,
            error: None,
            wake_in: None,
            heap_bytes: slot(pid).map_or(0, |s| s.heap_bytes),
            paused: true,
        },
    };
    apply(pid, executed, used_us, None)
}

/// Bytes of stack that a process has used, for diagnostics.
#[cfg(all(target_arch = "x86_64", not(test)))]
pub fn stack_used(pid: u32) -> Option<usize> {
    slot(pid)?.thread.as_ref().map(|t| t.stack_used())
}

/// Bytes of stack that a process has used, for diagnostics.
#[cfg(not(all(target_arch = "x86_64", not(test))))]
pub fn stack_used(_pid: u32) -> Option<usize> {
    None
}

// Where there are none

#[cfg(not(all(target_arch = "x86_64", not(test))))]
fn make_thread(_pid: u32) -> Result<Option<Box<Thread>>, String> {
    Ok(None)
}

#[cfg(not(all(target_arch = "x86_64", not(test))))]
fn turn(pid: u32, ms: u64, source: Option<&str>) -> Report {
    let (mut process, previous) = {
        let t = table();
        let Some(p) = t.slots[pid as usize - 1].process.take() else {
            return crashed("the process is running");
        };
        let previous = t.current;
        t.current = pid;
        (p, previous)
    };
    let fuel = ms.saturating_mul(FUEL_PER_MS);
    process.vm.set_fuel(fuel);
    let executed = execute(&mut process, pid, source);
    let used = fuel.saturating_sub(process.vm.fuel());
    process.vm.set_fuel(u64::MAX);
    table().current = previous;
    apply(pid, executed, used * 1000 / FUEL_PER_MS, Some(process))
}

fn crashed(reason: &str) -> Report {
    Report {
        state: State::Crashed,
        error: Some(reason.to_string()),
        wake_in: None,
    }
}

// The work of a turn, the same everywhere

/// Runs what is due in a process and finds out what it needs next.
fn execute(process: &mut Process, pid: u32, source: Option<&str>) -> Executed {
    let outcome = work(process, pid, source);
    let exit = ask::take_exit(pid);
    let heap_bytes = process.vm.memory_stats().total.bytes;
    let mail_waiting = ask::mail_count(pid) > 0;
    let has_handler = has_message_handler(&mut process.vm);
    let has_jobs = process.vm.has_jobs();
    let paused = matches!(outcome, Ok(Step::Paused));
    let (state, error, wake_in) = match outcome {
        Err(Ended::Terminated) if exit => (State::Exited, None, None),
        Err(Ended::Terminated) => (
            State::Crashed,
            Some("a native call ran for too long".to_string()),
            None,
        ),
        Err(Ended::Failed(text)) => (State::Crashed, Some(text), None),
        Ok(Step::Paused) => (State::Ready, None, None),
        Ok(Step::Done(wake)) => {
            let state = if mail_waiting || has_jobs {
                State::Ready
            } else if wake.is_some() {
                State::Waiting
            } else if has_handler {
                State::Idle
            } else {
                State::Exited
            };
            (state, None, wake)
        }
    };
    Executed {
        state,
        error,
        wake_in,
        heap_bytes,
        paused,
    }
}

/// How the work of a turn ended.
enum Step {
    /// Everything that was due is done, with the wait until the next timer.
    Done(Option<f64>),
    /// The slice ran out in the middle of a script.
    Paused,
}

enum Ended {
    Terminated,
    Failed(String),
}

fn failed(e: Error) -> Ended {
    match e {
        Error::Terminated => Ended::Terminated,
        other => Ended::Failed(format!("{other}")),
    }
}

fn has_message_handler(vm: &mut Vm) -> bool {
    let global = vm.global_object();
    let Ok(process) = vm.get_property(global, "process") else {
        return false;
    };
    vm.get_property(process, "onmessage")
        .is_ok_and(|f| f.as_object().is_some())
}

fn next_mail(pid: u32) -> Option<(u32, String)> {
    let _guard = Guard::new();
    slot(pid).and_then(|s| s.mail.pop_front())
}

/// The work of one turn.
fn work(process: &mut Process, pid: u32, source: Option<&str>) -> Result<Step, Ended> {
    let vm = &mut process.vm;
    // A script paused by its last turn goes on first.
    let begun = if vm.is_paused() {
        Some(vm.resume())
    } else {
        source.map(|source| vm.eval(source))
    };
    match begun {
        Some(Err(Error::Paused)) => return Ok(Step::Paused),
        Some(other) => {
            other.map_err(failed)?;
        }
        None => {}
    }
    // Messages that arrive during the turn wait for the next one.
    let count = ask::mail_count(pid);
    for _ in 0..count {
        let Some((from, text)) = ask::mail_take(pid) else {
            break;
        };
        match deliver(vm, from, &text) {
            Err(Error::Paused) => return Ok(Step::Paused),
            other => other.map_err(failed)?,
        }
        vm.run_jobs().map_err(failed)?;
    }
    vm.run_jobs().map_err(failed)?;
    let wake = match vm.run_timers() {
        Err(Error::Paused) => return Ok(Step::Paused),
        other => other.map_err(failed)?,
    };
    for reason in vm.take_unhandled_rejections() {
        ask::say(&format!("unhandled rejection, {reason}\n"));
    }
    Ok(Step::Done(wake))
}

fn deliver(vm: &mut Vm, from: u32, text: &str) -> Result<(), Error> {
    let global = vm.global_object();
    let process = vm.get_property(global, "process")?;
    let handler = vm.get_property(process, "onmessage")?;
    if handler.as_object().is_none() {
        return Ok(());
    }
    let data = vm.host_json_parse(text)?;
    match vm.call_resumable(handler, process, &[Value::number(f64::from(from)), data]) {
        Ok(_) => Ok(()),
        Err(Error::Uncaught(text)) => {
            ask::say(&format!("Uncaught {text}\n"));
            Ok(())
        }
        Err(e) => Err(e),
    }
}

fn now() -> f64 {
    table().environment.map_or(0.0, |e| (e.monotonic)())
}

/// The process list, including the ones that ended.
pub fn list() -> Vec<Info> {
    let now = now();
    let count = table().slots.len();
    (1..=count as u32)
        .filter_map(|pid| {
            let s = slot(pid)?;
            let state = match &s.ended {
                Some((state, _)) => *state,
                None if s.paused || !s.mail.is_empty() => State::Ready,
                None => match s.wake_at {
                    Some(at) if at <= now => State::Ready,
                    Some(_) => State::Waiting,
                    None => State::Idle,
                },
            };
            Some(Info {
                pid,
                name: s.name.clone(),
                state,
                mail: s.mail.len(),
                wake_in: s.wake_at.map(|at| (at - now).max(0.0)),
                heap_bytes: s.heap_bytes,
                cpu: s.cpu_us / 1000,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn print(_: &str) {}
    fn clock() -> f64 {
        0.0
    }
    fn entropy() -> u64 {
        7
    }

    fn setup() {
        // Every test starts from an empty table, they run one after the other.
        let t = table();
        t.slots.clear();
        t.current = 0;
        init(Environment {
            print,
            clock,
            monotonic: clock,
            entropy,
        });
    }

    // The table is global, so the tests are combined into one.
    #[test]
    fn processes_run_talk_and_end() {
        setup();
        // A script that finishes at once exits.
        let a = spawn("once", "1 + 1", DEFAULT_MEMORY, DEFAULT_START_MS, None).unwrap();
        assert_eq!(run(a, 1000).unwrap().state, State::Exited);

        // A process with a handler waits for mail and answers it.
        let echo = spawn(
            "echo",
            "let seen = 0; process.onmessage = (from, m) => { seen++; process.send(from, { n: m.n + 1, seen }); };",
            DEFAULT_MEMORY,
            DEFAULT_START_MS,
            None,
        )
        .unwrap();
        assert_eq!(run(echo, 1000).unwrap().state, State::Idle);
        let listener = spawn(
            "listener",
            "globalThis.got = []; process.onmessage = (from, m) => { got.push(m.n); if (m.n >= 3) process.exit(); else process.send(from, { n: m.n + 1 }); };",
            DEFAULT_MEMORY,
            DEFAULT_START_MS,
            None,
        )
        .unwrap();
        // The listener starts the exchange by hand: a message from it to echo.
        send(listener, echo, "{\"n\":1}".into()).unwrap();
        assert_eq!(
            list().iter().find(|i| i.pid == echo).unwrap().state,
            State::Ready
        );
        run(echo, 100_000).unwrap();
        run(listener, 100_000).unwrap();
        run(echo, 100_000).unwrap();
        let end = run(listener, 100_000).unwrap();
        assert_eq!(end.state, State::Exited, "{:?}", end.error);

        // A runaway loop is ended when its budget is gone.
        // A busy process is paused, not ended, and its limit ends it in the end.
        let spin = spawn("spin", "while (true) {}", DEFAULT_MEMORY, 1, Some(5)).unwrap();
        assert_eq!(
            list().iter().find(|i| i.pid == spin).unwrap().state,
            State::Ready
        );
        let mut turns = 0;
        let end = loop {
            turns += 1;
            let report = run(spin, 1).unwrap();
            if report.state != State::Ready {
                break report;
            }
        };
        assert_eq!(end.state, State::Crashed);
        assert!(end.error.unwrap().contains("cpu limit"));
        assert!(turns >= 3, "{turns}");

        // A long computation finishes over several turns and tells its result.
        let worker = spawn(
            "worker",
            "let s = 0; for (let i = 0; i < 100000; i++) s += i; globalThis.total = s; process.onmessage = () => process.send(0, s);",
            DEFAULT_MEMORY,
            1,
            None,
        )
        .unwrap();
        let mut turns = 1;
        while list().iter().find(|i| i.pid == worker).unwrap().state == State::Ready {
            run(worker, 1).unwrap();
            turns += 1;
        }
        assert!(turns >= 3, "{turns}");
        assert_eq!(
            list().iter().find(|i| i.pid == worker).unwrap().state,
            State::Idle
        );
        send(0, worker, "1".into()).unwrap();
        run(worker, 100).unwrap();
        assert!(list().iter().find(|i| i.pid == worker).unwrap().cpu >= 4);

        // A timer makes a process wait, and a message to a dead process fails.
        let timer = spawn(
            "timer",
            "setTimeout(() => {}, 50); process.onmessage = () => {};",
            DEFAULT_MEMORY,
            DEFAULT_START_MS,
            None,
        )
        .unwrap();
        let info = list().into_iter().find(|i| i.pid == timer).unwrap();
        assert_eq!(info.state, State::Waiting);
        assert!(kill(timer));
        assert!(send(0, timer, "1".into()).is_err());
        assert!(!kill(timer));
        assert!(send(0, 999, "1".into()).is_err());

        // Memory is limited per process.
        let hungry = spawn(
            "hungry",
            "const a = []; while (true) { a.push(new Array(1000).fill('x'.repeat(100))); }",
            1 << 20,
            2_000,
            None,
        );
        assert!(hungry.is_err());

        // Syntax errors are reported.
        assert!(spawn("bad", "let = ;", DEFAULT_MEMORY, 1000, None).is_err());
    }
}
