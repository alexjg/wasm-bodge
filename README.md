# wasm-bodge

[![CI](https://github.com/alexjg/wasm-bodge/actions/workflows/ci.yml/badge.svg)](https://github.com/alexjg/wasm-bodge/actions/workflows/ci.yml)
[![Crates.io](https://img.shields.io/crates/v/wasm-bodge.svg)](https://crates.io/crates/wasm-bodge)
[![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg)](https://opensource.org/licenses/MIT)

A CLI tool for taking wasm-bindgen based Wasm libraries and building an NPM package that works everywhere (well, lots of places).

> **Note:** The problem this tool is solving is tricky, and the things we do to solve it are complicated and somewhat fragile. It's best to have a full understanding of what exactly is being done in order to be able to debug things effectively. Please read the full README.

## TL;DR

**What it does:** Takes a Rust crate using `wasm-bindgen` and produces a universal NPM package.

Basically you do this inside your rust crate:

```bash
wasm-bodge build
```

And now you have a ready to publish NPM package.

**Supported environments:**
- Node.js (ESM and CommonJS)
- Browsers (with bundlers like Webpack, Vite 8+, and configured Rollup)
- Browsers (without bundlers, via base64-embedded wasm)
- Cloudflare Workers (workerd)
- Script tags (IIFE)

**Key exports:**

The package produced by `wasm-bodge` provides the following subpath exports which help with handling WebAssembly initialization in different environments:

| Export | Description |
|--------|-------------|
| `.` | Auto-detected environment entry point |
| `./base64` | Synchronous base64-embedded auto-init (no top-level `await`, safe in `SharedWorker` / `ServiceWorker`) |
| `./slim` | Manual initialization (for library authors and async worker startup) |
| `./wasm` | Raw `.wasm` file |
| `./wasm-base64` | Base64-encoded wasm |
| `./iife` | IIFE bundle for `<script>` tags |

---

## Table of Contents

- [Quickstart](#quickstart)
- [CLI Reference](#cli-reference)
- [The Problem](#the-problem)
- [How wasm-bodge Solves It](#how-wasm-bodge-solves-it)
  - [Subpath Exports](#subpath-exports)
  - [Shared Web Target Architecture](#shared-web-target-architecture)
  - [Environment-Specific Strategies](#environment-specific-strategies)
  - [The `/slim` Escape Hatch](#the-slim-escape-hatch)
- [Build Output](#build-output)
- [Technical Details](#technical-details)
  - [WebAssembly Initialization](#webassembly-initialization)
  - [Fixing Vite's Asset Preprocessor](#fixing-vites-asset-preprocessor)
- [Troubleshooting](#troubleshooting)

---

## Quickstart

```bash
# Prerequisites: nightly Rust + rust-src, wasm-bindgen-cli, wasm-opt, esbuild

# Build your wasm crate
wasm-bodge build

# Publish from the directory containing package.json
npm publish
```

Your users can then import it anywhere:

```javascript
import { myFunction } from "my-wasm-lib"
```

---

## CLI Reference

```
wasm-bodge build [OPTIONS]
```

| Option | Default | Description |
|--------|---------|-------------|
| `--crate-path <PATH>` | `.` (current dir) | Path to the Rust crate directory |
| `--package-json <PATH>` | `./package.json` | Path to template package.json |
| `--out-dir <PATH>` | `./dist` | Output directory for generated files |
| `--release-profile <PROFILE>` | `release` | Cargo profile for the release variant (alias: `--profile`) |
| `--debug-profile <PROFILE>` | (none) | Passing this flag builds a parallel `/debug` variant using the named profile |
| `--wasm-bindgen-tar <PATH>` | (none) | Use prebuilt wasm-bindgen output from tarball; `--panic` cannot be specified with this option |
| `--panic <STRATEGY>` | `unwind` for source builds | Rust panic strategy: `unwind` catches recoverable panics as JavaScript `PanicError`s; `abort` is the stable-compatible opt-out |
| `--rust-toolchain <TOOLCHAIN>` | `nightly` for unwind builds | Rustup toolchain used to compile the Rust crate |
| `--no-wasm-opt` | `false` | Skip wasm-opt optimization of the release wasm-bindgen outputs |

**Prerequisites:**
- Default unwind builds: nightly Rust with `rust-src` (`rustup toolchain install nightly --component rust-src`)
- Abort builds: stable Rust with `wasm32-unknown-unknown` (`rustup target add wasm32-unknown-unknown`)
- `wasm-bindgen-cli` 0.2.127+ matching the crate's exact wasm-bindgen schema version (`cargo install wasm-bindgen-cli`)
- `wasm-opt` (`cargo install wasm-opt`) — disable with `--no-wasm-opt`
- `esbuild` (`npm install -g esbuild` or local install)
- Wrapper mode only: `typescript` / `tsc` (`npm install --save-dev typescript` or global install)

### TypeScript wrappers

If your public API needs a handwritten TypeScript layer on top of the raw `wasm-bindgen` exports, add a wrapper config to `package.json`:

```json
{
  "wasm-bodge": {
    "wrapper": {
      "entry": "./src/index.ts",
      "tsconfig": "./tsconfig.json"
    }
  }
}
```

`wasm-bodge build` also writes `.wasm-bodge/tsconfig.json` and declaration files that you can extend from your project `tsconfig.json` for editor autocomplete.

If `tsconfig` is omitted, `wasm-bodge` uses the nearest existing `tsconfig.json` it can find. Wrapper source imports the generated Rust bindings through stable virtual specifiers:

```ts
import { add, greet } from "#wasm-bodge/bindings";

export function loudGreeting(name: string): string {
  return greet(name).toUpperCase();
}

export function addOne(n: number): number {
  return add(n, 1);
}
```

In wrapper mode the package root exports your TypeScript wrapper for every supported runtime. By default, the raw generated API remains available as an escape hatch (`"exposeBindings": false` disables this):

```ts
import { loudGreeting } from "my-package";
import { greet } from "my-package/bindings";
```

The same wrapper entry is also compiled for `./slim`, with the virtual binding import mapped to the manual-initialization raw bindings. `wasm-bodge` automatically forwards `default` (async `init`), `initSync`, and `isInitialized` from `#wasm-bodge/bindings/slim` (unless your wrapper already defines them) and rewrites `#wasm-bodge/bindings` to `#wasm-bodge/bindings/slim` in `dist/wrapper/slim.d.ts`.


#### External Dependencies

If the wrapper imports peer dependencies that should stay external — for example to avoid bundling a second copy of a Wasm library — list them in `externals`. Entries are passed to esbuild as `--external:` and must be exact specifiers (list subpaths individually):

```json
{
  "wasm-bodge": {
    "wrapper": {
      "entry": "./src/index.ts",
      "externals": ["@automerge/automerge", "@automerge/automerge/next"]
    }
  }
}
```

An IIFE bundle has no module resolution at runtime, so the wrapper IIFE's global is always a factory function that returns the wrapper API — whether or not `externals` are configured. Wasm initialization is deferred until the factory is called, and any externals are passed in as an argument:

```html
<script src="path/to/automerge.iife.js"></script> <!-- provides window.Automerge -->
<script src="path/to/my-package/dist/wrapper/iife/index.js"></script>
<script>
  const api = WasmBodgeWrapper({ "@automerge/automerge": Automerge });
  // Without externals: const api = WasmBodgeWrapper();
</script>
```

Keys are the configured specifiers, and a missing key raises a descriptive error. Call the factory once.

Without `wasm-bodge.wrapper` config, the generated package API is unchanged.

### Debug builds

Passing `--debug-profile <name>` produces a parallel `./debug` subpath export compiled under the named cargo profile. With the recommended `inherits = "dev"` profile below, the `/debug` artifacts have DWARF for browser devtools, runtime debug assertions, arithmetic overflow checks, and a low `opt-level` that keeps variable scopes and line numbers intact. The release variant is untouched.

The named profile must exist in the authoritative `Cargo.toml`: the standalone crate's manifest, or the workspace root's manifest for workspace members (cargo reads `[profile.*]` only from the workspace root and silently ignores profile tables in member manifests). Recommended snippet:

```toml
[profile.wasm-debug]
inherits = "dev"
debug = "full"
opt-level = 0
strip = "none"
```

Then invoke: `wasm-bodge build --debug-profile wasm-debug`.

wasm-bodge runs two independent `cargo build` invocations — one with `--release-profile` (default `release`), one with `--debug-profile` — and feeds each to `wasm-bindgen` independently. `wasm-opt` is applied to each release wasm-bindgen `*_bg.wasm` output unless `--no-wasm-opt` is passed; the debug variant is not optimized.

If the named profile is not declared, wasm-bodge fails with an error pointing you at the snippet above. `--debug-profile release` gives you a debug variant with DWARF but without the debug assertions, low opt-level, or overflow checks of a `dev`-inherited profile.

### Panic handling

Source builds use `panic=unwind` by default. wasm-bodge rebuilds the Rust standard library with `std` and `panic_unwind`, and `wasm-bindgen` catches recoverable panics at exported JavaScript boundaries. Synchronous calls throw an `Error` whose `name` is `"PanicError"`; async exports reject their Promise with the same error. Rust destructors run while the panic unwinds, and the Wasm instance remains usable afterward.

This path requires a nightly toolchain with `rust-src`:

```bash
rustup toolchain install nightly --component rust-src
wasm-bodge build
```

Use `--rust-toolchain nightly-YYYY-MM-DD` to select a pinned nightly. For dated toolchains, use nightly-2026-05-17 or newer; a short range of earlier May 2026 nightlies could not honor the compiler's legacy-EH override, and wasm-bodge rejects their modern-EH output. wasm-bodge emits legacy Wasm exception handling for compatibility with Node 20 and current browsers; it is also supported by newer runtimes. The crate's `wasm-bindgen` dependency must enable its `std` feature (the default), and its version must be at least 0.2.127 with a matching CLI.

To retain the previous stable-Rust, panic-abort pipeline, opt out explicitly:

```bash
wasm-bodge build --panic abort
```

Both panic strategies run `wasm-opt` on wasm-bindgen's finalized release `*_bg.wasm` outputs unless `--no-wasm-opt` is passed.

An unwind-enabled `/debug` artifact includes an unoptimized standard library and can exceed Chromium's 8 MB synchronous Wasm compilation and instantiation limit. When manually initializing `./debug/slim` in a browser, use its asynchronous default initializer rather than `initSync`:

```javascript
import init from "my-wasm-lib/debug/slim";
await init({ module_or_path: wasmBytes });
```

Unwind-enabled exported arguments and closure captures must satisfy Rust's `UnwindSafe` requirements. In particular, exported `&mut [T]` arguments are unsupported; prefer an owned type such as `Vec<T>`. Stack overflow, out-of-memory, explicit unreachable instructions, and other hard aborts cannot be caught and still terminate the Wasm instance. See the [wasm-bindgen panic documentation](https://wasm-bindgen.github.io/wasm-bindgen/reference/catch-unwind.html) for details.

`--panic` cannot be combined with `--wasm-bindgen-tar`: a prebuilt tarball retains the panic strategy selected when its Wasm was compiled.

---

## The Problem

The output of `wasm-bindgen` is not a JavaScript package that can be loaded in any environment.

Writing WebAssembly libraries in Rust is generally achieved using the `wasm-bindgen` toolchain. Using `wasm-bindgen` involves three steps:

1. Write code in Rust annotated with the `wasm-bindgen` macros
2. Compile the Rust code to WebAssembly using `cargo build --target wasm32-unknown-unknown`
3. Use the `wasm-bindgen` CLI tool to generate JavaScript and WebAssembly files from the compiled Wasm

Here's an example. Say we have a Rust crate called `my-rust-crate` with this code:

```rust
use wasm_bindgen::prelude::*;

#[wasm_bindgen]
pub fn add(left: u32, right: u32) -> u32 {
    left + right
}
```

To build this for Node.js we first compile it for the wasm32-unknown-unknown target:

```bash
cargo build --target wasm32-unknown-unknown --release
```

Then, we use `wasm-bindgen` to generate the JS and Wasm files:

```bash
wasm-bindgen --target nodejs --out-dir ./out ./target/wasm32-unknown-unknown/release/my_rust_crate.wasm
```

This generates output in `./out`:

```
out/
  my_rust_crate.d.ts
  my_rust_crate.js
  my_rust_crate_bg.wasm
  my_rust_crate_bg.wasm.d.ts
```

The `.d.ts` files are TypeScript declarations. The `.js` file contains JavaScript glue code that provides a nice interface to the WebAssembly module. We can import it like so:

```javascript
import { add } from "./out/my_rust_crate.js";
add(1, 2);
```

To make this into a package, we create a `package.json`:

```json
{
  "name": "my-wasm-lib",
  "version": "1.0.0",
  "main": "out/my_rust_crate.js",
  "exports": {
    ".": "./out/my_rust_crate.js"
  }
}
```

This works in Node.js:

```javascript
import { add } from "my-wasm-lib";
add(1, 2);
```

**But it fails in Deno:**

```
> deno
Deno 2.6.5
> let { add } = await import("my-wasm-lib")
Uncaught ReferenceError: exports is not defined
    at file:///tmp/wat/my-rust-crate/dist/my_rust_crate.js:12:1
```

The problem is that `--target nodejs` produces CommonJS modules, but Deno only supports ES Modules. We could use `--target deno`, but then Node.js wouldn't work.

**This is the core problem wasm-bodge solves.**

---

## How wasm-bodge Solves It

The solution is to:

1. Bundle all the different wasm-bindgen strategies into the package
2. Use subpath exports to choose the right strategy for the current environment
3. Provide an escape hatch for environments where detection doesn't work

### Subpath Exports

Subpath exports are a `package.json` feature that allows different entry points for different environments:

```json
{
  "exports": {
    "import": "./esm/index.js",
    "require": "./cjs/index.js"
  }
}
```

This tells the module resolver to use `./esm/index.js` for ES Module `import` statements, and `./cjs/index.js` for CommonJS `require` calls.

We can be more specific with "conditional exports":

```json
{
  "exports": {
    "node": {
      "import": "./esm/node.js",
      "require": "./cjs/node.js"
    },
    "browser": "./esm/browser.js"
  }
}
```

The module resolver picks the most specific match for the current environment. Which conditions are supported depends on the environment and is generally not well standardized or documented - that's why this approach is fragile and why we need an escape hatch.

### Shared Web Target Architecture

A key design decision in wasm-bodge is that every entry point ultimately re-exports
from the same `wasm-bindgen --target web` output module. The web target generates a
module-level `let wasm;` variable that all binding functions reference, and exports an
`initSync(bytes)` function that populates it. Because ES modules are singletons, any
code that imports from `wasm_bindgen/web/<lib name>.js` shares this `wasm` variable.

This means that if the root export (`.`) initializes the wasm module, the slim export
(`./slim`) automatically becomes functional too — they're both backed by the same
underlying module. This is the property that makes it safe for library authors to
import from `/slim` while their consumers import from the root.

Each environment differs in how it obtains and initializes the Wasm module:

| Environment | How wasm is loaded | Init mechanism |
|---|---|---|
| Node.js | `fs.readFileSync` from disk | `initSync(bytes)` |
| Browser (no bundler) | Base64-encoded in JS | `initSync(bytes)` |
| Bundlers | Emitted standalone `.wasm` asset | Async web initializer |
| Cloudflare Workers | Synchronous wasm module import | `initSync({ module })` |
| Slim | User-provided | User calls `initSync` |

For CJS, a shared `cjs/web-bindings.cjs` bundle (built by esbuild from the web target)
serves the same role. Both `cjs/node.cjs` and `cjs/slim.cjs` `require()` this bundle,
and Node's require cache ensures they share the same module instance.

### Environment-Specific Strategies

`wasm-bodge` creates entrypoint scripts for each supported environment. Each entrypoint
initializes wasm using whatever mechanism is available in that environment, then
re-exports from the shared web target module.

---

#### Node.js

The Node.js entrypoint reads the wasm binary from disk using `node:fs` and calls
`initSync` on the web target.

**ES Module Entrypoint** (`./dist/esm/node.js`):
```javascript
import { initSync } from '../wasm_bindgen/web/<lib name>.js';
import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { dirname, join } from 'node:path';
const __dirname = dirname(fileURLToPath(import.meta.url));
initSync(readFileSync(join(__dirname, '../wasm_bindgen/web/<lib name>_bg.wasm')));
export * from '../wasm_bindgen/web/<lib name>.js';
```

**CommonJS Entrypoint** (`./dist/cjs/node.cjs`):
```javascript
const bindings = require('./web-bindings.cjs');
const fs = require('fs');
const path = require('path');
bindings.initSync(fs.readFileSync(path.join(__dirname, '../wasm_bindgen/web/<lib name>_bg.wasm')));
module.exports = bindings;
```

---

#### Browsers (without bundler)

Browsers don't support importing `.wasm` directly, and we don't know what URL the wasm
will be served from, so we embed the wasm as base64 in the JS file.

We use `--target web` and add a build step that base64-encodes the `.wasm` file into
`wasm-base64.js`.

**ES Module Entrypoint** (`./dist/esm/web.js`):
```javascript
import { initSync } from '../wasm_bindgen/web/<lib name>.js';
import { wasmBase64 } from './wasm-base64.js';
const bytes = Uint8Array.from(atob(wasmBase64), c => c.charCodeAt(0));
initSync(bytes);
export * from '../wasm_bindgen/web/<lib name>.js';
```

**CommonJS Entrypoint** (`./dist/cjs/web.cjs`):
Bundled from the ESM entrypoint using `esbuild --format=cjs`.

---

#### Bundlers (Webpack, Vite, Rollup, etc.)

The bundler entrypoint uses the same `--target web` bindings as `/slim`. A static
`new URL(..., import.meta.url)` lets the bundler emit the standalone Wasm file as an
asset, and wasm-bindgen's web initializer fetches, instantiates, and starts it. Keeping
initialization callbacks and public wrappers in one generated module preserves wrapper
class identity.

**ES Module Entrypoint** (`./dist/esm/bundler.js`):
```javascript
import init from '../wasm_bindgen/web/<lib name>.js';

await init({
  module_or_path: new URL('../<package name>.wasm', import.meta.url),
});

export * from '../wasm_bindgen/web/<lib name>.js';
```

If you're using Vite 8 or later there is no real configuration required. For
Vite 7 or earlier you need to exclude the package from dependency optimization:

```javascript
import { defineConfig } from 'vite';

export default defineConfig({
  optimizeDeps: { exclude: ['my-wasm-lib'] },
  build: { target: 'esnext' },
});
```

Replace `my-wasm-lib` with the generated package's npm name. If another dependency wraps
`my-wasm-lib` (for example, importing `my-wasm-lib/slim` internally while re-exporting or
importing `my-wasm-lib`), also list that wrapper package in `optimizeDeps.exclude` and
clear `node_modules/.vite` so Vite 7 does not pre-bundle a second copy of the slim glue.
Alternatively, import from `my-wasm-lib/base64` if inlining base64 Wasm is acceptable.
In this case no `vite-plugin-wasm` plugin is needed.

The bundler entrypoint uses top-level await. Vite builds must use a target that preserves
it (the integration test uses `build.target: 'esnext'`). Webpack versions before 5.83 must
enable `experiments.topLevelAwait`; later Webpack 5 versions enable it by default.
Rollup must be configured to resolve npm packages and emit assets referenced through
`new URL(..., import.meta.url)`, for example with `@rollup/plugin-node-resolve` and
`@web/rollup-plugin-import-meta-assets`.

**`SharedWorker` and `ServiceWorker` note:** In Chromium, a top-level `await` anywhere in
a module `SharedWorker` or `ServiceWorker` static import graph causes initial `connect`,
`install`, or `activate` events to fire before listeners are registered. This means that
if you try and use the bundler entrypoint in a worker you will never receive the initial
`connect` event. To avoid this you have two options:

1. Import from `my-wasm-lib/base64` (no top-level `await`; initializes synchronously via
   base64-embedded Wasm — worker threads do not have Chromium's 8 MB main-thread limit on
   synchronous Wasm compilation, at the cost of inlining base64 Wasm in the worker bundle),
   or
2. Import from `my-wasm-lib/slim`, register `self.addEventListener('connect', ...)`
   synchronously, and call `await init({ module_or_path: wasmUrl })` asynchronously.

Under Content Security Policy, the emitted asset URL must be allowed by `connect-src`
and WebAssembly compilation must be allowed by `script-src` (normally with
`'wasm-unsafe-eval'`).

**CommonJS Entrypoint** (`./dist/cjs/bundler.cjs`):
Falls back to the base64 web entrypoint since CommonJS cannot use the asynchronous ESM
entrypoint.

---

#### Cloudflare Workers (workerd)

Cloudflare Workers allow synchronous `.wasm` imports but still need JS wrapper
initialization.

**ES Module Entrypoint** (`./dist/esm/workerd.js`):
```javascript
import * as exports from '../wasm_bindgen/web/<lib name>.js';
import { initSync } from '../wasm_bindgen/web/<lib name>.js';
import wasmModule from '../wasm_bindgen/web/<lib name>_bg.wasm';
initSync({ module: wasmModule });
export * from '../wasm_bindgen/web/<lib name>.js';
```

**CommonJS Entrypoint** (`./dist/cjs/workerd.cjs`):
Falls back to the base64 web entrypoint.

---

#### IIFE (Script Tags)

For `<script>` tag usage in browsers, we bundle the web entrypoint as an IIFE:

```bash
esbuild ./dist/esm/web.js --bundle --format=iife --global-name=MyWasmLib
```

Usage:
```html
<script src="path/to/my-wasm-lib/dist/iife/index.js"></script>
<script>
  MyWasmLib.myFunction();
</script>
```

---

### The `/slim` Escape Hatch

Despite our best efforts, some environments won't work with automatic detection. The
`/slim` export provides manual initialization:

```javascript
import init, { initSync, isInitialized, myFunction } from "my-wasm-lib/slim";
import wasmUrl from "my-wasm-lib/wasm";

if (!isInitialized()) {
  await init({ module_or_path: wasmUrl });
  // Or synchronously with bytes: initSync({ module: bytes });
}
// Now use the exports
myFunction();
```

Calling an exported function before initialization throws an `Error` naming the package
and initialization entrypoints instead of an engine-specific `TypeError`. Use
`isInitialized()` to query whether the shared Wasm instance has already been initialized.

**This is important for library authors.** If you're writing a library that depends on a
wasm-bodge package, import from `/slim`. This avoids bundling a wasm initialization
strategy that may not work in your consumer's environment.

Because all entry points share the same underlying web target module, a consuming
application can import from the root export (which auto-initializes) and your library's
`/slim` import will automatically become functional — no coordination needed.

**ES Module Entrypoint** (`./dist/esm/slim.js`):
```javascript
export * from '../wasm_bindgen/web/<lib name>.js';
export { default } from '../wasm_bindgen/web/<lib name>.js';
```

**CommonJS Entrypoint** (`./dist/cjs/slim.cjs`):
```javascript
module.exports = require('./web-bindings.cjs');
```

The web target doesn't auto-initialize and exports `initSync` for manual initialization.

---

## Build Output

`wasm-bodge` outputs a `./dist` directory with this structure:

```
dist/
    esm/
        node.js           # Node.js ESM (fs.readFileSync + initSync)
        web.js            # Browser (base64 embedded + initSync)
        bundler.js        # Async web init from an emitted Wasm asset URL
        workerd.js        # Cloudflare Workers (sync wasm import)
        slim.js           # Manual initialization (re-export only)
        wasm-base64.js    # Base64-encoded wasm
    cjs/
        node.cjs          # Node.js CommonJS
        web.cjs           # Browser CommonJS (bundled from ESM)
        slim.cjs          # Manual init CommonJS
        web-bindings.cjs  # Shared web target bundle (used by node.cjs + slim.cjs)
        wasm-base64.cjs   # Base64 CommonJS
    iife/
        index.js          # IIFE bundle for <script> tags
    wasm_bindgen/
        nodejs/           # wasm-bindgen --target nodejs (used for .d.ts)
        web/              # wasm-bindgen --target web (shared by all entry points)
    index.d.ts            # TypeScript declarations (root & base64)
    slim.d.ts             # TypeScript declarations (slim, including init/initSync)
    wasm-base64.d.ts      # TypeScript declarations for ./wasm-base64
    <package-name>.wasm   # Raw wasm file
```

The `package.json` exports are configured as:

```json
{
  "exports": {
    ".": {
      "types": "./dist/index.d.ts",
      "workerd": {
        "import": "./dist/esm/workerd.js",
        "require": "./dist/cjs/web.cjs"
      },
      "node": {
        "import": "./dist/esm/node.js",
        "require": "./dist/cjs/node.cjs"
      },
      "browser": {
        "import": "./dist/esm/bundler.js",
        "require": "./dist/cjs/web.cjs"
      },
      "import": "./dist/esm/web.js",
      "require": "./dist/cjs/web.cjs"
    },
    "./base64": {
      "types": "./dist/index.d.ts",
      "import": "./dist/esm/web.js",
      "require": "./dist/cjs/web.cjs"
    },
    "./slim": {
      "types": "./dist/slim.d.ts",
      "import": "./dist/esm/slim.js",
      "require": "./dist/cjs/slim.cjs"
    },
    "./wasm": "./dist/<package-name>.wasm",
    "./wasm-base64": {
      "types": "./dist/wasm-base64.d.ts",
      "import": "./dist/esm/wasm-base64.js",
      "require": "./dist/cjs/wasm-base64.cjs"
    },
    "./iife": "./dist/iife/index.js"
  }
}
```

---

## Technical Details

### WebAssembly Initialization

Why does `wasm-bindgen` have different targets? They all handle WebAssembly initialization
differently.

The standard WebAssembly API is imperative:

```javascript
const wasmBytes = await fetch("my_module.wasm").then(res => res.arrayBuffer());
const wasmModule = await WebAssembly.instantiate(wasmBytes, importObject);
```

We want users to import our library like any other JS module, so we need to hide this
initialization. The `--target web` output from wasm-bindgen generates binding functions
that reference a module-level `let wasm;` variable, and exports synchronous and
asynchronous initializers that compile and instantiate the Wasm module, populating it.

wasm-bodge exploits the fact that ES modules are singletons: if two entry points both
import from the same `wasm_bindgen/web/<lib name>.js` file, they share the same `wasm`
variable. Each environment-specific entry point obtains the Wasm input through the
mechanism available there and calls the matching initializer. Once any entry point has
initialized, all other entry points that import from the same web target module are also
functional.

For bundlers, wasm-bodge gives the web initializer a static URL for the standalone Wasm
asset. Webpack and Vite production builds recognize this URL as an asset dependency;
Rollup can do so with an import-meta-assets plugin. The web module constructs the Wasm
imports and exports the public wrappers, so callbacks and wrapper classes always come
from the same generated module. The root and `/slim` entrypoints also share that module's
state and constructors.

### Fixing Vite's Asset Preprocessor

Vite's asset scanner looks for patterns like:

```javascript
new URL("./<path>", import.meta.url)
```

The `--target web` output contains a fallback URL for calls to its initializer that do
not supply a path. wasm-bodge supplies its own standalone asset URL for automatic bundler
initialization, so the generated fallback must not become a second asset dependency.

We add a `/* @vite-ignore */` comment inside the generated fallback expression:

```javascript
new /* @vite-ignore */ URL('./my_lib_bg.wasm', import.meta.url);
```

The explicit URL in `esm/bundler.js` remains analyzable and is emitted as an asset.
Vite 8's dependency optimizer rewrites the URL relative to the dependency's original
package location when moving JavaScript into `.vite/deps`, so development and production
both use the external Wasm asset. Vite 7 and older do not perform that remapping; use the
`optimizeDeps.exclude` fallback shown in the bundler section when supporting those
versions.

No `vite-plugin-wasm` plugin is needed for the automatic entrypoint.
