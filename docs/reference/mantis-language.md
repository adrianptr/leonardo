# Mantis Language Support

Mantis runs modern JavaScript. This page lists what is there and what is still missing. The roadmap has the plan, see [ROADMAP.md](../../ROADMAP.md).

## Language

- Variables, functions, arrows, classes with fields, accessors, static blocks and private names
- Destructuring, spread and rest, default values, template strings and tagged templates
- Generators, async functions, async generators, `for await` and top level `await`
- Exceptions with `finally`, labels, optional chaining and nullish operators
- ES modules with `import` and `export`, run by the host through `Vm::add_module` and `Vm::run_module`, see [mantis-modules.md](mantis-modules.md). Plain scripts have no imports and their top level bindings are local to the script, not global properties

## Globals

| Area | Includes |
| --- | --- |
| Fundamental | Object, Function, Symbol, Error types, Reflect, Proxy with all the common traps |
| Numbers | Number, Math, BigInt |
| Text | String, RegExp with lookaround, JSON |
| Collections | Array, Map, Set, WeakMap, WeakSet, WeakRef, FinalizationRegistry |
| Binary data | ArrayBuffer, typed arrays including BigInt64Array and BigUint64Array, DataView, Uint8Array.prototype.toBase64 and Uint8Array.fromBase64 |
| Async | Promise with subclassing, timers, queued jobs |
| Other | Date, structuredClone, console |

## Not supported yet

- Intl
- Atomics and SharedArrayBuffer
- WeakRef holds its target strongly and FinalizationRegistry never calls back
