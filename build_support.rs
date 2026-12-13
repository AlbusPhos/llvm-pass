// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! build.rs 与集成测试共享的纯函数：版本号解析与 `--cxxflags` 清洗。
//!
//! Cargo 当前不运行 build script 内的 `#[cfg(test)]` 单测，因此把
//! 无副作用的解析逻辑抽到本模块：`build.rs` 通过 `#[path]` 引入，
//! `tests/test_build_support.rs` 以同样方式引入并覆盖测试。
//! 本模块禁止依赖 `cxx_build`/`cc` 等构建期 crate，保持两处可复用。

/// 解析版本号字符串中的单个点分段：取开头的连续数字，容忍其后的后缀
/// （例如 `8-rust-1.92.0` 的 `21.1.8-rust-1.92.0` 中 patch 段的尾巴）。
pub fn parse_version_component_prefix(segment: &str) -> Option<u32> {
    let digits: String = segment.chars().take_while(|c| c.is_ascii_digit()).collect();
    if digits.is_empty() {
        None
    } else {
        digits.parse().ok()
    }
}

/// 解析 `llvm-config --version` 输出的完整三元组版本号，兼容 `18.1.8` 与
/// `LLVM version 18.1.8` 两种形式；缺失的 minor/patch 按 0 补齐。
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

/// 按空白切分命令行字符串，尊重单/双引号：
/// - 引号内的空白不切分，引号本身不保留在结果中；
/// - 双引号内反斜杠仅在跟随 `"` 或 `\` 时转义，其余反斜杠作字面量
///   （保全 `C:\Program Files\...` 这类 Windows 路径）；
/// - 引号外反斜杠仅在跟随空白或引号时转义，否则作字面量。
///
/// 未闭合引号按已读内容成词（best-effort，llvm-config 输出损坏时）。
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

/// 是否为粘连形态的 include 路径 token（如 `-I/path`、`/I/path`、`-isystem/path`）。
/// 分离形态（token 本身恰为 `-I`/`-isystem`/`/I`）由调用方连同下一 token 一并跳过。
pub fn is_attached_include_token(token: &str) -> bool {
    let rest = token
        .strip_prefix("-isystem")
        .or_else(|| token.strip_prefix("-I"))
        .or_else(|| token.strip_prefix("/I"));
    matches!(rest, Some(rest) if !rest.is_empty())
}

/// 是否为 MSVC 运行时库选择标志（`-MD`/`/MDd` 等，大小写不敏感）。
/// 仅应在 MSVC 目标下过滤：GNU 工具链的 `-MD` 是依赖生成开关，语义完全不同。
pub fn is_msvc_runtime_flag(token: &str) -> bool {
    let Some(body) = token.strip_prefix('-').or_else(|| token.strip_prefix('/')) else {
        return false;
    };
    ["MD", "MDd", "MT", "MTd"]
        .iter()
        .any(|flag| body.eq_ignore_ascii_case(flag))
}

/// 清洗 `llvm-config --cxxflags` 后的待透传标志列表：
/// - 全部 include 形态 token 一律丢弃（主 include 目录由 `--includedir`
///   单值提供，含空格路径也不会被分词截断）；
/// - MSVC 目标下额外丢弃运行时库标志，CRT 选择权交给 cc 默认与用户设置。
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
