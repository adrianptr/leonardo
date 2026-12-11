# Mantis Language Support

Mantis runs modern JavaScript. This page lists what is there and what is still missing. The roadmap has the plan, see [ROADMAP.md](../../ROADMAP.md).

## Language

- Variables, functions, arrows, classes with fields, accessors, static blocks and private names
- Destructuring, spread and rest, default values, template strings and tagged templates
- Generators, async functions, async generators, `for await` and top level `await`
- Exceptions with `finally`, labels, optional chaining and nullish operators
- Modules are not supported, scripts are plain scripts. Top level bindings are local to the script and are not global properties

## Globals

| Area | Includes |
| --- | --- |
| Fundamental | Object, Function, Symbol, Error types, Reflect, Proxy |
| Numbers | Number, Math, BigInt |
| Text | String, RegExp with lookaround, JSON |
| Collections | Array, Map, Set, WeakMap, WeakSet, WeakRef, FinalizationRegistry |
| Binary data | ArrayBuffer, typed arrays, DataView |
| Async | Promise with subclassing, timers, queued jobs |
| Other | Date, structuredClone, console |

## Not supported yet

- Intl
- Atomics and SharedArrayBuffer
- BigInt64Array and BigUint64Array
- Proxy traps getPrototypeOf, defineProperty and getOwnPropertyDescriptor
- WeakRef holds its target strongly and FinalizationRegistry never calls back
