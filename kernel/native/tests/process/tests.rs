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
