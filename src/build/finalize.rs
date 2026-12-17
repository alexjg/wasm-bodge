use anyhow::{Context, Result};
use std::path::Path;

use crate::config::WrapperConfig;

use super::post_process;
use super::targets::{self, WasmBindgenTarget, WasmVariant};
use super::wrapper;

/// Finalize the build by:
/// 1. Copying .d.ts (root, slim, and wasm-base64) to out_dir
/// 2. Copying .wasm (per variant) to out_dir
/// 3. Generating CJS base64 module (per variant)
/// 4. Building optional TypeScript wrapper
/// 5. Updating package.json with generated exports
pub fn run(
    package_json_path: &Path,
    out_dir: &Path,
    crate_name: &str,
    package_name: &str,
    available_variants: &[WasmVariant],
    wrapper_config: Option<&WrapperConfig>,
) -> Result<()> {
    let wasm_name = crate_name.replace('-', "_");

    // Compute relative path from package.json directory to out_dir
    let package_dir = package_json_path
        .parent()
        .context("package.json has no parent directory")?
        .canonicalize()
        .context("Failed to canonicalize package.json directory")?;
    let out_dir_abs = out_dir
        .canonicalize()
        .context("Failed to canonicalize out_dir")?;
    let out_dir_rel = pathdiff::diff_paths(&out_dir_abs, &package_dir)
        .context("Failed to compute relative path from package.json to out_dir")?;

    // Copy .d.ts from nodejs (root) and web (slim) targets to out_dir, and
    // emit wasm-base64.d.ts. This happens before wrapper compilation so
    // TypeScript wrappers can typecheck against the raw wasm-bindgen API.
    copy_types(out_dir, &wasm_name, &out_dir_rel)?;
    generate_base64_types(out_dir, &out_dir_rel)?;

    // Per-variant: copy wasm, generate CJS base64
    for variant in available_variants {
        copy_wasm(out_dir, &wasm_name, package_name, &out_dir_rel, *variant)?;
        generate_cjs_base64(out_dir, &out_dir_rel, *variant)?;
    }

    let built_wrapper = if let Some(wrapper_config) = wrapper_config {
        Some(wrapper::build(
            package_json_path,
            out_dir,
            wrapper_config,
            available_variants,
        )?)
    } else {
        None
    };

    // Update package.json last so it can point at wrapper outputs if wrapper
    // mode is enabled. Without wrapper config this preserves the standard raw API.
    super::package_json::update(
        package_json_path,
        &out_dir_rel,
        package_name,
        available_variants,
        built_wrapper.as_ref(),
    )?;

    Ok(())
}

fn copy_types(out_dir: &Path, wasm_name: &str, out_dir_rel: &Path) -> Result<()> {
    let dts_src = out_dir
        .join(targets::paths::wasm_bindgen_dir(WasmBindgenTarget::Nodejs))
        .join(format!("{}.d.ts", wasm_name));
    let dts_dest = out_dir.join(targets::paths::types());

    if dts_src.exists() {
        std::fs::copy(&dts_src, &dts_dest)?;
        post_process::append_is_initialized_dts(&dts_dest)?;
        println!(
            "  Copied type declarations to {}/{}",
            out_dir_rel.display(),
            targets::paths::types().display()
        );
    }

    let slim_dts_src = out_dir
        .join(targets::paths::wasm_bindgen_dir(WasmBindgenTarget::Web))
        .join(format!("{}.d.ts", wasm_name));
    let slim_dts_dest = out_dir.join(targets::paths::slim_types());

    if slim_dts_src.exists() {
        std::fs::copy(&slim_dts_src, &slim_dts_dest)?;
        println!(
            "  Copied slim type declarations to {}/{}",
            out_dir_rel.display(),
            targets::paths::slim_types().display()
        );
    }
    Ok(())
}

fn generate_base64_types(out_dir: &Path, out_dir_rel: &Path) -> Result<()> {
    let dest = out_dir.join(targets::paths::wasm_base64_types());
    std::fs::write(&dest, "export declare const wasmBase64: string;\n")?;
    println!(
        "  Generated {}/{}",
        out_dir_rel.display(),
        targets::paths::wasm_base64_types().display()
    );
    Ok(())
}

fn copy_wasm(
    out_dir: &Path,
    wasm_name: &str,
    package_name: &str,
    out_dir_rel: &Path,
    variant: WasmVariant,
) -> Result<()> {
    let wasm_src = out_dir
        .join(format!("wasm_bindgen/web{}", variant.dir_suffix()))
        .join(format!("{}_bg.wasm", wasm_name));
    let wasm_dest = out_dir.join(targets::paths::standalone_wasm(package_name, variant));

    if wasm_src.exists() {
        std::fs::copy(&wasm_src, &wasm_dest)?;
        println!(
            "  Copied {} wasm to {}/{}",
            if variant.is_debug() {
                "debug"
            } else {
                "optimized"
            },
            out_dir_rel.display(),
            targets::paths::standalone_wasm(package_name, variant).display()
        );
    }
    Ok(())
}

fn generate_cjs_base64(out_dir: &Path, out_dir_rel: &Path, variant: WasmVariant) -> Result<()> {
    let esm_base64_path = out_dir.join(targets::paths::wasm_base64_esm(variant));
    let esm_base64 = std::fs::read_to_string(&esm_base64_path)?;

    // Extract the base64 string from the ESM module
    let base64_str = esm_base64
        .split('"')
        .nth(1)
        .context("Failed to parse base64 from ESM module")?;

    let cjs_base64_content = format!("module.exports.wasmBase64 = \"{}\";\n", base64_str);
    std::fs::write(
        out_dir.join(targets::paths::wasm_base64_cjs(variant)),
        cjs_base64_content,
    )?;

    println!(
        "  Generated {}/{}",
        out_dir_rel.display(),
        targets::paths::wasm_base64_cjs(variant).display()
    );
    Ok(())
}
