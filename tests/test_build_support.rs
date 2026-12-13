// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! 覆盖 build_support.rs 的纯函数（版本号解析与 --cxxflags 清洗）。
//! 这些函数同时被 build.rs 以 #[path] 引入，Cargo 不运行 build
//! script 内的单测，故测试放在此处执行（见 TODO.md PR1）。

#[path = "../build_support.rs"]
mod build_support;

use build_support::{parse_major_version, parse_version, sanitize_cxxflags, split_shell_words};

fn words(input: &str) -> Vec<String> {
    split_shell_words(input)
}

#[test]
fn split_plain_and_quoted() {
    assert_eq!(
        words(r#"-I"C:\Program Files\LLVM\include" -std=c++17"#),
        vec![
            "-IC:\\Program Files\\LLVM\\include".to_string(),
            "-std=c++17".to_string()
        ]
    );
    assert_eq!(
        words(r#"-DNAME="a b" -O2"#),
        vec!["-DNAME=a b".to_string(), "-O2".to_string()]
    );
    assert_eq!(
        words("-I '/opt/my llvm/include' -O2"),
        vec![
            "-I".to_string(),
            "/opt/my llvm/include".to_string(),
            "-O2".to_string()
        ]
    );
    assert_eq!(
        words(r#"-I"C:\LLVM\include\""#),
        vec!["-IC:\\LLVM\\include\"".to_string()]
    );
}

#[test]
fn split_windows_path_outside_quotes_keeps_backslashes() {
    assert_eq!(
        words(r"-I C:\Program Files\LLVM\include"),
        vec![
            "-I".to_string(),
            "C:\\Program".to_string(),
            "Files\\LLVM\\include".to_string()
        ]
    );
}

#[test]
fn sanitize_drops_include_tokens() {
    // 粘连 -I、分离 -isystem、粘连 -isystem 全部丢弃，只剩普通标志。
    assert_eq!(
        sanitize_cxxflags(
            "-I/usr/lib/llvm/include -isystem /opt/inc -isystem/opt/inc2 \
             -I/opt/inc3 -std=c++17 -D_GNU_SOURCE -fno-exceptions",
            false
        ),
        vec![
            "-std=c++17".to_string(),
            "-D_GNU_SOURCE".to_string(),
            "-fno-exceptions".to_string()
        ]
    );
    // 带引号的含空格 include 路径：整段 token 作为一个路径被丢弃。
    assert_eq!(
        sanitize_cxxflags(r#"-I"C:\Program Files\LLVM\include" -O2"#, true),
        vec!["-O2".to_string()]
    );
    // MSVC 的 /I 形态。
    assert_eq!(
        sanitize_cxxflags(r#"/I"C:\Program Files\LLVM\include" /O2"#, true),
        vec!["/O2".to_string()]
    );
}

#[test]
fn sanitize_filters_runtime_flags_only_for_msvc() {
    assert_eq!(sanitize_cxxflags("-MD -O2", true), vec!["-O2".to_string()]);
    assert_eq!(
        sanitize_cxxflags("-MD -O2", false),
        vec!["-MD".to_string(), "-O2".to_string()]
    );
    assert_eq!(
        sanitize_cxxflags("/MDd /MTd -DWIN32", true),
        vec!["-DWIN32".to_string()]
    );
    assert_eq!(sanitize_cxxflags("-MT", true), Vec::<String>::new());
}

#[test]
fn parse_version_forms() {
    assert_eq!(parse_version("23.1.6"), Some((23, 1, 6)));
    assert_eq!(parse_version("LLVM version 21.1.8"), Some((21, 1, 8)));
    assert_eq!(parse_version("21.1.8-rust-1.92.0"), Some((21, 1, 8)));
    assert_eq!(parse_version("23"), Some((23, 0, 0)));
    assert_eq!(parse_version("  19.1.7\n"), Some((19, 1, 7)));
    assert_eq!(parse_version(""), None);
    assert_eq!(parse_major_version("LLVM version 18.1.8"), Some(18));
}
