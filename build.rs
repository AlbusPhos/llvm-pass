// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

use std::env;
use std::path::{Path, PathBuf};
use std::process::Command;

#[path = "build_support.rs"]
mod build_support;

use build_support::{parse_major_version, parse_version, sanitize_cxxflags};

/// 校验恰好启用一个版本选择器（宿主/链接模式同大版本不可同启：
/// 双启时 llvm-sys 的 no-llvm-linking 静默优先）。
fn selected_llvm_version() -> u32 {
    let candidates = [
        (18, "llvm18", env::var_os("CARGO_FEATURE_LLVM18").is_some()),
        (
            18,
            "llvm18-link",
            env::var_os("CARGO_FEATURE_LLVM18_LINK").is_some(),
        ),
        (19, "llvm19", env::var_os("CARGO_FEATURE_LLVM19").is_some()),
        (
            19,
            "llvm19-link",
            env::var_os("CARGO_FEATURE_LLVM19_LINK").is_some(),
        ),
        (20, "llvm20", env::var_os("CARGO_FEATURE_LLVM20").is_some()),
        (
            20,
            "llvm20-link",
            env::var_os("CARGO_FEATURE_LLVM20_LINK").is_some(),
        ),
        (21, "llvm21", env::var_os("CARGO_FEATURE_LLVM21").is_some()),
        (
            21,
            "llvm21-link",
            env::var_os("CARGO_FEATURE_LLVM21_LINK").is_some(),
        ),
        (22, "llvm22", env::var_os("CARGO_FEATURE_LLVM22").is_some()),
        (
            22,
            "llvm22-link",
            env::var_os("CARGO_FEATURE_LLVM22_LINK").is_some(),
        ),
        (23, "llvm23", env::var_os("CARGO_FEATURE_LLVM23").is_some()),
        (
            23,
            "llvm23-link",
            env::var_os("CARGO_FEATURE_LLVM23_LINK").is_some(),
        ),
    ];

    let enabled: Vec<(u32, &str)> = candidates
        .into_iter()
        .filter_map(|(ver, name, on)| on.then_some((ver, name)))
        .collect();

    match enabled.as_slice() {
        [(ver, _)] => *ver,
        [] => panic!(
            "未启用任何 LLVM 版本特性。请从 llvm18、llvm19、llvm20、llvm21、llvm22、llvm23 \
             或对应的 llvm18-link、llvm19-link、llvm20-link、llvm21-link、llvm22-link、\
             llvm23-link 中恰好选择一个。"
        ),
        _ => {
            let names: Vec<&str> = enabled.iter().map(|(_, name)| *name).collect();
            panic!(
                "同时启用了多个 LLVM 版本特性 ({})。每次构建只能启用恰好一个 llvm* 或 \
                 llvm*-link 选择器（同大版本的宿主与链接模式不可同时启用）。",
                names.join(", ")
            )
        }
    }
}

fn llvm_config_version(bin: &PathBuf) -> Option<u32> {
    let output = Command::new(bin).arg("--version").output().ok()?;
    if !output.status.success() {
        return None;
    }
    parse_major_version(&String::from_utf8_lossy(&output.stdout))
}

fn llvm_config_full_version(bin: &PathBuf) -> Option<(u32, u32, u32)> {
    let output = Command::new(bin).arg("--version").output().ok()?;
    if !output.status.success() {
        return None;
    }
    parse_version(&String::from_utf8_lossy(&output.stdout))
}

/// 查找匹配主版本的 llvm-config：`LLVM_CONFIG_PATH`（不符即报错）→
/// `LLVM_SYS_<后缀>_PREFIX/bin` → PATH（版本化名称或裸名）→ 平台默认路径。
fn find_llvm_config(major_ver: u32) -> PathBuf {
    let llvm_sys_env = format!("LLVM_SYS_{}_PREFIX", major_ver * 10 + 1);
    println!("cargo:rerun-if-env-changed=LLVM_CONFIG_PATH");
    println!("cargo:rerun-if-env-changed={llvm_sys_env}");

    if let Some(custom_path) = env::var_os("LLVM_CONFIG_PATH") {
        let bin = PathBuf::from(custom_path);
        match llvm_config_version(&bin) {
            Some(ver) if ver == major_ver => return bin,
            Some(ver) => panic!(
                "LLVM_CONFIG_PATH={:?} 指向 LLVM {ver}，与启用的 llvm{major_ver} 特性不匹配。",
                bin
            ),
            None => panic!(
                "无法执行 LLVM_CONFIG_PATH={:?} 或 `--version` 调用失败。",
                bin
            ),
        }
    }

    let exe_suffix = std::env::consts::EXE_SUFFIX;
    let mut candidates: Vec<PathBuf> = Vec::new();

    if let Ok(prefix) = env::var(&llvm_sys_env)
        && !prefix.trim().is_empty()
    {
        candidates.push(
            Path::new(&prefix)
                .join("bin")
                .join(format!("llvm-config{exe_suffix}")),
        );
    }

    candidates.push(PathBuf::from(format!(
        "llvm-config-{major_ver}{exe_suffix}"
    )));
    candidates.push(PathBuf::from(format!("llvm-config{exe_suffix}")));

    // 平台默认路径，针对运行构建脚本的宿主（llvm-config 是宿主工具）。
    match std::env::consts::OS {
        "windows" => {
            if let Some(program_files) = env::var_os("ProgramFiles")
                && !program_files.is_empty()
            {
                candidates.push(
                    PathBuf::from(program_files)
                        .join("LLVM")
                        .join("bin")
                        .join("llvm-config.exe"),
                );
            }
            candidates.push(PathBuf::from(r"C:\Program Files\LLVM\bin\llvm-config.exe"));
        }
        "macos" => {
            candidates.push(PathBuf::from(format!(
                "/opt/homebrew/opt/llvm@{major_ver}/bin/llvm-config"
            )));
            candidates.push(PathBuf::from(format!(
                "/usr/local/opt/llvm@{major_ver}/bin/llvm-config"
            )));
        }
        "linux" => {
            candidates.push(PathBuf::from(format!(
                "/usr/lib/llvm-{major_ver}/bin/llvm-config"
            )));
        }
        _ => {}
    }

    for bin in &candidates {
        match llvm_config_version(bin) {
            Some(ver) if ver == major_ver => return bin.clone(),
            Some(ver) => println!(
                "cargo:warning=跳过 {:?}：版本为 {ver}，期望 {major_ver}.x",
                bin
            ),
            None => {}
        }
    }

    panic!(
        "未找到可用的 LLVM {major_ver} `llvm-config`。已依次尝试环境变量 `{llvm_sys_env}` \
         指向的前缀、PATH 中的 `llvm-config-{major_ver}` 与 `llvm-config`、平台默认路径。\
         可通过环境变量 `LLVM_CONFIG_PATH` 显式指定。注意：Windows 官方安装器版不含 \
         `llvm-config.exe`，请改用 clang+llvm 归档版（或 vcpkg/MSYS2 的 LLVM）。"
    );
}

fn run_llvm_config(bin: &PathBuf, arg: &str) -> String {
    let output = Command::new(bin)
        .arg(arg)
        .output()
        .unwrap_or_else(|e| panic!("failed to run `{:?} {}`: {e}", bin, arg));
    assert!(
        output.status.success(),
        "`{:?} {}` failed with status {}",
        bin,
        arg,
        output.status
    );
    String::from_utf8_lossy(&output.stdout).trim().to_string()
}

/// 目标是否为 MSVC ABI（`cl.exe` 与 `clang-cl.exe` 均属此类）。
/// build script 中的 `#[cfg]` 指宿主，目标一律经 `CARGO_CFG_*` 读取。
fn is_msvc_target() -> bool {
    env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc")
}

/// 目标操作系统：优先 Cargo 传入的目标值，缺失时回退到宿主常量。
fn target_os() -> String {
    env::var("CARGO_CFG_TARGET_OS").unwrap_or_else(|_| std::env::consts::OS.to_string())
}

fn main() {
    println!("cargo:rerun-if-changed=build_support.rs");
    println!("cargo:rerun-if-changed=src/lib.rs");
    println!("cargo:rerun-if-changed=cxx/shim.cpp");
    println!("cargo:rerun-if-changed=cxx/shim.h");

    // Windows 无未解析符号机制，只能链接期满足，此处不发参数。
    // 目标平台读 CARGO_CFG_TARGET_OS，保证交叉编译正确。
    match target_os().as_str() {
        "macos" => {
            println!("cargo:rustc-cdylib-link-arg=-Wl,-undefined,dynamic_lookup")
        }
        "linux" => {
            println!("cargo:rustc-cdylib-link-arg=-Wl,--unresolved-symbols=ignore-all")
        }
        _ => {}
    }

    let llvm_ver = selected_llvm_version();
    let llvm_config = find_llvm_config(llvm_ver);

    // 完整版本号（major.minor.patch）注入 Rust 侧常量，供加载期自检使用。
    let (full_major, full_minor, full_patch) = llvm_config_full_version(&llvm_config)
        .unwrap_or_else(|| panic!("无法解析 `{:?} --version` 输出为完整版本号。", llvm_config));
    assert_eq!(
        full_major, llvm_ver,
        "`{:?} --version` 主版本与启用特性不一致。",
        llvm_config
    );
    println!("cargo:rustc-env=LLVM_PASS_LLVM_VERSION={full_major}.{full_minor}.{full_patch}");

    let libdir = run_llvm_config(&llvm_config, "--libdir");

    // 集成测试会直接调用 LLVM C API（IR 扩展测试）。库本身保持
    // `no-llvm-linking`，仅给测试可执行文件链接共享 libLLVM，避免把
    // LLVM 符号强行链接进插件 cdylib。该步骤是 best-effort：某些 LLVM
    // 发行版只提供静态库，不应因此影响正常库构建。
    if env::var("CARGO_CFG_TARGET_FAMILY").as_deref() == Ok("unix") {
        println!("cargo:rustc-link-arg-tests=-L{libdir}");
        println!("cargo:rustc-link-arg-tests=-Wl,-rpath,{libdir}");
        match Command::new(&llvm_config)
            .args(["--link-shared", "--libs", "core"])
            .output()
        {
            Ok(output) if output.status.success() => {
                for flag in String::from_utf8_lossy(&output.stdout).split_whitespace() {
                    println!("cargo:rustc-link-arg-tests={flag}");
                }
            }
            Ok(_) => println!(
                "cargo:warning=`{:?} --link-shared --libs` failed; IR extension integration tests may need manual LLVM linking",
                llvm_config
            ),
            Err(error) => {
                println!("cargo:warning=failed to query LLVM shared libraries for tests: {error}")
            }
        }
    }

    let includedir = run_llvm_config(&llvm_config, "--includedir");
    let cflags = run_llvm_config(&llvm_config, "--cxxflags");

    let mut builder = cxx_build::bridge("src/lib.rs");
    builder.file("cxx/shim.cpp").include(".").include("cxx");

    let is_msvc = is_msvc_target();

    // include 仅由 --includedir 单值提供（空格安全）；MSVC 用
    // include() 输出 /I，其余平台保留 -isystem 抑制头文件警告。
    if !includedir.is_empty() {
        if is_msvc {
            builder.include(&includedir);
        } else {
            builder.flag("-isystem").flag(&includedir);
        }
    }

    // include token 已单源提供，此处透传清洗后的其余标志。
    for flag in sanitize_cxxflags(&cflags, is_msvc) {
        builder.flag(flag);
    }

    // 向 C++ 侧注入预期主版本号，供 shim.cpp 做编译期一致性校验。
    builder.define(
        "LLVM_PASS_EXPECTED_LLVM_MAJOR",
        Some(llvm_ver.to_string().as_str()),
    );

    builder.compile("llvm_pass");
}
