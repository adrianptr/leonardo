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
use core::sync::atomic::{AtomicBool, Ordering};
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
    /// The heap limit the spawner asked for.
    #[cfg_attr(not(all(target_arch = "x86_64", not(test))), allow(dead_code))]
    memory: usize,
}

struct Table {
    slots: Vec<Slot>,
    /// Messages that processes sent to the kernel, process 0, the sender and the text.
    kernel_mail: VecDeque<(u32, String)>,
    /// Script that runs in every new process before its own source.
    prelude: String,
    environment: Option<Environment>,
    /// The process whose code is running, 0 for the kernel itself. Where there
    /// are threads each processor knows its own, see `current`.
    #[cfg_attr(all(target_arch = "x86_64", not(test)), allow(dead_code))]
    current: u32,
}

struct Global(UnsafeCell<Table>);

// SAFETY: the kernel runs on one core, and a process thread only touches the
// table inside a preemption guard, so the kernel thread never sees it half changed.
unsafe impl Sync for Global {}

static TABLE: Global = Global(UnsafeCell::new(Table {
    slots: Vec::new(),
    kernel_mail: VecDeque::new(),
    prelude: String::new(),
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
    #[cfg(all(target_arch = "x86_64", not(test)))]
    return crate::percpu::core()
        .pid
        .load(core::sync::atomic::Ordering::Relaxed);
    #[cfg(not(all(target_arch = "x86_64", not(test))))]
    table().current
}

fn print_prefixed(text: &str) {
    let _guard = Guard::new();
    let table = table();
    let Some(environment) = table.environment else {
        return;
    };
    let pid = current();
    let name = slot(pid).map(|s| s.name.clone()).unwrap_or_default();
    for line in text.split_inclusive('\n') {
        (environment.print)(&format!("[{pid} {name}] {line}"));
    }
}

/// Makes the machine of a process. On the real machine this runs in ring 3,
/// inside the memory of the process, so the machine never exists anywhere else.
fn create(pid: u32, name: &str, memory: usize) -> Box<Process> {
    let mut vm = Box::new(Vm::new());
    vm.set_output(ask::say);
    vm.set_clock(ask::clock);
    vm.set_monotonic(ask::monotonic);
    vm.seed_random(ask::entropy());
    vm.set_memory_limit(Some(memory));
    vm.set_preemptible(true);
    vm.set_script_name(name);
    install_process_object(&mut vm, pid, name);
    Box::new(Process { vm })
}

// What process code asks of the kernel. On the machine itself a process runs
// in ring 3 and every one of these is a system call. Where there are no
// threads (the host tests) they call the kernel directly.

#[cfg(all(target_arch = "x86_64", not(test)))]
mod ask {
    use crate::syscall::{self, call};
    use alloc::string::String;
    use alloc::vec;

    pub fn say(text: &str) {
        call(syscall::PRINT, text.as_ptr() as u64, text.len() as u64, 0);
    }

    pub fn clock() -> f64 {
        f64::from_bits(call(syscall::CLOCK, 0, 0, 0))
    }

    pub fn monotonic() -> f64 {
        f64::from_bits(call(syscall::MONOTONIC, 0, 0, 0))
    }

    pub fn entropy() -> u64 {
        crate::host::entropy()
    }

    /// The number of this process, which the kernel left in its memory.
    pub fn current() -> u32 {
        // SAFETY: the kernel wrote the number to this page before the process started.
        unsafe { (crate::paging::PID_ADDRESS as *const u64).read_volatile() as u32 }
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
            4 => Err("the message is too long"),
            _ => Err("the mailbox is full"),
        }
    }

    pub fn request_exit(_pid: u32) {
        call(syscall::EXIT, 0, 0, 0);
    }

    pub fn take_exit(_pid: u32) -> bool {
        call(syscall::EXIT, 1, 0, 0) != 0
    }

    pub fn mail_count(_pid: u32) -> usize {
        call(syscall::MAIL_COUNT, 0, 0, 0) as usize
    }

    pub fn mail_take(_pid: u32) -> Option<(u32, String)> {
        let peek = call(syscall::MAIL_PEEK, 0, 0, 0);
        if peek == u64::MAX {
            return None;
        }
        let (from, length) = ((peek >> 32) as u32, (peek & 0xFFFF_FFFF) as usize);
        let mut buffer = vec![0u8; length];
        call(
            syscall::MAIL_TAKE,
            buffer.as_mut_ptr() as u64,
            length as u64,
            0,
        );
        Some((from, String::from_utf8_lossy(&buffer).into_owned()))
    }

    pub fn take_source(_pid: u32) -> Option<String> {
        let length = call(syscall::SOURCE_LENGTH, 0, 0, 0);
        if length == 0 {
            return None;
        }
        let mut buffer = vec![0u8; length as usize - 1];
        call(
            syscall::SOURCE_TAKE,
            buffer.as_mut_ptr() as u64,
            buffer.len() as u64,
            0,
        );
        Some(String::from_utf8_lossy(&buffer).into_owned())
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

    pub fn monotonic() -> f64 {
        now()
    }

    pub fn entropy() -> u64 {
        table().environment.map_or(0, |e| (e.entropy)())
    }

    pub fn current() -> u32 {
        super::current()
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
    table().environment.ok_or("processes are not set up")?;
    let pid = table().slots.len() as u32 + 1;
    let thread = make_thread(pid, memory)?;
    let process = first_process(pid, name, memory);
    table().slots.push(Slot {
        process,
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
        memory,
    });
    let full = if table().prelude.is_empty() {
        source.to_string()
    } else {
        format!("{}{SOURCE_MARK}{source}", table().prelude)
    };
    let report = turn(pid, start_ms, Some(&full));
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
        ask::request_exit(ask::current());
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
    vm.host_function(process, "peekKernel", |_, _, _| {
        // SAFETY: none, this is meant to fault when ring 3 reads kernel data.
        let byte = unsafe { core::ptr::read_volatile(core::ptr::addr_of!(TABLE) as *const u8) };
        Ok(Value::number(f64::from(byte)))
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

/// Set while messages for the kernel wait to be taken.
static KERNEL_MAIL_PENDING: AtomicBool = AtomicBool::new(false);

/// The longest message, in bytes.
const MAX_MESSAGE: usize = 8 << 20;

/// Marks where the prelude ends and the source of the process begins.
const SOURCE_MARK: &str = "\n//@@leonardo-source@@\n";

/// Sets the script that runs in every new process before its own source.
pub fn set_prelude(text: &str) {
    let _guard = Guard::new();
    table().prelude = text.to_string();
}

/// True when processes sent messages that the kernel did not take yet.
pub fn kernel_mail_pending() -> bool {
    KERNEL_MAIL_PENDING.load(Ordering::Acquire)
}

/// Takes the messages that processes sent to the kernel, oldest first.
pub fn take_kernel_mail() -> Vec<(u32, String)> {
    let _guard = Guard::new();
    KERNEL_MAIL_PENDING.store(false, Ordering::Release);
    table().kernel_mail.drain(..).collect()
}

/// Puts a message in the mailbox of a process, or in the one of the kernel when `to` is 0.
pub fn send(from: u32, to: u32, text: String) -> Result<(), &'static str> {
    if text.len() > MAX_MESSAGE {
        return Err("the message is too long");
    }
    let _guard = Guard::new();
    if to == 0 {
        if from == 0 {
            return Err("the kernel cannot send to itself");
        }
        if table().kernel_mail.len() >= MAX_MAIL {
            return Err("the mailbox is full");
        }
        table().kernel_mail.push_back((from, text));
        KERNEL_MAIL_PENDING.store(true, Ordering::Release);
        return Ok(());
    }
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
fn make_thread(pid: u32, memory: usize) -> Result<Option<Box<Thread>>, String> {
    // Besides the objects of the script, the heap holds the compiled code and
    // the bookkeeping of the allocator, so the limit leaves room for them.
    let heap_limit = memory.saturating_mul(2).saturating_add(8 * 1024 * 1024);
    Thread::new(process_thread, pid as usize, heap_limit)
        .map(Some)
        .ok_or_else(|| "there is no memory for another thread".to_string())
}

/// The machine of a process is made by its own thread.
#[cfg(all(target_arch = "x86_64", not(test)))]
fn first_process(_pid: u32, _name: &str, _memory: usize) -> Option<Box<Process>> {
    None
}

/// What a process tells the kernel at the end of a turn, as plain numbers so
/// the kernel can copy it out of the memory of the process.
#[cfg(all(target_arch = "x86_64", not(test)))]
#[repr(C)]
pub(crate) struct Wire {
    state: u64,
    paused: u64,
    has_wake: u64,
    wake: f64,
    heap_bytes: u64,
    error: u64,
    error_length: u64,
}

/// What the kernel tells a new process about itself.
#[cfg(all(target_arch = "x86_64", not(test)))]
#[repr(C)]
pub(crate) struct Start {
    memory: u64,
    name_length: u64,
    name: [u8; 64],
}

#[cfg(all(target_arch = "x86_64", not(test)))]
const STATES: [State; 5] = [
    State::Ready,
    State::Waiting,
    State::Idle,
    State::Exited,
    State::Crashed,
];

/// The body of every process thread, which runs in ring 3. It makes the
/// machine of the process, then runs a turn, tells the kernel what it found
/// out, parks, and does it again when the kernel thread calls for it.
#[cfg(all(target_arch = "x86_64", not(test)))]
extern "sysv64" fn process_thread(pid: usize) -> ! {
    use crate::syscall::{self, call};
    let pid = pid as u32;
    let mut start = Start {
        memory: 0,
        name_length: 0,
        name: [0; 64],
    };
    call(syscall::INFO, &mut start as *mut Start as u64, 0, 0);
    let name = String::from_utf8_lossy(&start.name[..start.name_length as usize]).into_owned();
    let mut process = create(pid, &name, start.memory as usize);
    loop {
        let source = ask::take_source(pid);
        let executed = execute(&mut process, pid, source.as_deref());
        let error = executed.error.unwrap_or_default();
        let wire = Wire {
            state: STATES
                .iter()
                .position(|s| *s == executed.state)
                .unwrap_or(4) as u64,
            paused: u64::from(executed.paused),
            has_wake: u64::from(executed.wake_in.is_some()),
            wake: executed.wake_in.unwrap_or(0.0),
            heap_bytes: executed.heap_bytes as u64,
            error: error.as_ptr() as u64,
            error_length: error.len() as u64,
        };
        call(syscall::REPORT, &wire as *const Wire as u64, 0, 0);
        call(syscall::PARK, 0, 0, 0);
    }
}

/// The text of a range in the memory of the running process, if it owns it.
#[cfg(all(target_arch = "x86_64", not(test)))]
fn user_bytes(address: u64, length: u64) -> Option<&'static mut [u8]> {
    let (address, length) = (address as usize, length as usize);
    let thread = slot(current())?.thread.as_ref()?;
    if !thread.owns(address, length) {
        return None;
    }
    // SAFETY: the range is mapped in the tables that are active now, and the
    // process that owns it cannot run while the kernel serves its call.
    Some(unsafe { core::slice::from_raw_parts_mut(address as *mut u8, length) })
}

/// The kernel side of the system calls that processes make. Every call works
/// on the process that made it, so a process cannot touch another one.
#[cfg(all(target_arch = "x86_64", not(test)))]
pub(crate) fn syscall(number: u64, a: u64, b: u64, c: u64) -> u64 {
    use crate::syscall as n;
    let pid = current();
    match number {
        n::PRINT => match user_bytes(a, b) {
            Some(bytes) => {
                print_prefixed(&String::from_utf8_lossy(bytes));
                0
            }
            None => u64::MAX,
        },
        n::SEND => match user_bytes(b, c) {
            Some(bytes) => match send(pid, a as u32, String::from_utf8_lossy(bytes).into_owned()) {
                Ok(()) => 0,
                Err("no such process") => 1,
                Err("the process has ended") => 2,
                Err("the message is too long") => 4,
                Err(_) => 3,
            },
            None => u64::MAX,
        },
        n::MAIL_COUNT => {
            let _guard = Guard::new();
            slot(pid).map_or(0, |s| s.mail.len() as u64)
        }
        n::MAIL_PEEK => {
            let _guard = Guard::new();
            match slot(pid).and_then(|s| s.mail.front()) {
                Some((from, text)) => u64::from(*from) << 32 | text.len() as u64,
                None => u64::MAX,
            }
        }
        n::MAIL_TAKE => {
            let Some(buffer) = user_bytes(a, b) else {
                return u64::MAX;
            };
            let Some((_, text)) = next_mail(pid) else {
                return u64::MAX;
            };
            let count = text.len().min(buffer.len());
            buffer[..count].copy_from_slice(&text.as_bytes()[..count]);
            0
        }
        n::EXIT => {
            let _guard = Guard::new();
            match slot(pid) {
                Some(s) if a == 1 => u64::from(core::mem::take(&mut s.exit_requested)),
                Some(s) => {
                    s.exit_requested = true;
                    0
                }
                None => 0,
            }
        }
        n::REPORT => {
            let Some(bytes) = user_bytes(a, core::mem::size_of::<Wire>() as u64) else {
                return u64::MAX;
            };
            // SAFETY: the range is as long as a `Wire` and the process wrote one.
            let wire = unsafe { (bytes.as_ptr() as *const Wire).read_unaligned() };
            let error = if wire.error_length == 0 {
                None
            } else {
                user_bytes(wire.error, wire.error_length)
                    .map(|b| String::from_utf8_lossy(b).into_owned())
            };
            let executed = Executed {
                state: STATES
                    .get(wire.state as usize)
                    .copied()
                    .unwrap_or(State::Crashed),
                error,
                wake_in: (wire.has_wake != 0).then_some(wire.wake),
                heap_bytes: wire.heap_bytes as usize,
                paused: wire.paused != 0,
            };
            let _guard = Guard::new();
            if let Some(s) = slot(pid) {
                s.result = Some(executed);
            }
            0
        }
        n::SOURCE_LENGTH => {
            let _guard = Guard::new();
            slot(pid)
                .and_then(|s| s.source.as_ref())
                .map_or(0, |t| t.len() as u64 + 1)
        }
        n::SOURCE_TAKE => {
            let Some(buffer) = user_bytes(a, b) else {
                return u64::MAX;
            };
            let _guard = Guard::new();
            let Some(text) = slot(pid).and_then(|s| s.source.take()) else {
                return u64::MAX;
            };
            let count = text.len().min(buffer.len());
            buffer[..count].copy_from_slice(&text.as_bytes()[..count]);
            0
        }
        n::CLOCK => table().environment.map_or(0.0, |e| (e.clock)()).to_bits(),
        n::MONOTONIC => now().to_bits(),
        n::GROW => {
            let Some(thread) = slot(pid).and_then(|s| s.thread.as_mut()) else {
                return 0;
            };
            thread
                .grow_heap(a as usize)
                .map_or(0, |address| address as u64)
        }
        n::INFO => {
            let Some(bytes) = user_bytes(a, core::mem::size_of::<Start>() as u64) else {
                return u64::MAX;
            };
            let Some(s) = slot(pid) else {
                return u64::MAX;
            };
            let mut start = Start {
                memory: s.memory as u64,
                name_length: 0,
                name: [0; 64],
            };
            let name = s.name.as_bytes();
            let count = name.len().min(start.name.len());
            start.name[..count].copy_from_slice(&name[..count]);
            start.name_length = count as u64;
            // SAFETY: the range is as long as a `Start`.
            unsafe { (bytes.as_mut_ptr() as *mut Start).write_unaligned(start) };
            0
        }
        _ => u64::MAX,
    }
}

/// A turn that is ready to run, or an answer that needs no run.
#[cfg(all(target_arch = "x86_64", not(test)))]
enum Prepared {
    Run(*const Thread),
    Answer(Report),
}

/// Gets the process ready for a turn.
#[cfg(all(target_arch = "x86_64", not(test)))]
fn begin_turn(pid: u32, source: Option<&str>) -> Prepared {
    let Some(s) = slot(pid) else {
        return Prepared::Answer(crashed("no such process"));
    };
    s.result = None;
    if let Some(source) = source {
        s.source = Some(source.to_string());
    }
    match s.thread.as_deref() {
        Some(t) => Prepared::Run(t),
        None => Prepared::Answer(crashed("the process has no thread")),
    }
}

/// Reads what a turn found out and applies it.
#[cfg(all(target_arch = "x86_64", not(test)))]
fn finish_turn(pid: u32, exit: crate::thread::Exit, used_us: u64) -> Report {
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

#[cfg(all(target_arch = "x86_64", not(test)))]
fn turn(pid: u32, ms: u64, source: Option<&str>) -> Report {
    use core::sync::atomic::Ordering;
    let thread = match begin_turn(pid, source) {
        Prepared::Run(thread) => thread,
        Prepared::Answer(report) => return report,
    };
    let state = crate::percpu::core();
    let previous = state.pid.swap(pid, Ordering::Relaxed);
    let start = crate::cpu::ticks();
    // SAFETY: the thread stays alive until the process ends, and nothing ends
    // it while it runs.
    let exit = crate::thread::run(unsafe { &*thread }, ms);
    let used_us = (crate::cpu::ticks() - start) * 1000;
    state.pid.store(previous, Ordering::Relaxed);
    finish_turn(pid, exit, used_us)
}

/// Runs one turn of several processes at the same time, each on a processor
/// of its own, and waits until all of them are done. The first runs on the
/// processor that calls, the others on the processors that were started. When
/// there are more jobs than processors they run in groups. The answers come
/// in the order of the jobs, None for a process that does not exist.
#[cfg(all(target_arch = "x86_64", not(test)))]
pub fn run_all(jobs: &[(u32, u64)]) -> alloc::vec::Vec<Option<Report>> {
    use crate::percpu::{core_at, JOB_DONE, JOB_IDLE, JOB_PENDING};
    use core::sync::atomic::Ordering;
    let mut answers: alloc::vec::Vec<Option<Report>> = alloc::vec::Vec::new();
    let cores = crate::smp::cores();
    for group in jobs.chunks(cores) {
        let mut running: alloc::vec::Vec<(usize, u32, Option<*const Thread>)> =
            alloc::vec::Vec::new();
        let first = answers.len();
        for (i, &(pid, ms)) in group.iter().enumerate() {
            answers.push(None);
            let Some(s) = slot(pid) else {
                continue;
            };
            if let Some((state, error)) = &s.ended {
                answers[first + i] = Some(Report {
                    state: *state,
                    error: error.clone(),
                    wake_in: None,
                });
                continue;
            }
            if s.process.is_none() && s.thread.is_none() {
                continue;
            }
            match begin_turn(pid, None) {
                Prepared::Answer(report) => answers[first + i] = Some(report),
                Prepared::Run(thread) => {
                    if i > 0 {
                        let state = core_at(i);
                        state
                            .job_thread
                            .store(thread as *mut Thread, Ordering::Relaxed);
                        state.job_pid.store(pid, Ordering::Relaxed);
                        state.job_ms.store(ms, Ordering::Relaxed);
                        state.job_state.store(JOB_PENDING, Ordering::Release);
                        crate::smp::wake(i);
                    }
                    running.push((i, pid, Some(thread)));
                }
            }
        }
        // The processor that calls runs its own turn while the others run theirs.
        let mut results: alloc::vec::Vec<(usize, u32, crate::thread::Exit, u64)> =
            alloc::vec::Vec::new();
        for &(i, pid, thread) in &running {
            if i != 0 {
                continue;
            }
            let state = crate::percpu::core();
            state.pid.store(pid, Ordering::Relaxed);
            let start = crate::cpu::ticks();
            // SAFETY: as in `turn`.
            let exit = crate::thread::run(unsafe { &*thread.unwrap() }, group[0].1);
            let used = (crate::cpu::ticks() - start) * 1000;
            state.pid.store(0, Ordering::Relaxed);
            state.turns.fetch_add(1, Ordering::Relaxed);
            results.push((i, pid, exit, used));
        }
        for &(i, pid, _) in &running {
            if i == 0 {
                continue;
            }
            let state = core_at(i);
            while state.job_state.load(Ordering::Acquire) != JOB_DONE {
                core::hint::spin_loop();
            }
            let exit = crate::thread::Exit::from_code(state.job_exit.load(Ordering::Relaxed));
            let used = state.job_ticks.load(Ordering::Relaxed) * 1000;
            state.job_state.store(JOB_IDLE, Ordering::Relaxed);
            results.push((i, pid, exit, used));
        }
        for (i, pid, exit, used) in results {
            answers[first + i] = Some(finish_turn(pid, exit, used));
        }
    }
    answers
}

/// Bytes of stack that a process has used, for diagnostics.
#[cfg(all(target_arch = "x86_64", not(test)))]
pub fn stack_used(pid: u32) -> Option<usize> {
    slot(pid)?.thread.as_ref().map(|t| t.stack_used())
}

/// Where there are no other processors the turns run one after the other.
#[cfg(not(all(target_arch = "x86_64", not(test))))]
pub fn run_all(jobs: &[(u32, u64)]) -> Vec<Option<Report>> {
    jobs.iter().map(|&(pid, ms)| run(pid, ms)).collect()
}

/// Bytes of stack that a process has used, for diagnostics.
#[cfg(not(all(target_arch = "x86_64", not(test))))]
pub fn stack_used(_pid: u32) -> Option<usize> {
    None
}

// Where there are none

#[cfg(not(all(target_arch = "x86_64", not(test))))]
fn make_thread(_pid: u32, _memory: usize) -> Result<Option<Box<Thread>>, String> {
    Ok(None)
}

#[cfg(not(all(target_arch = "x86_64", not(test))))]
fn first_process(pid: u32, name: &str, memory: usize) -> Option<Box<Process>> {
    Some(create(pid, name, memory))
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
        source.map(|source| match source.split_once(SOURCE_MARK) {
            Some((prelude, user)) => vm.eval(prelude).and_then(|_| vm.eval(user)),
            None => vm.eval(source),
        })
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
