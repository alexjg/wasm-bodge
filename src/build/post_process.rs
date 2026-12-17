use anyhow::{Context, Result};
use base64::Engine;
use regex::Regex;
use std::path::Path;

use super::targets::{self, WasmBindgenTarget, WasmVariant};

/// TypeScript declaration appended when `wasm-bodge` injects `isInitialized()`.
pub const IS_INITIALIZED_DTS: &str = "\n/**\n * Returns `true` if the WebAssembly module has been initialized.\n */\nexport function isInitialized(): boolean;\n";

/// Post-process wasm-bindgen output:
/// 1. Rename nodejs output .js to .cjs (since package uses "type": "module")
/// 2. For each variant's web target: apply JavaScript compatibility fixes
/// 3. Generate a base64 wasm module for each variant
pub fn run(
    wasm_bindgen_dir: &Path,
    out_dir: &Path,
    crate_name: &str,
    npm_package_name: &str,
) -> Result<()> {
    // Normalize crate name (Rust uses underscores in generated files)
    let wasm_name = crate_name.replace('-', "_");

    // 1. Rename nodejs .js to .cjs (wasm-bindgen nodejs target outputs CJS).
    //    Only the optimized variant has a nodejs target.
    println!("  Renaming nodejs .js to .cjs...");
    let nodejs_dir = wasm_bindgen_dir.join(WasmBindgenTarget::Nodejs.dir_name());
    let js_file = nodejs_dir.join(format!("{}.js", wasm_name));
    let cjs_file = nodejs_dir.join(format!("{}.cjs", wasm_name));
    if js_file.exists() {
        std::fs::rename(&js_file, &cjs_file)?;
    }

    // 2 & 3. Process each variant's web target (if present).
    for variant in WasmVariant::all() {
        let web_dir = wasm_bindgen_dir.join(format!("web{}", variant.dir_suffix()));
        if !web_dir.exists() {
            continue;
        }

        println!("  Applying web binding fixes to {}...", web_dir.display());
        apply_web_fixes(&web_dir, &wasm_name, npm_package_name)?;

        println!(
            "  Generating base64 wasm module for {} variant...",
            if variant.is_debug() {
                "debug"
            } else {
                "optimized"
            }
        );
        generate_base64_module(&web_dir, out_dir, &wasm_name, *variant)?;
    }

    Ok(())
}

fn apply_web_fixes(web_dir: &Path, wasm_name: &str, npm_package_name: &str) -> Result<()> {
    let js_file = web_dir.join(format!("{}.js", wasm_name));
    let content =
        std::fs::read_to_string(&js_file).context("Failed to read wasm-bindgen JS file")?;

    // wasm-bindgen 0.2.126 and older derived the public error name from the
    // class identifier, which production minifiers can rename. Do not silently
    // publish vulnerable source or prebuilt bindings now that the workaround
    // has been removed in favor of wasm-bindgen's upstream fix.
    if uses_minifiable_panic_error_name(&content) {
        anyhow::bail!(
            "wasm-bindgen output defines PanicError.name in a form that is not safe under \
             minification; regenerate it with wasm-bindgen crate and CLI 0.2.127 or newer"
        );
    }

    // Replace: new URL('{name}_bg.wasm', import.meta.url)
    // With:    new /* @vite-ignore */ URL('{name}_bg.wasm', import.meta.url)
    let pattern = format!(r"new URL\('{}_bg\.wasm', import\.meta\.url\)", wasm_name);
    let replacement = format!(
        "new /* @vite-ignore */ URL('{}_bg.wasm', import.meta.url)",
        wasm_name
    );

    let re = Regex::new(&pattern)?;
    let new_content = re.replace_all(&content, replacement.as_str());

    let (new_content, injected_is_initialized) =
        inject_uninitialized_guard_and_helper(&new_content, npm_package_name)?;

    std::fs::write(&js_file, new_content.as_bytes()).context("Failed to write modified JS file")?;

    if injected_is_initialized {
        let dts_file = web_dir.join(format!("{}.d.ts", wasm_name));
        if dts_file.exists() {
            append_is_initialized_dts(&dts_file)?;
        }
    }

    Ok(())
}

/// Append the `isInitialized(): boolean` TypeScript declaration to a `.d.ts`
/// file if it does not already declare `isInitialized`.
pub fn append_is_initialized_dts(dts_file: &Path) -> Result<()> {
    let mut dts = std::fs::read_to_string(dts_file)
        .with_context(|| format!("Failed to read {}", dts_file.display()))?;
    if !has_is_initialized_export(&dts) {
        if !dts.ends_with('\n') {
            dts.push('\n');
        }
        dts.push_str(IS_INITIALIZED_DTS);
        std::fs::write(dts_file, dts)
            .with_context(|| format!("Failed to write {}", dts_file.display()))?;
    }
    Ok(())
}

/// Guard uninitialized `wasm` property accesses with a Proxy that throws a
/// clear error naming the package and initialization entrypoints, and export
/// `isInitialized(): boolean` so callers can query initialization state without
/// catching engine-specific TypeErrors.
///
/// Once `init()` or `initSync()` completes, `__wbg_finalize_init` assigns
/// `wasm = instance.exports`, bypassing the Proxy with zero post-init overhead.
fn inject_uninitialized_guard_and_helper(
    source: &str,
    npm_package_name: &str,
) -> Result<(String, bool)> {
    const INIT_CHECK: &str = "if (wasm !== undefined) return wasm;";
    let wasm_decl_re = Regex::new(r"(?m)^let ((?:[A-Za-z0-9_$]+,\s*)*)wasm;$")?;

    let (mut result, is_initialized_expr) =
        if wasm_decl_re.is_match(source) && source.contains(INIT_CHECK) {
            let error_message = format!(
                "WebAssembly module for \"{npm_package_name}\" has not been initialized. \
                 Initialize it first by calling the default async init() or initSync() export \
                 from \"{npm_package_name}/slim\", or import from \"{npm_package_name}\" \
                 (or \"{npm_package_name}/base64\")."
            );
            let error_message_js = serde_json::to_string(&error_message)?;

            let guard = format!(
                "const __wasm_bodge_uninitialized = new Proxy(Object.create(null), {{\n\
                 \x20   get() {{\n\
                 \x20       throw new Error({error_message_js});\n\
                 \x20   }}\n\
                 }});\n\
                 let ${{1}}wasm = __wasm_bodge_uninitialized;"
            );
            let with_guard = wasm_decl_re.replace(source, guard.as_str()).into_owned();
            let with_checks = with_guard.replace(
                INIT_CHECK,
                "if (wasm !== undefined && wasm !== __wasm_bodge_uninitialized) return wasm;",
            );
            (
                with_checks,
                "wasm !== undefined && wasm !== __wasm_bodge_uninitialized",
            )
        } else {
            (source.to_string(), "wasm !== undefined")
        };

    let injected = if has_is_initialized_export(&result) {
        false
    } else {
        if !result.ends_with('\n') {
            result.push('\n');
        }
        result.push_str(&format!(
            "\nexport function isInitialized() {{\n    return {is_initialized_expr};\n}}\n"
        ));
        true
    };

    Ok((result, injected))
}

fn has_is_initialized_export(source: &str) -> bool {
    let decl_re = Regex::new(
        r"(?m)\bexport\s+(?:declare\s+)?(?:async\s+)?(?:function|const|let|var|class)\s+isInitialized\b",
    )
    .unwrap();
    let list_re = Regex::new(r"(?s)\bexport\s*\{[^}]*\bisInitialized\b[^}]*\}").unwrap();
    decl_re.is_match(source) || list_re.is_match(source)
}

fn uses_minifiable_panic_error_name(source: &str) -> bool {
    source.contains("value: PanicError.name,")
}

fn generate_base64_module(
    web_dir: &Path,
    out_dir: &Path,
    wasm_name: &str,
    variant: WasmVariant,
) -> Result<()> {
    let wasm_file = web_dir.join(format!("{}_bg.wasm", wasm_name));
    let wasm_bytes = std::fs::read(&wasm_file).context("Failed to read wasm file")?;

    let base64_string = base64::engine::general_purpose::STANDARD.encode(&wasm_bytes);

    // Create esm directory and write the base64 module
    let esm_base64_path = out_dir.join(targets::paths::wasm_base64_esm(variant));
    if let Some(parent) = esm_base64_path.parent() {
        std::fs::create_dir_all(parent)?;
    }

    let esm_content = format!("export const wasmBase64 = \"{}\";\n", base64_string);
    std::fs::write(&esm_base64_path, esm_content)?;

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_minifiable_panic_error_names() {
        assert!(uses_minifiable_panic_error_name("value: PanicError.name,"));
        assert!(!uses_minifiable_panic_error_name("value: 'PanicError',"));
    }

    #[test]
    fn injects_uninitialized_guard_and_is_initialized() {
        let sample = "\
export function add(a, b) { return wasm.add(a, b); }
let wasmModule, wasmInstance, wasm;
function initSync(module) {
    if (wasm !== undefined) return wasm;
}
async function __wbg_init(module_or_path) {
    if (wasm !== undefined) return wasm;
}
export { initSync, __wbg_init as default };
";
        let (out, injected) =
            inject_uninitialized_guard_and_helper(sample, "@scope/my-pkg").unwrap();
        assert!(injected);
        assert!(out.contains("let wasmModule, wasmInstance, wasm = __wasm_bodge_uninitialized;"));
        assert!(
            out.contains(r#"WebAssembly module for \"@scope/my-pkg\" has not been initialized."#)
        );
        assert!(out.contains(r#"\"@scope/my-pkg/slim\""#));
        assert!(out.contains(r#"\"@scope/my-pkg/base64\""#));
        assert_eq!(
            out.matches(
                "if (wasm !== undefined && wasm !== __wasm_bodge_uninitialized) return wasm;"
            )
            .count(),
            2
        );
        assert!(out.contains("export function isInitialized()"));
    }

    #[test]
    fn skips_injecting_is_initialized_if_crate_defines_it() {
        let sample = "\
export function isInitialized() { return true; }
let wasm;
function initSync(module) {
    if (wasm !== undefined) return wasm;
}
";
        let (out, injected) = inject_uninitialized_guard_and_helper(sample, "my-pkg").unwrap();
        assert!(!injected);
        assert!(out.contains("let wasm = __wasm_bodge_uninitialized;"));
        assert_eq!(out.matches("export function isInitialized").count(), 1);
    }
}
