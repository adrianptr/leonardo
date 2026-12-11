# Mantis Modules

This page has two parts. The first describes the ES modules that programs are written in, the second the optional engine modules loaded with `Mantis.require`.

## ES modules

A program is a set of modules that import each other. The host gives the engine the source of every module by name, then runs the first one.

```rust
vm.add_module("main.js", "import { add } from './math.js'; console.log(add(1, 2));");
vm.add_module("math.js", "export function add(a, b) { return a + b; }");
vm.run_module("main.js")?;
```

Supported syntax

- `import name from "m"`, `import { a, b as c } from "m"`, `import * as ns from "m"`, `import name, { a } from "m"` and `import "m"`
- `export const`, `let`, `var`, `function`, `async function`, `class`, `export { a, b as c }`, `export default expression`, `export default function name() {}`
- `export { a } from "m"`, `export * from "m"` and `export * as ns from "m"`

Rules

- Names starting with `./` or `../` are relative to the importing module, any other name is used as given.
- The graph of imports is read first and the modules run once, in order, the imported ones before the importers. A cycle is allowed, the module that runs first sees the other one empty until it has run.
- Imported names are live, a module reads them from the exports of the other one each time. Assigning to an imported name is a `SyntaxError`.
- Exports are read only properties of the namespace object, which has no prototype.
- On a preemptible machine `run_module` can return `Error::Paused` in the middle of a module. `resume` finishes that module and runs the ones that wait, and returns the exports of the entry module when all are done.
- `Vm::module_imports(source)` returns the names a module imports, so a host can fetch them before it runs the module.
- Imports must be at the top level.
- A module can use `await` at its top level. Its body then runs as an async function, the modules that import it wait until it is done, and a failure of its top level stops them. `run_module` returns when the first synchronous part ran, the host goes on with `run_jobs` and `run_timers` as for any promise. An error in a module that waits comes out of `run_jobs`.
- `import(name)` gives a promise for the exports of a module, in modules and in plain scripts. Relative names are relative to the module that asks, in scripts only absolute names work. When the module was not added with `add_module` the engine calls the global function `$moduleLoader(name)`, which the host defines. It must give an object of sources by module name, with the module and everything it imports, as a promise or at once. The engine adds the ones it did not have and runs them. Without a loader the promise is rejected with "cannot find module".
- The modules advance between jobs, never in the middle of a script, so `run_jobs` is what finishes an `import()`.
- The engine defines three hidden functions for the modules, `$moduleImport`, `$moduleExport` and `$moduleExportAll`. Programs should not call them.

## Engine modules

Mantis is the script engine. Some features are optional modules, so they cost nothing until a script asks for them.

## Loading

### Mantis.require(name)

Builds the module on first use and returns it. Later calls return the same object. Throws a `TypeError` when the name is not a string and a `RangeError` when the module is unknown or the host forbids it.

### Mantis.modules()

Returns the names of the modules the script may load.

The host can limit the modules with `Vm::allow_modules` and load one itself with `Vm::enable_module`.

## memory

```js
const memory = Mantis.require("memory");
```

Reports and limits the heap of the engine. Sizes are estimates of the engine data.

| Function | Does |
| --- | --- |
| stats() | Returns the heap by kind of cell |
| usage() | Returns `{ used, limit }` in bytes, `limit` is null when there is none |
| getLimit() | Returns the heap limit or null |
| setLimit(bytes) | Sets the limit, 0, null or undefined remove it. Throws a `RangeError` for negative numbers |
| gc() | Collects garbage now. Returns `{ freedCells, freedBytes }` |

`stats()` returns `cells`, `bytes`, `collections` and `limit`, plus one `{ count, bytes }` entry for each of strings, symbols, objects, arrays, functions, collections, promises, generators, boxes and other.

When a script goes over the limit the engine collects garbage and, if it still does not fit, ends the script with an out of memory error.

## debug

```js
const debug = Mantis.require("debug");
```

Loading the module turns on stack traces. Errors then get a `stack` property with lines like `at name (file:line:column)`.

| Function | Does |
| --- | --- |
| stack() | Returns the running calls as `[{ function, file, line, column }]`, innermost first |
| traceErrors(on) | Turns traces on or off, on by default when the module is loaded |
| getStackLimit() | Returns how many frames a trace keeps, 10 by default |
| setStackLimit(n) | Sets it, from 0 to 1000 |

The file name comes from the host, the boot scripts are named `boot.js` and `scheduler.js`, processes use the name given at spawn.
