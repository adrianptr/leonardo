//! Processes: isolated Mantis machines that the JavaScript scheduler runs.
//!
//! This is the mechanism only. A process is a machine with its own heap, its
//! own timers and a mailbox, and it never sees the hardware. The policy, who
//! runs next and for how long, belongs to the scheduler written in
//! JavaScript, which calls `run` with an instruction budget for every turn.
//!
//! A turn delivers the waiting messages to `process.onmessage`, runs the
//! promise jobs and the timers that are due. A process that spends its slice
//! is paused in the middle of its script and goes on at its next turn, so a
//! busy process cannot hold the machine. A total instruction limit, set by the
//! spawner, ends a process that never stops.
//!
//! Messages are copied as JSON text, so processes share nothing.

use alloc::boxed::Box;
use alloc::collections::VecDeque;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::cell::UnsafeCell;
use mantis::value::Value;
use mantis::vm::{Error, RuntimeError, Vm};

/// The most messages waiting for one process.
const MAX_MAIL: usize = 1024;
/// Heap limit of a new process unless the spawner says otherwise, 16 MiB.
pub const DEFAULT_MEMORY: usize = 16 << 20;
/// Instruction budget for the first run of a script unless the spawner says otherwise.
/// A script that needs more is paused and goes on at the next turn.
pub const DEFAULT_START_FUEL: u64 = 20_000;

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
    /// Has work to do now: messages, promise jobs or a timer that is due.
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
    pub cpu: u64,
}

struct Slot {
    process: Option<Box<Process>>,
    /// Set while the process is dead, with the way it ended.
    ended: Option<(State, Option<String>)>,
    mail: VecDeque<(u32, String)>,
    /// When the next timer is due, on the monotonic clock.
    wake_at: Option<f64>,
    /// The script was paused in the middle and has work left.
    paused: bool,
    /// Instructions the process has used so far.
    cpu: u64,
    /// The process is ended when it has used this many.
    cpu_limit: Option<u64>,
    heap_bytes: usize,
    name: String,
}

struct Table {
    slots: Vec<Slot>,
    environment: Option<Environment>,
    /// The process whose code is running, 0 for the kernel itself.
    current: u32,
    exit_requested: bool,
}

struct Global(UnsafeCell<Table>);

// SAFETY: the kernel runs on one core and interrupt handlers never touch processes.
unsafe impl Sync for Global {}

static TABLE: Global = Global(UnsafeCell::new(Table {
    slots: Vec::new(),
    environment: None,
    current: 0,
    exit_requested: false,
}));

fn table() -> &'static mut Table {
    // SAFETY: single threaded access, and no reference outlives a call.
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

/// Starts a process from source text. The script runs at once, up to `fuel`
/// instructions, and goes on at the next turn when it is not finished.
/// Returns the process number.
pub fn spawn(
    name: &str,
    source: &str,
    memory: usize,
    fuel: u64,
    cpu_limit: Option<u64>,
) -> Result<u32, String> {
    let environment = table().environment.ok_or("processes are not set up")?;
    let mut vm = Box::new(Vm::new());
    vm.set_output(print_prefixed);
    vm.set_clock(environment.clock);
    vm.set_monotonic(environment.monotonic);
    vm.seed_random((environment.entropy)());
    vm.set_memory_limit(Some(memory));
    vm.set_preemptible(true);
    vm.set_script_name(name);
    let pid = table().slots.len() as u32 + 1;
    install_process_object(&mut vm, pid, name);
    table().slots.push(Slot {
        process: Some(Box::new(Process { vm })),
        ended: None,
        mail: VecDeque::new(),
        wake_at: None,
        paused: false,
        cpu: 0,
        cpu_limit,
        heap_bytes: 0,
        name: name.to_string(),
    });
    let report = turn(pid, fuel, Some(source));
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
        send(current(), to as u32, text).map_err(RuntimeError::Range)?;
        Ok(Value::UNDEFINED)
    });
    vm.host_function(process, "exit", |_, _, _| {
        table().exit_requested = true;
        Err(RuntimeError::Terminated)
    });
}

/// Puts a message in the mailbox of a process.
pub fn send(from: u32, to: u32, text: String) -> Result<(), &'static str> {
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
    if s.ended.is_some() {
        return false;
    }
    if s.process.is_none() {
        // It is running right now, so it cannot be dropped from here.
        return false;
    }
    end(pid, State::Exited, Some("killed".to_string()));
    true
}

fn end(pid: u32, state: State, error: Option<String>) {
    if let Some(s) = slot(pid) {
        s.process = None;
        s.mail.clear();
        s.wake_at = None;
        s.paused = false;
        s.heap_bytes = 0;
        s.ended = Some((state, error));
    }
}

/// Runs one turn of a process with an instruction budget.
pub fn run(pid: u32, fuel: u64) -> Option<Report> {
    let s = slot(pid)?;
    if let Some((state, error)) = &s.ended {
        return Some(Report {
            state: *state,
            error: error.clone(),
            wake_in: None,
        });
    }
    s.process.as_ref()?;
    Some(turn(pid, fuel, None))
}

fn turn(pid: u32, fuel: u64, source: Option<&str>) -> Report {
    let (mut process, previous) = {
        let t = table();
        let s = &mut t.slots[pid as usize - 1];
        let Some(p) = s.process.take() else {
            return Report {
                state: State::Crashed,
                error: Some("the process is running".into()),
                wake_in: None,
            };
        };
        let previous = t.current;
        t.current = pid;
        t.exit_requested = false;
        (p, previous)
    };
    process.vm.set_fuel(fuel);
    let outcome = work(&mut process, pid, source);
    let used = fuel.saturating_sub(process.vm.fuel());
    process.vm.set_fuel(u64::MAX);
    let (cpu, cpu_limit) = slot(pid).map_or((0, None), |s| {
        s.cpu = s.cpu.saturating_add(used);
        (s.cpu, s.cpu_limit)
    });
    table().current = previous;
    let exit = core::mem::take(&mut table().exit_requested);
    let heap_bytes = process.vm.memory_stats().total.bytes;
    let mail_waiting = slot(pid).is_some_and(|s| !s.mail.is_empty());
    let has_handler = has_message_handler(&mut process.vm);
    let has_jobs = process.vm.has_jobs();
    let paused = matches!(outcome, Ok(Step::Paused));
    let state = match &outcome {
        Err(Ended::Terminated) if exit => State::Exited,
        Err(Ended::Terminated) => State::Crashed,
        Err(Ended::Failed(_)) => State::Crashed,
        Ok(_) if cpu_limit.is_some_and(|l| cpu >= l) => State::Crashed,
        Ok(Step::Paused) => State::Ready,
        Ok(Step::Done(wake)) => {
            if mail_waiting || has_jobs {
                State::Ready
            } else if wake.is_some() {
                State::Waiting
            } else if has_handler {
                State::Idle
            } else {
                State::Exited
            }
        }
    };
    let (error, wake_in) = match outcome {
        Err(Ended::Terminated) if exit => (None, None),
        Err(Ended::Terminated) => (Some("the instruction budget ran out".to_string()), None),
        Err(Ended::Failed(text)) => (Some(text), None),
        Ok(_) if cpu_limit.is_some_and(|l| cpu >= l) => {
            (Some("the cpu limit was reached".to_string()), None)
        }
        Ok(Step::Paused) => (None, None),
        Ok(Step::Done(wake)) => (None, wake),
    };
    if matches!(state, State::Exited | State::Crashed) {
        let s = &mut table().slots[pid as usize - 1];
        s.process = None;
        s.mail.clear();
        s.ended = Some((state, error.clone()));
    } else {
        let s = &mut table().slots[pid as usize - 1];
        s.wake_at = wake_in.map(|w| now() + w);
        s.paused = paused;
        s.heap_bytes = heap_bytes;
        s.process = Some(process);
    }
    Report {
        state,
        error,
        wake_in,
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
    let count = slot(pid).map_or(0, |s| s.mail.len());
    for _ in 0..count {
        let Some((from, text)) = slot(pid).and_then(|s| s.mail.pop_front()) else {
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
        print_prefixed(&format!("unhandled rejection, {reason}\n"));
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
            print_prefixed(&format!("Uncaught {text}\n"));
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
                cpu: s.cpu,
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
        let a = spawn("once", "1 + 1", DEFAULT_MEMORY, DEFAULT_START_FUEL, None).unwrap();
        assert_eq!(run(a, 1000).unwrap().state, State::Exited);

        // A process with a handler waits for mail and answers it.
        let echo = spawn(
            "echo",
            "let seen = 0; process.onmessage = (from, m) => { seen++; process.send(from, { n: m.n + 1, seen }); };",
            DEFAULT_MEMORY,
            DEFAULT_START_FUEL,
            None,
        )
        .unwrap();
        assert_eq!(run(echo, 1000).unwrap().state, State::Idle);
        let listener = spawn(
            "listener",
            "globalThis.got = []; process.onmessage = (from, m) => { got.push(m.n); if (m.n >= 3) process.exit(); else process.send(from, { n: m.n + 1 }); };",
            DEFAULT_MEMORY,
            DEFAULT_START_FUEL,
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
        let spin = spawn(
            "spin",
            "while (true) {}",
            DEFAULT_MEMORY,
            10_000,
            Some(50_000),
        )
        .unwrap();
        assert_eq!(
            list().iter().find(|i| i.pid == spin).unwrap().state,
            State::Ready
        );
        let mut turns = 0;
        let end = loop {
            turns += 1;
            let report = run(spin, 10_000).unwrap();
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
            "let s = 0; for (let i = 0; i < 30000; i++) s += i; globalThis.total = s; process.onmessage = () => process.send(0, s);",
            DEFAULT_MEMORY,
            5_000,
            None,
        )
        .unwrap();
        let mut turns = 1;
        while list().iter().find(|i| i.pid == worker).unwrap().state == State::Ready {
            run(worker, 5_000).unwrap();
            turns += 1;
        }
        assert!(turns >= 3, "{turns}");
        assert_eq!(
            list().iter().find(|i| i.pid == worker).unwrap().state,
            State::Idle
        );
        send(0, worker, "1".into()).unwrap();
        run(worker, 100_000).unwrap();
        assert!(list().iter().find(|i| i.pid == worker).unwrap().cpu > 30_000);

        // A timer makes a process wait, and a message to a dead process fails.
        let timer = spawn(
            "timer",
            "setTimeout(() => {}, 50); process.onmessage = () => {};",
            DEFAULT_MEMORY,
            DEFAULT_START_FUEL,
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
            50_000_000,
            None,
        );
        assert!(hungry.is_err());

        // Syntax errors are reported.
        assert!(spawn("bad", "let = ;", DEFAULT_MEMORY, 1000, None).is_err());
    }
}
