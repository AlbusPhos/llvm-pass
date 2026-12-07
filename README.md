# llvm-pass

> A framework for writing LLVM pass plugins in Rust via cxx FFI (LLVM 18-23)

[![Crates.io](https://img.shields.io/crates/v/llvm-pass?logo=rust&logoColor=white)](https://crates.io/crates/llvm-pass)
[![Docs.rs](https://img.shields.io/docsrs/llvm-pass?logo=docs.rs)](https://docs.rs/llvm-pass)
[![CI](https://img.shields.io/github/actions/workflow/status/AlbusPhos/llvm-pass/ci.yml?label=CI&logo=githubactions&logoColor=white)](https://github.com/AlbusPhos/llvm-pass/actions/workflows/ci.yml)
[![MSRV](https://img.shields.io/badge/MSRV-1.88-blue)](https://github.com/AlbusPhos/llvm-pass/blob/main/Cargo.toml)
[![Type](https://img.shields.io/badge/Type-Library-informational)](https://github.com/AlbusPhos/llvm-pass#快速开始-quick-start)
[![Downloads](https://img.shields.io/crates/d/llvm-pass?color=blue)](https://crates.io/crates/llvm-pass)
[![License](https://img.shields.io/crates/l/llvm-pass)](https://github.com/AlbusPhos/llvm-pass/blob/main/LICENSE)

---

本项目是一个面向 LLVM 18 ~ 23 的 Rust 插件开发框架。它通过 [`cxx`](https://cxx.rs/) 在 Rust 与 LLVM C++ API 之间建立一层窄桥接，使开发者可以用安全的 Rust trait 和闭包编写 Module/Function Pass，并注册到 LLVM `PassBuilder` 的各类扩展点与自定义 `-passes=` 解析流程。库同时产出 `rlib` 与 `cdylib`，既可作为依赖被插件工程引用，也可直接编译为 `opt` / `clang` / `rustc` 可加载的 Pass 插件。

LLVM 版本通过 Cargo 特性选择（`llvm18` ~ `llvm23`），默认启用 `llvm23`。构建脚本会自动查找对应版本的 `llvm-config-{version}`，也可通过环境变量 `LLVM_CONFIG_PATH` 显式指定。此外，可通过可选的 `inkwell` 特性将 `ModuleRef` / `FunctionRef` 无缝转换为 [`inkwell`](https://github.com/TheDan64/inkwell) 的安全 IR 视图。

## 快速开始 (Quick Start)

### 作为库使用 (Library)

```toml
[dependencies]
# 默认启用 llvm23
llvm-pass = "0.3"
# 或显式选择其他 LLVM 版本（必须与宿主工具链一致）
# llvm-pass = { version = "0.3", default-features = false, features = ["llvm18"] }
# llvm-pass = { version = "0.3", default-features = false, features = ["llvm23"] }
# 可选：启用 inkwell 互操作层（LLVM 版本会自动匹配，并重导出 llvm_pass::inkwell 与 llvm_pass::llvm_sys）
# llvm-pass = { version = "0.3", features = ["inkwell"] }
# llvm-pass = { version = "0.3", default-features = false, features = ["llvm21", "inkwell"] }
```

插件工程需将自身声明为 `cdylib`：

```toml
[lib]
crate-type = ["cdylib"]
```

基本用法（示例代码可编译并通过 doctest 验证；完整可运行工程见 `tests/demo/plugin`）：

```rust
use llvm_pass::*;

struct MyModulePass;

impl ModulePass for MyModulePass {
    fn run(&mut self, module: &mut ModuleRef<'_>) -> PreservedAnalyses {
        eprintln!("visiting module: {}", module.name());
        PreservedAnalyses::All
    }
}

export_llvm_plugin! {
    name: "MyPlugin",
    version: "0.1.0",
    register: |pb: &mut PassBuilder| {
        pb.register_pipeline_start_ep_callback(|mpm, level| {
            eprintln!("pipeline start: {level:?}");
            mpm.add_pass(MyModulePass);
        });
        pb.register_module_pipeline_parsing_callback(|name, mpm| {
            if name == "my-pass" {
                mpm.add_pass(MyModulePass);
                true
            } else {
                false
            }
        });
    }
}
```

`export_llvm_plugin!` 的 `name` / `version` 可省略；省略时自动使用当前 crate 的
`CARGO_PKG_NAME` / `CARGO_PKG_VERSION`，并支持尾随逗号。

### 配合 `inkwell` 操作 IR（可选）

启用 `inkwell` 特性后，无需在 `Cargo.toml` 中额外引入 `inkwell`，即可通过 `with_inkwell` 或 `as_inkwell` 安全地读写 LLVM IR（底层自动使用 `ManuallyDrop` 保护宿主编译器的模块所有权）：

```rust
use llvm_pass::*;

#[cfg(feature = "inkwell")]
fn instrument_function(func: &mut FunctionRef<'_>) -> PreservedAnalyses {
    if func.is_declaration() {
        return PreservedAnalyses::All;
    }
    func.with_inkwell(|iw_fn, ctx| {
        if let Some(entry_bb) = iw_fn.get_first_basic_block() {
            let builder = ctx.create_builder();
            builder.position_at_end(entry_bb);
            // 使用 inkwell Builder 与重导出的 llvm_pass::inkwell 类型操作 IR...
        }
    });
    PreservedAnalyses::PreserveCFG
}
```

构建并加载插件：

```bash
cargo build --release
# 以下命令中的 <ver> 必须与启用的 llvm* 特性一致（默认 23）
# 通过 opt 自定义管线加载
opt-<ver> -load-pass-plugin=./target/release/libmy_plugin.so \
  -passes='my-pass' -disable-output input.ll
# 通过 clang 在默认管线扩展点加载
clang-<ver> -fpass-plugin=./target/release/libmy_plugin.so \
  -O2 -S -emit-llvm -o input.ll input.c
# 通过 rustc（nightly）加载；工具链内部 LLVM 版本必须与插件一致
rustc +nightly-2026-06-15 -Z llvm-plugins=./target/release/libmy_plugin.so \
  -C opt-level=2 --emit=llvm-ir src.rs
```

### 使用分析管理器 (Analysis Manager)

`ModuleRef` / `FunctionRef` 已内聚对应的 `ModuleAnalysisManager` / `FunctionAnalysisManager`，可直接惰性计算或读取缓存分析：

```rust
use llvm_pass::*;

fn inspect(module: &mut ModuleRef<'_>) -> PreservedAnalyses {
    // 模块级分析：惰性计算 CallGraph
    let _cg = module.call_graph();

    // 在模块 Pass 中遍历函数，并查询函数级分析与跨层级模块分析
    module.for_each_function(|func| {
        if !func.is_declaration() {
            let dt = func.dominator_tree();
            let li = func.loop_info();
            // GlobalsAA 是 LLVM 的"永不失效"分析，可从函数级跨层级读取
            let _gaa = func.cached_module_analysis::<GlobalsAA>();
            let _has_loops = !li.is_empty();
            assert!(!dt.as_raw_ptr().is_null());
        }
    });

    PreservedAnalyses::All
}
```

> 启用 `inkwell` 特性后，可用 `DominatorTree::dominates`、`LoopInfo::loop_depth` 等方法直接查询 `inkwell` 基本块，详见 `tests/demo/plugin`。

内置分析类型与便捷入口：

| 标记类型                    | 层级             | 便捷入口                           | 结果视图            |
|:----------------------------|:-----------------|:-----------------------------------|:--------------------|
| `DominatorTreeAnalysis`     | 函数             | `FunctionRef::dominator_tree`      | `DominatorTree`     |
| `PostDominatorTreeAnalysis` | 函数             | `FunctionRef::post_dominator_tree` | `PostDominatorTree` |
| `LoopAnalysis`              | 函数             | `FunctionRef::loop_info`           | `LoopInfo`          |
| `CallGraphAnalysis`         | 模块             | `ModuleRef::call_graph`            | `CallGraph`         |
| `GlobalsAA`                 | 模块（可跨层级） | `ModuleRef::globals_aa`            | `GlobalsAAResult`   |

- `analysis::<A>()` 惰性计算或复用缓存；`cached_analysis::<A>()` 只读取已缓存结果。
- `invalidate_analyses(pa)` 立即失效指定范围，借用检查器保证不会与存活的分析结果引用重叠。
- `PreservedAnalyses` 支持链式保留声明：

```rust
use llvm_pass::*;

let pa = PreservedAnalyses::PreserveCFG
    .preserve::<DominatorTreeAnalysis>()
    .preserve::<LoopAnalysis>();
assert!(pa.is_preserved::<LoopAnalysis>());
```

- `CallGraphAnalysis` 等可失效的模块级分析只能通过 `ModuleRef` 查询；跨层级入口 `FunctionRef::cached_module_analysis` 仅适用于 LLVM 的"永不失效"模块分析（内置实现为 `GlobalsAA`），否则 LLVM 调试构建会触发 `Cached result cannot be invalidated` 断言。

## IR 扩展与原生 Pass

启用 `inkwell` 后，本框架还提供一组扩展 Trait，用于访问 `inkwell` 未封装的 LLVM 能力（token 类型、operand bundle、switch 后加 case、内联汇编、DataLayout 指针宽度等）：

```rust
use llvm_pass::*;

#[cfg(feature = "inkwell")]
fn inspect_function(func: &mut FunctionRef<'_>) {
    func.with_inkwell(|iw_fn, _ctx| {
        if let Some(entry) = iw_fn.get_first_basic_block() {
            if let Some(first) = entry.get_first_instruction() {
                // token 类型不会触发 inkwell 的 AnyTypeEnum panic
                let _is_token = first.is_token_type();
                let _has_token = first.has_token();
            }

            // 跳过 PHI / 静态 alloca 的首个指令插入点
            let _insertion = entry.first_non_phi_or_dbg_or_alloca();
        }
    });
}
```

可用的扩展 Trait：

- `AnyValueExt`：把 `BasicValueUse::get_user()` 返回的 `AnyValueEnum` 还原为 `InstructionValue`。
- `InstructionExt`：操作数分类、switch、内联汇编、`DemoteRegToStack`、`changeToUnreachable` 等。
- `BasicBlockExt`：`splitBasicBlock`、首个插入点查询。
- `GlobalValueExt` / `FunctionExt`：清空 Comdat、`dso_local`、删除函数体。
- `ModuleExt`：获取 DataLayout 对应的指针宽度整数类型。

需要直接调用 LLVM C API 时，可通过 `llvm_pass::llvm_sys` 使用与当前版本匹配的 `llvm-sys`：

```rust
#[cfg(feature = "inkwell")]
fn inspect_type(value: llvm_pass::llvm_sys::prelude::LLVMValueRef) {
    use llvm_pass::llvm_sys::core::{LLVMGetTypeKind, LLVMTypeOf};
    let _kind = unsafe { LLVMGetTypeKind(LLVMTypeOf(value)) };
}
```

> `llvm_pass::llvm_sys` 仅在启用 `inkwell` 特性时可用。请勿在下游额外声明不同 LLVM 版本的 `llvm-sys` 依赖。

原生 LLVM Pass 可直接挂载：

```rust
use llvm_pass::*;

fn register(pb: &mut PassBuilder) {
    pb.register_module_pipeline_parsing_callback(|name, mpm| {
        if name == "my-cleanup" {
            mpm.add_adce();
            mpm.add_global_dce();
            true
        } else {
            false
        }
    });

    pb.register_function_pipeline_parsing_callback(|name, fpm| {
        if name == "my-function-cleanup" {
            fpm.add_simplify_cfg();
            fpm.add_promote();
            true
        } else {
            false
        }
    });
}
```

无 `inkwell` 场景仍可使用 `llvm_pass::ir_utils` 中的 C++ 裸指针辅助函数；这些函数全部是 `unsafe` 的，调用方必须保证 LLVM 对象生命周期与类型正确。

## LLVM 版本特性 (LLVM Version Features)

| Feature          | 对应 LLVM | `PassPluginLibraryInfo` API |
|:-----------------|:----------|:----------------------------|
| `llvm18`         | 18        | v1                          |
| `llvm19`         | 19        | v1                          |
| `llvm20`         | 20        | v1                          |
| `llvm21`         | 21        | v1                          |
| `llvm22`         | 22        | v2                          |
| `llvm23`（默认） | 23        | v2                          |

- 每次构建必须且只能启用一个 `llvm*` 特性；同时启用多个或全部不启用都会得到明确的编译错误。
- 插件工程与其依赖必须选择相同的 LLVM 版本，否则无法被宿主加载。
- LLVM 18 / 19 的模块级扩展点回调不提供 LTO 阶段，此时 `LtoPhase` 恒为 `None`（表示信息不可用）。
- LLVM 23 起 `OptimizationLevel` 移除了 `Os` / `Oz`：clang 的 `-Os` / `-Oz` 会以 `O2` 加 `optsize` / `minsize` 函数属性的方式传入扩展点回调，因此回调中的 `OptLevel` 不会再出现 `Os` / `Oz`。
- 可通过 `llvm_pass::LLVM_VERSION_MAJOR` 获取当前绑定的主版本号。
- 启用可选的 `inkwell` 特性时，所选 `llvm*` 特性会自动转发至 `inkwell`（启用对应的 `no-llvm-linking` 模式以避免符号冲突），并在根模块重导出 `llvm_pass::inkwell`；请勿在下游额外声明不同 LLVM 版本的 `inkwell` 依赖，以免 Cargo 特性合并后触发冲突。

```bash
# 默认 LLVM 23
cargo build --release
# 切换到 LLVM 18
cargo build --release --no-default-features --features llvm18
# 非标准安装路径
LLVM_CONFIG_PATH=/opt/llvm-19/bin/llvm-config \
  cargo build --release --no-default-features --features llvm19
# 启用 inkwell 时，llvm-sys 还会独立查找 LLVM。
# 非标准安装路径建议同时设置对应的 LLVM_SYS_*_PREFIX：
# LLVM 18 -> 181, 19 -> 191, 20 -> 201, 21 -> 211, 22 -> 221, 23 -> 231
LLVM_CONFIG_PATH=/opt/llvm-19/bin/llvm-config \
LLVM_SYS_191_PREFIX=/opt/llvm-19 \
  cargo build --release --no-default-features --features llvm19,inkwell
```

## API 预览 (API Overview)

### 核心组件速查

| 核心入口 / 类型                                  | 角色定位         | 职责说明                                                                             |
|:-------------------------------------------------|:-----------------|:-------------------------------------------------------------------------------------|
| `export_llvm_plugin!`                            | **插件入口**     | 生成 `llvmGetPassPluginInfo`，供 `opt` / `clang` 加载                                |
| `ModulePass` / `FunctionPass`                    | **扩展契约**     | 实现此 trait 定义自定义 Pass，返回的 `PreservedAnalyses` 决定分析失效范围            |
| `ModuleRef` / `FunctionRef`                      | **IR + AM 视图** | 读取模块/函数名与裸指针，内聚 `ModuleAnalysisManager` / `FunctionAnalysisManager`    |
| `ModuleRef::analysis` / `cached_analysis`        | **分析入口**     | 惰性计算或读取缓存的模块/函数级分析；`for_each_function` 支持模块内遍历函数          |
| `DominatorTree( Analysis )` / `LoopInfo`         | **函数级分析**   | 支配树、后支配树、循环信息及其基本块查询（配合 `inkwell` 使用）                      |
| `CallGraph( Analysis )` / `GlobalsAA`            | **模块级分析**   | 调用图（仅模块级）与永不失效的全局别名分析（支持从函数级跨层级查询）                 |
| `InkwellModule` / `as_inkwell` / `with_inkwell`  | **Inkwell 桥接** | 启用 `inkwell` 特性后以 `inkwell` API 安全读写 IR（同时重导出 `llvm_pass::inkwell`） |
| `PassBuilder`                                    | **注册中心**     | 注册 6 类管线扩展点与 Module/Function 级自定义 pass 名解析                           |
| `ModulePassManager` / `FunctionPassManager`      | **Pass 容器**    | 向对应层级管线挂载 Pass                                                              |
| `PreservedAnalyses` / `OptLevel` / `LtoPhase`    | **值类型**       | 保留集合（`All` / `PreserveCFG` / `None` / `preserve::<A>()`）、优化级别与 LTO 阶段  |
| `LLVM_VERSION_MAJOR` / `LLVM_PLUGIN_API_VERSION` | **版本信息**     | 当前绑定的 LLVM 主版本号与插件 ABI 版本                                              |
| `split_parametrized_pass_name`                   | **辅助函数**     | 解析 `name<key=value;...>` 形式的参数化 pass 名                                      |

## 贡献 (Contributing)

欢迎提交 Issue 报告问题或发起 Pull Request 贡献代码！

- 提交 PR 前请确保在本地通过以下检查：

```bash
cargo fmt --all -- --check
# 注意：LLVM 版本特性互斥，--all-features 会失败；请逐版本检查。
cargo clippy --all-targets --no-default-features --features llvm23 -- -D warnings
cargo test --no-default-features --features llvm23
# 同时验证可选的 inkwell 集成
cargo clippy --all-targets --no-default-features --features llvm23,inkwell -- -D warnings
cargo test --no-default-features --features llvm23,inkwell
# 可选：用 cargo-hack 检查基础与 inkwell 特性组合（需安装 cargo-hack）
# 使用其他 LLVM 版本时，将 llvm23 与 exclude 列表同步替换。
cargo hack check --each-feature \
  --exclude-features "default,llvm18,llvm19,llvm20,llvm21,llvm22" \
  --features llvm23 --all-targets
# 安装了其他 LLVM 版本时，替换为 llvm18 / llvm19 / llvm20 / llvm21 / llvm22
```

## 变更日志 (Changelog)

版本格式：主版本号.次版本号.修订号（遵循 SemVer）。各版本的详细变更记录请查阅 [CHANGELOG.md](CHANGELOG.md)。

## 开源协议 (License)

本项目基于 [Mozilla Public License 2.0](./LICENSE) 协议开源。除非另有明确声明，您提交的任何贡献默认按同等协议条款授权。
