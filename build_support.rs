// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! build.rs 与集成测试共享的纯函数：版本解析与 --cxxflags 清洗。
//! Cargo 不运行 build script 单测，故测试经 tests/test_build_support.rs。

/// 取点分段开头的连续数字，容忍其后后缀（如 8-rust-1.92.0 的 8）。
pub fn parse_version_component_prefix(segment: &str) -> Option<u32> {
    let digits: String = segment.chars().take_while(|c| c.is_ascii_digit()).collect();
    if digits.is_empty() {
        None
    } else {
        digits.parse().ok()
    }
}

/// 解析完整版本三元组，兼容 LLVM version 前缀，缺失段补 0。
pub fn parse_version(version: &str) -> Option<(u32, u32, u32)> {
    let version = version.trim();
    let version = version.strip_prefix("LLVM version ").unwrap_or(version);
    let version = version.trim();

    let mut parts = [0u32; 3];
    let mut count = 0usize;
    for segment in version.split('.') {
        if count >= parts.len() {
            break;
        }
        match parse_version_component_prefix(segment) {
            Some(value) => {
                parts[count] = value;
                count += 1;
            }
            None => break,
        }
    }
    if count == 0 {
        None
    } else {
        Some((parts[0], parts[1], parts[2]))
    }
}

/// 解析 `llvm-config --version` 输出的主版本号。
pub fn parse_major_version(version: &str) -> Option<u32> {
    parse_version(version).map(|(major, _, _)| major)
}

/// 尊重单/双引号分词；双引号内反斜杠仅转义引号与反斜杠，
/// 外层仅转义空白与引号，其余作字面量（保全 Windows 路径）。
pub fn split_shell_words(input: &str) -> Vec<String> {
    #[derive(PartialEq)]
    enum State {
        Outside,
        Single,
        Double,
    }

    let mut words = Vec::new();
    let mut current = String::new();
    let mut started = false;
    let mut state = State::Outside;
    let mut chars = input.chars().peekable();

    while let Some(ch) = chars.next() {
        match state {
            State::Outside => match ch {
                c if c.is_whitespace() => {
                    if started {
                        words.push(std::mem::take(&mut current));
                        started = false;
                    }
                }
                '\'' => {
                    state = State::Single;
                    started = true;
                }
                '"' => {
                    state = State::Double;
                    started = true;
                }
                '\\' => {
                    started = true;
                    match chars.peek() {
                        Some(&next) if next.is_whitespace() || next == '\'' || next == '"' => {
                            current.push(chars.next().expect("peeked char"));
                        }
                        _ => current.push('\\'),
                    }
                }
                _ => {
                    started = true;
                    current.push(ch);
                }
            },
            State::Single => match ch {
                '\'' => state = State::Outside,
                _ => current.push(ch),
            },
            State::Double => match ch {
                '"' => state = State::Outside,
                '\\' => match chars.peek() {
                    Some(&next) if next == '"' || next == '\\' => {
                        current.push(chars.next().expect("peeked char"));
                    }
                    _ => current.push('\\'),
                },
                _ => current.push(ch),
            },
        }
    }
    if started {
        words.push(current);
    }
    words
}

/// 粘连形态 include token（如 -I/path）；分离形态连同下一 token 跳过。
pub fn is_attached_include_token(token: &str) -> bool {
    let rest = token
        .strip_prefix("-isystem")
        .or_else(|| token.strip_prefix("-I"))
        .or_else(|| token.strip_prefix("/I"));
    matches!(rest, Some(rest) if !rest.is_empty())
}

/// MSVC 运行时标志（-MD/-MT 家族）；仅 MSVC 目标过滤（GNU 的 -MD 语义不同）。
pub fn is_msvc_runtime_flag(token: &str) -> bool {
    let Some(body) = token.strip_prefix('-').or_else(|| token.strip_prefix('/')) else {
        return false;
    };
    ["MD", "MDd", "MT", "MTd"]
        .iter()
        .any(|flag| body.eq_ignore_ascii_case(flag))
}

/// 清洗 --cxxflags：丢弃全部 include token（主路径由 --includedir
/// 单值提供），MSVC 目标另丢弃运行时标志。
pub fn sanitize_cxxflags(cflags: &str, is_msvc: bool) -> Vec<String> {
    let mut sanitized = Vec::new();
    let mut iter = split_shell_words(cflags).into_iter();
    while let Some(token) = iter.next() {
        if token == "-I" || token == "-isystem" || token == "/I" {
            // 分离形态：连同其后的路径 token 一并跳过。
            let _ = iter.next();
            continue;
        }
        if is_attached_include_token(&token) {
            continue;
        }
        if is_msvc && is_msvc_runtime_flag(&token) {
            continue;
        }
        sanitized.push(token);
    }
    sanitized
}
