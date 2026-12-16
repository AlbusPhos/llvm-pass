// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

use llvm_pass::{
    CallGraphAnalysis, DominatorTreeAnalysis, LLVM_VERSION, LLVM_VERSION_MAJOR, LLVM_VERSION_MINOR,
    LLVM_VERSION_PATCH, LoopAnalysis, PostDominatorTreeAnalysis, PreservedAnalyses,
    split_parametrized_pass_name,
};
use std::collections::HashMap;
use std::env;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

const RUSTC_PROBE_TIMEOUT: Duration = Duration::from_secs(30);
const RUSTC_COMPILE_TIMEOUT: Duration = Duration::from_secs(180);

/// LLVM 主版本 → 可加载对应插件的 rustc 工具链。
const RUSTC_TOOLCHAINS: &[(&str, &str)] = &[
    ("18", "1.79.0"),
    ("19", "1.82.0"),
    ("20", "1.88.0"),
    ("21", "1.92"),
    ("22", "1.98.0"),
    ("23", "1.100.0"),
];

/// 执行子进程并设置超时，同时禁止 rustup 在工具链缺失时隐式触发网络安装。
fn run_with_timeout(
    mut command: Command,
    timeout: Duration,
    label: &str,
) -> std::io::Result<Output> {
    command
        .env("RUSTUP_AUTO_INSTALL", "0")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = command.spawn()?;
    let mut stdout = child.stdout.take().expect("piped stdout");
    let mut stderr = child.stderr.take().expect("piped stderr");
    let stdout_reader = std::thread::spawn(move || {
        let mut buffer = Vec::new();
        let _ = stdout.read_to_end(&mut buffer);
        buffer
    });
    let stderr_reader = std::thread::spawn(move || {
        let mut buffer = Vec::new();
        let _ = stderr.read_to_end(&mut buffer);
        buffer
    });

    let started = Instant::now();
    let status = loop {
        match child.try_wait()? {
            Some(status) => break status,
            None if started.elapsed() >= timeout => {
                let _ = child.kill();
                let _ = child.wait();
                // 不 join 读取线程：若 rustup/编译器还留有继承管道的子进程，
                // 读取端可能继续阻塞，导致超时保护本身失效。
                drop(stdout_reader);
                drop(stderr_reader);
                return Err(std::io::Error::new(
                    std::io::ErrorKind::TimedOut,
                    format!("{label} timed out after {timeout:?}"),
                ));
            }
            None => std::thread::sleep(Duration::from_millis(25)),
        }
    };

    Ok(Output {
        status,
        stdout: stdout_reader.join().unwrap_or_default(),
        stderr: stderr_reader.join().unwrap_or_default(),
    })
}

/// 选择并验证当前 LLVM 版本对应的 rustc 工具链。
///
fn resolve_rustc_toolchain() -> Option<String> {
    let toolchain = env::var("LLVM_PASS_RUSTC_TOOLCHAIN").ok().or_else(|| {
        RUSTC_TOOLCHAINS
            .iter()
            .find(|(llvm, _)| llvm.parse::<u32>() == Ok(LLVM_VERSION_MAJOR))
            .map(|(_, toolchain)| (*toolchain).to_string())
    })?;

    let mut version_cmd = Command::new("rustc");
    version_cmd.arg(format!("+{toolchain}")).arg("-V").arg("-v");
    let output = match run_with_timeout(
        version_cmd,
        RUSTC_PROBE_TIMEOUT,
        &format!("rustc toolchain `{toolchain}` version probe"),
    ) {
        Ok(output) => output,
        Err(error) => {
            eprintln!("rustc toolchain `{toolchain}` could not be probed: {error}");
            return None;
        }
    };

    if !output.status.success() {
        eprintln!("rustc toolchain `{toolchain}` is not installed");
        return None;
    }

    let version_info = String::from_utf8_lossy(&output.stdout);
    let expected = format!("LLVM version: {LLVM_VERSION_MAJOR}.");
    if !version_info.contains(&expected) {
        eprintln!(
            "rustc toolchain `{toolchain}` does not match LLVM {LLVM_VERSION_MAJOR}.x:\n{version_info}"
        );
        return None;
    }

    let mut help_cmd = Command::new("rustc");
    help_cmd
        .arg(format!("+{toolchain}"))
        .arg("-Z")
        .arg("help")
        .env("RUSTC_BOOTSTRAP", "1");
    let help = match run_with_timeout(
        help_cmd,
        RUSTC_PROBE_TIMEOUT,
        &format!("rustc toolchain `{toolchain}` -Z help probe"),
    ) {
        Ok(output) => output,
        Err(error) => {
            eprintln!("rustc toolchain `{toolchain}` could not be probed: {error}");
            return None;
        }
    };
    let help_text = format!(
        "{}{}",
        String::from_utf8_lossy(&help.stdout),
        String::from_utf8_lossy(&help.stderr)
    );
    if !help.status.success() || !help_text.contains("llvm-plugins") {
        eprintln!("rustc toolchain `{toolchain}` does not support `-Z llvm-plugins`");
        return None;
    }

    Some(toolchain)
}

/// LLVM_VERSION 常量须与主版本及 MINOR/PATCH 自洽（防注入失效）。
#[test]
fn test_llvm_version_constants_consistent() {
    assert_eq!(
        LLVM_VERSION,
        format!("{LLVM_VERSION_MAJOR}.{LLVM_VERSION_MINOR}.{LLVM_VERSION_PATCH}"),
        "LLVM_VERSION={LLVM_VERSION:?} 与常量不一致，build.rs 注入可能失效"
    );
    assert!(
        LLVM_VERSION.starts_with(&format!("{LLVM_VERSION_MAJOR}.")),
        "LLVM_VERSION={LLVM_VERSION:?} 主版本与特性不符"
    );
}

#[test]
fn test_ir_utils_path_is_exported() {
    use llvm_pass::ir_utils;

    // 只验证公开路径与函数签名存在，不实际调用裸指针接口。
    let _ = ir_utils::may_throw as unsafe fn(*const std::ffi::c_void) -> bool;
    let _ = ir_utils::split_block
        as unsafe fn(*mut std::ffi::c_void, *mut std::ffi::c_void, &str) -> *mut std::ffi::c_void;
}

#[test]
fn test_split_parametrized_pass_name() {
    assert_eq!(split_parametrized_pass_name("bcf"), Some(("bcf", None)));
    assert_eq!(
        split_parametrized_pass_name("bcf<prob=80;loop=3>"),
        Some(("bcf", Some("prob=80;loop=3")))
    );
    assert_eq!(
        split_parametrized_pass_name("fla<>"),
        Some(("fla", Some("")))
    );

    assert_eq!(split_parametrized_pass_name(""), None);
    assert_eq!(split_parametrized_pass_name("<prob=80>"), None);
    assert_eq!(split_parametrized_pass_name("bcf<prob=80"), None);
    assert_eq!(split_parametrized_pass_name("bcf>prob=80"), None);
    assert_eq!(split_parametrized_pass_name("bcf<prob>80>"), None);
    assert_eq!(split_parametrized_pass_name("bcf<prob=80>extra>"), None);
}

#[test]
fn test_preserved_analyses_masks_and_chaining() {
    // 内置常量语义
    assert!(PreservedAnalyses::All.is_all());
    assert!(!PreservedAnalyses::All.is_none());
    assert!(PreservedAnalyses::None.is_none());
    assert!(PreservedAnalyses::PreserveCFG.is_preserved::<DominatorTreeAnalysis>());
    assert!(PreservedAnalyses::PreserveCFG.is_preserved::<PostDominatorTreeAnalysis>());
    assert!(PreservedAnalyses::PreserveCFG.is_preserved::<LoopAnalysis>());
    assert!(!PreservedAnalyses::PreserveCFG.is_preserved::<CallGraphAnalysis>());
    assert!(!PreservedAnalyses::None.is_preserved::<DominatorTreeAnalysis>());

    // 链式声明只影响指定分析
    let pa = PreservedAnalyses::None
        .preserve::<CallGraphAnalysis>()
        .preserve_function_analyses_proxy();
    assert!(pa.is_preserved::<CallGraphAnalysis>());
    assert!(!pa.is_preserved::<DominatorTreeAnalysis>());
    assert!(!pa.is_all());
    assert!(!pa.is_none());

    // All 不受链式声明影响
    assert_eq!(
        PreservedAnalyses::All.preserve::<CallGraphAnalysis>(),
        PreservedAnalyses::All
    );
    assert_eq!(
        PreservedAnalyses::All.preserve_function_analyses_proxy(),
        PreservedAnalyses::All
    );
}

static PLUGIN_DYLIB_PATH: OnceLock<PathBuf> = OnceLock::new();

fn get_plugin_dylib() -> &'static Path {
    PLUGIN_DYLIB_PATH.get_or_init(|| {
        let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        let plugin_dir = manifest_dir.join("tests/demo/plugin");
        // 按 LLVM 版本隔离构建目录，避免切换 feature 时复用旧版本缓存。
        let target_dir =
            manifest_dir.join(format!("target/test-plugin-build-llvm{LLVM_VERSION_MAJOR}"));
        let mut features = format!("llvm{LLVM_VERSION_MAJOR}");
        if cfg!(feature = "inkwell") {
            features.push_str(",inkwell");
        }
        let status = Command::new(env!("CARGO"))
            .env("RUSTUP_AUTO_INSTALL", "0")
            .arg("build")
            .arg("--manifest-path")
            .arg(plugin_dir.join("Cargo.toml"))
            .arg("--no-default-features")
            .arg("--features")
            .arg(&features)
            .arg("--target-dir")
            .arg(&target_dir)
            .status()
            .expect("Failed to invoke cargo to build demo_plugin");
        assert!(status.success(), "Failed to compile tests/demo/plugin");
        let dylib_name = format!(
            "{}demo_plugin.{}",
            env::consts::DLL_PREFIX,
            env::consts::DLL_EXTENSION
        );
        let dylib_path = target_dir.join("debug").join(dylib_name);
        assert!(
            dylib_path.exists(),
            "Plugin dylib not found at {:?}",
            dylib_path
        );
        dylib_path
    })
}

static TOOL_CACHE: OnceLock<Mutex<HashMap<String, PathBuf>>> = OnceLock::new();

/// 工具可执行且 --version 主版本匹配（opt/clang 输出均含 version <major>.）。
fn tool_matches_major(tool: &Path) -> bool {
    let Ok(output) = Command::new(tool).arg("--version").output() else {
        return false;
    };
    if !output.status.success() {
        return false;
    }
    let text = String::from_utf8_lossy(&output.stdout);
    text.contains(&format!("version {LLVM_VERSION_MAJOR}."))
}

/// 解析 LLVM 工具路径：llvm-config 同目录 → 版本化名 → 裸名，
/// 逐级校验主版本；全不匹配时回退版本化名让后续报错带名。
fn llvm_tool(base_tool: &str) -> PathBuf {
    let mut cache = TOOL_CACHE
        .get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
        .expect("tool cache mutex poisoned");
    if let Some(cached) = cache.get(base_tool) {
        return cached.clone();
    }

    let exe_suffix = std::env::consts::EXE_SUFFIX;
    let versioned = PathBuf::from(format!("{}-{LLVM_VERSION_MAJOR}{exe_suffix}", base_tool));
    let bare = PathBuf::from(format!("{base_tool}{exe_suffix}"));

    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Ok(config_path) = env::var("LLVM_CONFIG_PATH")
        && let Some(dir) = Path::new(&config_path).parent()
    {
        candidates.push(dir.join(format!("{base_tool}{exe_suffix}")));
    }
    candidates.push(versioned.clone());
    candidates.push(bare);

    let resolved = candidates
        .into_iter()
        .find(|candidate| tool_matches_major(candidate))
        .unwrap_or(versioned);
    cache.insert(base_tool.to_string(), resolved.clone());
    resolved
}

fn demo_src(file_name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/demo/src")
        .join(file_name)
}

/// 为每个并发运行的 rustc 测试分配独立输出目录，避免产物 `d.ll` 重名冲突。
fn rustc_out_dir(label: &str) -> PathBuf {
    let dir = env::temp_dir().join(format!(
        "llvm_pass_rustc_{label}_{}_{}",
        LLVM_VERSION_MAJOR,
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).expect("create rustc output directory");
    let _ = std::fs::remove_file(dir.join("d.ll"));
    dir
}

#[test]
fn test_opt_custom_pipeline_and_params() {
    let plugin = get_plugin_dylib();
    let ir_file = demo_src("c.ll");
    let opt_bin = llvm_tool("opt");

    let output = Command::new(&opt_bin)
        .arg(format!("-load-pass-plugin={}", plugin.display()))
        .arg("-passes=demo-mod,demo-mod-closure,function(demo-fn<prob=80;loop=3>,demo-fn)")
        .arg("-disable-output")
        .arg(&ir_file)
        .output()
        .unwrap_or_else(|e| panic!("Failed to execute {:?}: {}", opt_bin, e));

    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "`opt-{LLVM_VERSION_MAJOR}` failed:\n{}",
        stderr
    );

    assert!(stderr.contains("[TRACE] ModulePass::run on module="));
    assert!(stderr.contains("[TRACE] ClosureModulePass::run module="));

    assert!(!stderr.contains("FunctionPass::run func=external_decl"));

    assert!(stderr.contains("[TRACE] FunctionPass::run func=target_func_a params=prob=80;loop=3"));
    assert!(stderr.contains("[TRACE] FunctionPass::run func=target_func_b params=prob=80;loop=3"));
    assert!(stderr.contains("[TRACE] FunctionPass::run func=target_func_a params=default"));
    assert!(stderr.contains("[TRACE] FunctionPass::run func=target_func_b params=default"));
}

#[test]
fn test_analysis_invalidation() {
    let plugin = get_plugin_dylib();
    let ir_file = demo_src("c.ll");
    let opt_bin = llvm_tool("opt");

    let output = Command::new(&opt_bin)
        .arg(format!("-load-pass-plugin={}", plugin.display()))
        .arg("-passes=demo-invalidate,function(demo-invalidate-fn)")
        .arg("-disable-output")
        .arg(&ir_file)
        .output()
        .unwrap_or_else(|e| {
            panic!(
                "Failed to execute {:?} for invalidation test: {}",
                opt_bin, e
            )
        });

    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "`opt-{LLVM_VERSION_MAJOR}` invalidation pipeline failed:\n{}",
        stderr
    );
    assert!(stderr.contains("[TRACE] ModuleAnalysisInvalidation::run module="));
    assert!(stderr.contains("[TRACE] FunctionAnalysisInvalidation::run func=target_func_a"));
    assert!(stderr.contains("[TRACE] FunctionAnalysisInvalidation::run func=target_func_b"));
}

#[test]
fn test_opt_default_o2_extension_points() {
    let plugin = get_plugin_dylib();
    let ir_file = demo_src("c.ll");
    let opt_bin = llvm_tool("opt");

    let output = Command::new(&opt_bin)
        .arg(format!("-load-pass-plugin={}", plugin.display()))
        .arg("-passes=default<O2>")
        .arg("-disable-output")
        .arg(&ir_file)
        .output()
        .unwrap_or_else(|e| panic!("Failed to execute {:?} with default<O2>: {}", opt_bin, e));

    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "`opt-{LLVM_VERSION_MAJOR} -passes=default<O2>` failed:\n{}",
        stderr
    );

    assert!(stderr.contains("[TRACE] EP::PipelineStart level=O2"));
    assert!(stderr.contains("[TRACE] EP::EarlySimplification level=O2 phase=None"));
    assert!(stderr.contains("[TRACE] EP::OptimizerEarly level=O2 phase=None"));
    assert!(stderr.contains("[TRACE] EP::OptimizerLast level=O2 phase=None"));
    assert!(stderr.contains("[TRACE] EP::Peephole level=O2"));
    assert!(stderr.contains("[TRACE] EP::ScalarOptimizerLate level=O2"));

    assert!(stderr.contains("[TRACE] ClosureFunctionPass::run func=target_func_a"));
}

#[test]
fn test_ffi_panic_boundary_aborts_safely() {
    let plugin = get_plugin_dylib();
    let ir_file = demo_src("c.ll");
    let opt_bin = llvm_tool("opt");

    let output = Command::new(&opt_bin)
        .arg(format!("-load-pass-plugin={}", plugin.display()))
        .arg("-passes=demo-panic")
        .arg("-disable-output")
        .arg(&ir_file)
        .output()
        .unwrap_or_else(|e| panic!("Failed to execute {:?} for panic test: {}", opt_bin, e));

    assert!(
        !output.status.success(),
        "Process should have aborted on panic, but exited successfully"
    );

    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("[llvm-pass Fatal] Panic caught across FFI boundary"),
        "Missing fatal panic guard banner in stderr:\n{}",
        stderr
    );
    assert!(
        stderr.contains("simulated panic inside Rust pass"),
        "Missing panic payload message in stderr:\n{}",
        stderr
    );
}

#[test]
fn test_clang_c_and_cpp_with_lto_phases() {
    let plugin = get_plugin_dylib();
    let c_file = demo_src("a.c");
    let cpp_file = demo_src("b.cpp");
    let clang_bin = llvm_tool("clang");
    let clangxx_bin = llvm_tool("clang++");

    let out_c = Command::new(&clang_bin)
        .arg(format!("-fpass-plugin={}", plugin.display()))
        .arg("-O1")
        .arg("-emit-llvm")
        .arg("-S")
        .arg("-o")
        .arg("-")
        .arg(&c_file)
        .output()
        .unwrap_or_else(|e| panic!("Failed to execute {:?}: {}", clang_bin, e));

    let stderr_c = String::from_utf8_lossy(&out_c.stderr);
    assert!(
        out_c.status.success(),
        "`clang-{LLVM_VERSION_MAJOR}` failed:\n{}",
        stderr_c
    );
    assert!(stderr_c.contains("[TRACE] EP::PipelineStart level=O1"));
    assert!(stderr_c.contains("[TRACE] ClosureFunctionPass::run func=compute_c"));

    let out_cpp = Command::new(&clangxx_bin)
        .arg(format!("-fpass-plugin={}", plugin.display()))
        .arg("-Oz")
        .arg("-flto=thin")
        .arg("-c")
        .arg("-o")
        .arg(env::temp_dir().join(format!("b_thinlto_llvm{LLVM_VERSION_MAJOR}.bc")))
        .arg(&cpp_file)
        .output()
        .unwrap_or_else(|e| panic!("Failed to execute {:?}: {}", clangxx_bin, e));

    let stderr_cpp = String::from_utf8_lossy(&out_cpp.stderr);
    assert!(
        out_cpp.status.success(),
        "`clang++-{LLVM_VERSION_MAJOR}` failed:\n{}",
        stderr_cpp
    );
    // LLVM 18 / 19 的扩展点回调不携带 LTO 阶段，框架统一传 None。
    // LLVM 23 起 `-Os` / `-Oz` 不再映射为独立的 `OptimizationLevel`，
    // 而是 O2 + optsize/minsize 属性，回调收到 O2。
    if LLVM_VERSION_MAJOR >= 23 {
        assert!(stderr_cpp.contains("[TRACE] EP::OptimizerEarly level=O2 phase=ThinLTOPreLink"));
    } else if LLVM_VERSION_MAJOR >= 20 {
        assert!(stderr_cpp.contains("[TRACE] EP::OptimizerEarly level=Oz phase=ThinLTOPreLink"));
    } else {
        assert!(stderr_cpp.contains("[TRACE] EP::OptimizerEarly level=Oz phase=None"));
    }
    assert!(stderr_cpp.contains("[TRACE] ClosureFunctionPass::run func=compute_cpp"));
}

#[test]
fn test_rustc_llvm_plugin_integration() {
    // macOS + rustc 1.92 的 libLLVM 未导出 analysis key 数据符号
    //（如 LoopAnalysis::Key），属宿主限制（opt/clang 不受影响），跳过。
    if cfg!(target_os = "macos") && LLVM_VERSION_MAJOR == 21 {
        eprintln!(
            "Skipping rustc integration test on macOS/LLVM 21: \
             rustc 1.92 bundled LLVM does not export analysis key symbols"
        );
        return;
    }

    let Some(toolchain) = resolve_rustc_toolchain() else {
        eprintln!(
            "Skipping rustc integration test for LLVM {LLVM_VERSION_MAJOR}: \
             no usable toolchain (install one or set LLVM_PASS_RUSTC_TOOLCHAIN)"
        );
        return;
    };

    let plugin = get_plugin_dylib();
    let rs_file = demo_src("d.rs");
    let out_dir = rustc_out_dir("integration");
    let mut rustc = Command::new("rustc");
    rustc
        .arg(format!("+{}", toolchain))
        .env("RUSTC_BOOTSTRAP", "1")
        .arg("-Z")
        .arg(format!("llvm-plugins={}", plugin.display()))
        .arg("-C")
        .arg("opt-level=2")
        .arg("--emit=llvm-ir")
        .arg("--out-dir")
        .arg(&out_dir)
        .arg(&rs_file);
    let output = run_with_timeout(
        rustc,
        RUSTC_COMPILE_TIMEOUT,
        "rustc LLVM plugin integration compile",
    )
    .expect("Failed to execute `rustc`");

    let stderr = String::from_utf8_lossy(&output.stderr);

    assert!(output.status.success(), "`rustc` failed:\n{}", stderr);
    assert!(stderr.contains("[TRACE] EP::PipelineStart level=O2"));
    assert!(stderr.contains("[TRACE] ClosureFunctionPass::run func=compute_rust"));
}

#[test]
fn test_rustc_custom_pipeline_with_native_passes() {
    // macOS + rustc 1.92（LLVM 21）宿主导出集限制与既有 rustc 集成测试相同。
    if cfg!(target_os = "macos") && LLVM_VERSION_MAJOR == 21 {
        eprintln!("Skipping rustc custom pipeline test on macOS/LLVM 21");
        return;
    }
    let Some(toolchain) = resolve_rustc_toolchain() else {
        eprintln!(
            "Skipping rustc custom pipeline test for LLVM {LLVM_VERSION_MAJOR}: \
             no usable toolchain"
        );
        return;
    };

    let plugin = get_plugin_dylib();
    let rs_file = demo_src("d.rs");
    let out_dir = rustc_out_dir("custom_pipeline");
    let mut rustc = Command::new("rustc");
    rustc
        .arg(format!("+{toolchain}"))
        .env("RUSTC_BOOTSTRAP", "1")
        .arg("-Z")
        .arg(format!("llvm-plugins={}", plugin.display()))
        .arg("-C")
        .arg("passes=demo-always-inline-dce")
        .arg("-C")
        .arg("opt-level=2")
        .arg("--emit=llvm-ir")
        .arg("--out-dir")
        .arg(&out_dir)
        .arg(&rs_file);
    let output = run_with_timeout(
        rustc,
        RUSTC_COMPILE_TIMEOUT,
        "rustc custom pipeline compile",
    )
    .expect("Failed to execute `rustc`");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "`rustc` with custom native pass pipeline failed:\n{stderr}"
    );
    assert!(
        stderr.contains("[TRACE] EP::PipelineStart"),
        "plugin was not loaded by rustc:\n{stderr}"
    );
}

#[test]
fn test_native_llvm_passes_can_be_attached() {
    let plugin = get_plugin_dylib();
    let ir_file = demo_src("c.ll");
    let opt_bin = llvm_tool("opt");

    let output = Command::new(&opt_bin)
        .arg(format!("-load-pass-plugin={}", plugin.display()))
        .arg("-passes=demo-native-module,function(demo-native-fn)")
        .arg("-disable-output")
        .arg(&ir_file)
        .output()
        .unwrap_or_else(|e| {
            panic!(
                "Failed to execute {:?} for native pass test: {}",
                opt_bin, e
            )
        });

    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "`opt-{LLVM_VERSION_MAJOR}` native pipeline failed:\n{}",
        stderr
    );
}

#[cfg(feature = "inkwell")]
#[test]
fn test_opt_inkwell_ir_inspection_and_mutation() {
    let plugin = get_plugin_dylib();
    let ir_file = demo_src("c.ll");
    let opt_bin = llvm_tool("opt");

    let output = Command::new(&opt_bin)
        .arg(format!("-load-pass-plugin={}", plugin.display()))
        .arg("-passes=demo-inkwell-mod,function(demo-inkwell-fn)")
        .arg("-S")
        .arg(&ir_file)
        .output()
        .unwrap_or_else(|e| panic!("Failed to execute {:?} for inkwell test: {}", opt_bin, e));

    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);

    assert!(
        output.status.success(),
        "`opt-{LLVM_VERSION_MAJOR}` inkwell pipeline failed:\n{}",
        stderr
    );

    // 1. 验证 stderr 中的 Inkwell IR 读取统计信息（c.ll 中共有 3 个函数：1 个声明 + 2 个定义）
    assert!(stderr.contains("[TRACE] InkwellModule::as_inkwell fn_count=3"));
    assert!(stderr.contains("[TRACE] InkwellFunction::as_inkwell func=target_func_a bb_count=1"));
    assert!(stderr.contains("[TRACE] InkwellFunction::as_inkwell func=target_func_b bb_count=1"));

    // 2. 验证 stdout 输出的 LLVM IR 文本中包含 Inkwell 注入的全局变量与指令
    assert!(
        stdout.contains("@__inkwell_injected_global = internal global i32 1337"),
        "Missing injected global variable in output IR:\n{}",
        stdout
    );
    assert!(
        stdout.contains("%inkwell_injected_add = add i32 %x, 999"),
        "Missing injected add instruction in target_func_a:\n{}",
        stdout
    );
    assert!(
        stdout.contains("%inkwell_injected_add = add i32 %y, 999"),
        "Missing injected add instruction in target_func_b:\n{}",
        stdout
    );
}

fn run_opt_with_plugin(ir_name: &str, passes: &str, extra_args: &[&str]) -> std::process::Output {
    let plugin = get_plugin_dylib();
    let ir_file = demo_src(ir_name);
    let opt_bin = llvm_tool("opt");
    let mut command = Command::new(&opt_bin);
    command
        .arg(format!("-load-pass-plugin={}", plugin.display()))
        .arg(format!("-passes={passes}"))
        .arg("-S");
    for arg in extra_args {
        command.arg(arg);
    }
    command
        .arg(&ir_file)
        .output()
        .unwrap_or_else(|e| panic!("Failed to execute {:?} for {passes}: {e}", opt_bin))
}

#[test]
fn test_native_always_inliner_preserves_inline_asm() {
    let output = run_opt_with_plugin("native_passes.ll", "demo-always-inline", &[]);
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "`opt-{LLVM_VERSION_MAJOR}` always-inliner pipeline failed:\n{stderr}"
    );

    assert!(
        stdout.contains(
            "call i32 asm sideeffect alignstack inteldialect \"movl $$42, $0\", \"=r,r,~{dirflag},~{fpsr},~{flags}\""
        ),
        "inline asm attributes/template not preserved:\n{stdout}"
    );
    assert!(!stdout.contains("call i32 @__ollvm_anti_0"));
    assert!(!stdout.contains("define internal i32 @__ollvm_anti_0"));
    // 非 alwaysinline / noinline 函数不因 AlwaysInliner 改变调用点。
    assert!(stdout.contains("call i32 @plain_fn"));
    assert!(stdout.contains("call i32 @noinline_fn"));
    // 外部 alwaysinline 函数调用被内联，但定义保留。
    assert!(stdout.contains("define i32 @__ollvm_ext_0"));
    assert!(!stdout.contains("call i32 @__ollvm_ext_0"));
}

#[test]
fn test_native_always_inliner_flatten_semantics() {
    if LLVM_VERSION_MAJOR < 23 {
        // `flatten` 属性自 LLVM 23 才引入，旧版 IR 解析器无法识别。
        return;
    }

    let output = run_opt_with_plugin("flatten.ll", "demo-always-inline", &[]);
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "`opt-{LLVM_VERSION_MAJOR}` flatten pipeline failed:\n{stderr}"
    );
    assert!(stdout.contains("define i32 @flatten_caller"));

    // LLVM 23 起 AlwaysInlinerPass 会展开 flatten 函数体内的调用。
    assert!(
        !stdout.contains("call i32 @callee"),
        "LLVM 23 AlwaysInliner should flatten calls inside @flatten_caller:\n{stdout}"
    );
}

#[test]
fn test_native_always_inliner_global_dce_cleanup() {
    let output = run_opt_with_plugin("native_passes.ll", "demo-always-inline-dce", &[]);
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "`opt-{LLVM_VERSION_MAJOR}` always-inliner + global-dce failed:\n{stderr}"
    );

    assert!(!stdout.contains("call i32 @__ollvm_anti_0"));
    assert!(!stdout.contains("define internal i32 @__ollvm_anti_0"));
    assert!(!stdout.contains("define internal i32 @__dead_helper"));
    assert!(stdout.contains("define i32 @__ollvm_ext_0"));
    assert!(!stdout.contains("call i32 @__ollvm_ext_0"));
    assert!(stdout.contains("call i32 asm sideeffect alignstack inteldialect"));
}

#[test]
fn test_native_pass_order_semantics() {
    let good = run_opt_with_plugin("order_comdat.ll", "demo-always-inline-dce", &[]);
    let good_stdout = String::from_utf8_lossy(&good.stdout);
    let good_stderr = String::from_utf8_lossy(&good.stderr);
    assert!(
        good.status.success(),
        "`opt-{LLVM_VERSION_MAJOR}` good order failed:\n{good_stderr}"
    );
    assert!(!good_stdout.contains("define linkonce_odr i32 @__comdat_tpl"));
    assert!(!good_stdout.contains("define linkonce_odr i32 @__comdat_other"));

    let bad = run_opt_with_plugin("order_comdat.ll", "demo-dce-always-inline", &[]);
    let bad_stdout = String::from_utf8_lossy(&bad.stdout);
    let bad_stderr = String::from_utf8_lossy(&bad.stderr);
    assert!(
        bad.status.success(),
        "`opt-{LLVM_VERSION_MAJOR}` reversed order failed:\n{bad_stderr}"
    );
    // LLVM 18–23 中 AlwaysInlinerPass 自身会清理普通内部 alwaysinline 函数，
    // 这里的 comdat 组能体现 GlobalDCE 置于 AlwaysInliner 前后的顺序差异。
    assert!(bad_stdout.contains("define linkonce_odr i32 @__comdat_tpl"));
    assert!(bad_stdout.contains("define linkonce_odr i32 @__comdat_other"));
}

#[test]
fn test_native_inject_pass_and_function_attrs() {
    let injected = run_opt_with_plugin("inject.ll", "demo-inject-inline", &[]);
    let injected_stdout = String::from_utf8_lossy(&injected.stdout);
    let injected_stderr = String::from_utf8_lossy(&injected.stderr);
    assert!(
        injected.status.success(),
        "`opt-{LLVM_VERSION_MAJOR}` inject pipeline failed:\n{injected_stderr}"
    );
    assert!(!injected_stdout.contains("define i32 @__inject_tpl"));
    assert!(!injected_stdout.contains("call i32 @__inject_tpl"));
    assert!(injected_stdout.contains("add i32 %x, 1"));

    let attrs = run_opt_with_plugin("native_passes.ll", "demo-attr-roundtrip", &[]);
    let attrs_stdout = String::from_utf8_lossy(&attrs.stdout);
    let attrs_stderr = String::from_utf8_lossy(&attrs.stderr);
    assert!(
        attrs.status.success(),
        "`opt-{LLVM_VERSION_MAJOR}` attr roundtrip pipeline failed:\n{attrs_stderr}"
    );
    assert!(!attrs_stdout.contains("define internal i32 @noinline_fn"));
    assert!(!attrs_stdout.contains("call i32 @noinline_fn"));
    assert!(attrs_stdout.contains("add i32 %x, 9"));
}

#[test]
fn test_native_verifier_accepts_valid_and_rejects_invalid() {
    let valid = run_opt_with_plugin("native_passes.ll", "demo-inline-dce-verify", &[]);
    let valid_stderr = String::from_utf8_lossy(&valid.stderr);
    assert!(
        valid.status.success(),
        "`opt-{LLVM_VERSION_MAJOR}` verifier rejected valid IR:\n{valid_stderr}"
    );

    let repeated = run_opt_with_plugin("native_passes.ll", "demo-verify-repeated", &[]);
    let repeated_stderr = String::from_utf8_lossy(&repeated.stderr);
    assert!(
        repeated.status.success(),
        "`opt-{LLVM_VERSION_MAJOR}` repeated native pass failed:\n{repeated_stderr}"
    );

    let combined = run_opt_with_plugin("native_passes.ll", "demo-always-inline,verify", &[]);
    let combined_stderr = String::from_utf8_lossy(&combined.stderr);
    assert!(
        combined.status.success(),
        "`opt-{LLVM_VERSION_MAJOR}` plugin + LLVM verify pass failed:\n{combined_stderr}"
    );

    let invalid = run_opt_with_plugin(
        "native_passes.ll",
        "demo-break-attr-verify",
        &["-disable-verify"],
    );
    let invalid_stderr = String::from_utf8_lossy(&invalid.stderr);
    assert!(
        !invalid.status.success(),
        "`opt-{LLVM_VERSION_MAJOR}` verifier failed to reject invalid attributes"
    );
    assert!(
        invalid_stderr.contains("Broken module found")
            || invalid_stderr.contains("noinline and alwaysinline"),
        "missing LLVM verifier diagnostic:\n{invalid_stderr}"
    );
    assert!(
        !invalid_stderr.contains("[llvm-pass Fatal] Panic caught"),
        "verifier failure must not be reported as a Rust panic:\n{invalid_stderr}"
    );
}
