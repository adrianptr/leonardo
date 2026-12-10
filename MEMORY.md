# MEMORY.md

Choices and conventions of the project. Update this file whenever a new decision is taken.

## Conventions

- Project name: Leonardo
- Branch: main only. No GitHub Actions, no pull requests.
- License: GPL 3.0
- Language: code, naming, comments and .md files in English. Conversations in the user's language.
- Version: 0.0.0 until the roadmap is complete, then 1.0.0-beta.
- Dependencies: none in the solution. Development-only dependencies are allowed. Ask the user before adding any runtime dependency.
- Do not reference other solutions named as inspiration. Do not store personal information in the repo.
- At every phase and sub-phase: stop, show a screenshot of the result, then ask whether to commit only or commit and push.
- Long tasks: ask the user whether to report status every 5 or 15 minutes.
- Motto: Beyond Imagination. The project is experimental research, aiming at something relatively impossible.
- Documentation: all docs go in the docs folder. README keeps build instructions and everything other developers need, and ends with the copyright of Adriano Patrizio.
- Logo: assets/logo, black and white versions with transparent background, symbol only and full logo with wordmark. The full logo is the official one shown centered in the README.
- Native layer: Rust (no_std) plus assembly. Engine written from scratch, no external engines. Boot UEFI first, MBR for backward compatibility later. Layout in docs/architecture.md.
- Mantis (the JavaScript engine, crate and folder mantis): bytecode compiler and VM, performance critical, multipurpose (kernel, apps, later a standalone CLI runtime for Windows, macOS and Linux). Core is no_std with a host interface. JS support is a growing ES2015+ subset.
- Isolation: one realm per process, message passing.
- Build orchestration: cargo xtask, no external dependencies.
- Graphics rules: spacing in multiples of 4, limited palette, no glow, minimal gradients, no emoji, at most two font weights, no uppercase text, keyboard-reproducible characters only, avoid colons in content, friendly and professional tone.

## Decisions

- 2026-12-10 Project initialized. AGENTS.md translated into English.
- 2026-12-10 Logo, motto, README and docs folder added.
- 2026-12-10 Chose engine from scratch, Rust plus assembly, UEFI first then MBR.
- 2026-12-10 Pull requests are not considered at this stage.
- 2026-12-10 Chose bytecode VM, multipurpose engine core, ES2015+ subset, realm per process, cargo xtask.
- 2026-12-10 Cargo workspace, xtask and a minimal UEFI boot app are working in QEMU (rust nightly pinned in rust-toolchain.toml).
- 2026-12-10 Engine crate created (no_std plus alloc). Lexer done. Host tests run with cargo xtask test.
- 2026-12-10 Parser and AST done (recursive descent, depth limit 200 for kernel stack safety). Known gaps listed in ROADMAP.
- 2026-12-10 VM is register based. Values use 64 bit NaN boxing with 32 bit heap handles. GC will be mark and sweep.
- 2026-12-10 Heap done. Strings are UTF-16, property keys are interned handles, GC roots are passed explicitly by the caller (the VM), interned strings are weak. Hidden classes and generational GC are possible later optimizations.
- 2026-12-10 First compiler and VM slice done. Top level variables are registers for now (no global object yet). Register 0 is the script completion value. f64 math helpers (trunc, pow) are hand written because core has no libm.
- 2026-12-10 Functions and closures done. Captured variables live in heap boxes (decided by name analysis, conservative), others stay in registers. Calls use an explicit frame stack (max 10000 frames) so recursion never uses the native stack. In a function register 0 is this, parameters follow. Arrow functions fix this at creation.
- 2026-12-10 The JavaScript engine is named Mantis. Crate renamed from leonardo-engine to mantis and folder engine renamed to mantis.
- 2026-12-10 Objects, arrays, members, new, globals done. Property names are interned strings (Constant::Name), array elements live in a Vec inside the array object, native functions are plain Rust fn pointers (vm, this, args). Optional chains short circuit through a per chain jump list. In a function register 0 is this and must never be used as scratch.
- 2026-12-10 Resilience rule for Mantis: script errors must never stop the engine (it lives in the kernel). Errors are catchable exceptions, uncaught ones are returned to the host, no panics on script input, an instruction budget (fuel) can end runaway scripts uncatchably.
- 2026-12-10 Graphics decision: the interface is treated as one large browser. An HTML parser and a CSS parser are required as soon as the graphical part starts.
- 2026-12-10 Exceptions done. Handlers are a static range table per function (no runtime cost on the happy path). Machine errors are converted to Error objects so scripts can catch them. Vm::eval never leaves the machine in a bad state. Fuel is spent on backward jumps and calls, and Terminated bypasses all handlers.
- 2026-12-10 Performance rule for Mantis: it must be optimal in both resource use (memory, code size, no waste on the kernel side) and execution speed. Every change to the engine is measured with the benchmarks (cargo test --release -p mantis benchmark -- --ignored --nocapture) and memory costs of heap cells are kept small.
- 2026-12-10 Heap cells reduced from about 120 to 80 bytes (function data and object index are boxed); a test guards the size. Benchmarks on a loaded machine (load 7) gave fib(30) 700 ms and loop 10M 0.7 s, so they must be repeated on a quiet machine before further tuning.
- 2026-12-10 Speed pass 1: immediate operand ops (AddImm, Incr) for `x + k`, `x - k`, `++` and `--`, discarded updates compile to one instruction, and a comparison followed by a branch is decided in a single dispatch. Measured on a loaded machine (load 8): empty loop 10M 0.70 s to 0.27 s, loop with sum 1.44 s to 0.40 s, fib(30) 0.70 s to 0.35 s. Next ideas: hoist loop-invariant constants, skip completion moves in loops, verify chunks at load to drop bounds checks, inline caches.
- 2026-12-10 Classes done in Mantis. Design: the compiler desugars classes; methods get a home object (FunctionData.home) used by super lookups, class constructors are flagged and refuse plain calls, a super call runs the parent constructor on the already allocated this (SuperCall), a native parent such as Error has its own properties adopted by this (AdoptProps). Spread in calls goes through apply, or SuperCall with an argument array. Known gaps are listed in ROADMAP.md.
- 2026-12-10 Mantis got switch, template literals, destructuring and for-in/for-of. Iteration uses three registers (source, position, item) and the ops IterStart, IterNext, IterStep; only arrays and strings are iterable until symbols and generators exist. Variables declared by a pattern keep their registers until the scope ends (bind_pattern does not release them).
- 2026-12-10 Generators in Mantis: the generator function runs GeneratorStart which copies its frame registers into a generator object and returns it; next, return and throw push the saved registers back as a frame and run it re-entrantly until Yield saves them again. Symbols exist (Symbol(), Symbol.iterator) and the iterator protocol is used by for-of, spread and destructuring. The arguments object is a real array.
- 2026-12-10 Promises and async in Mantis: native promise objects, a job queue inside the Vm that the host drains with Vm::run_jobs (in the kernel the scheduler will call it), natives that carry data (NativeFunction.data, read with Vm::native_data) for resolving functions, and async functions built on the generator machinery (AsyncStart runs the body to the first await, each await is a Yield and continues from a promise reaction). Values that natives keep across script calls are rooted in Vm.pinned and truncated afterwards.
- 2026-12-10 Standard library started in Mantis as child modules of vm.rs (numbers, strings, arrays, objects, json), each with an install function. Math is hand written in math.rs (no libm), Number.prototype.toFixed uses exact decimal expansion, sort is a stable merge sort, frozen arrays are supported through a flag on the object, JSON has depth limits and cycle detection. Array keys, values and entries return arrays for now, and String split and replace accept only string patterns until RegExp exists.
- 2026-12-10 Map, Set, WeakMap and WeakSet in Mantis share one object kind (Collection): insertion ordered entries with holes plus a BTreeMap index keyed by a SameValueZero key. Holes are squeezed out only when a new key is added to a mostly empty collection, which ends iterators that are still open (acceptable, deleting while iterating is safe). Weak collections are handled by the collector as ephemerons: values stay alive only while their key does, and dead keys are removed after marking. Iterators are native objects whose shared prototype is carried by the natives that create them.
- 2026-12-10 Date in Mantis: a time value in an ObjectKind::Date, calendar math hand written (no time zones yet, local time is UTC), the current time comes from the host through Vm::set_clock (default clock is 0). Locale methods use a plain numeric format until the OS has locales. Objects now convert to primitives with valueOf and toString in the right order (Date prefers text for + and number for - and comparisons). The realm strings next, done, value and valueOf are now GC roots.
- 2026-12-10 RegExp in Mantis: own backtracking engine in regex.rs (parse to a tree, compile to instructions, explicit backtrack stack, step and stack budgets so a catastrophic pattern ends with a RangeError instead of stopping the engine). Supports classes, groups, named groups, back references, lazy and counted quantifiers, lookahead and lookbehind, flags dgimsuy and a few property escapes. The lexer decides between a regular expression and a division from the previous token. Literals compile to NewRegExp and compiled patterns are cached in the Vm. String match, matchAll, search, replace, replaceAll and split accept regular expressions. matchAll returns an array for now, not an iterator.
- 2026-12-10 Library gaps closed in Mantis: arrays and strings have real iterator objects (ListIter, shared prototype in the realm together with the Map and Set iterators), String and Array have Symbol.iterator, matchAll returns an iterator, new Number, String and Boolean make wrapper objects (ObjectKind::Wrapper, methods unwrap the receiver), symbols have a prototype with description and toString plus Symbol.for and Symbol.keyFor (registry kept alive for the life of the machine), Promise.any rejects with an AggregateError style error carrying errors.
