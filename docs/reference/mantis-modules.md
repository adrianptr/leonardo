# Mantis Modules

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
