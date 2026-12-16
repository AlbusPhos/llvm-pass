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

LLVM 版本通过 Cargo 特性选择（`llvm18` ~ `llvm23`），默认启用 `llvm23`。构建脚本会自动查找对应版本的 `llvm-config`：优先使用 `LLVM_CONFIG_PATH`（显式指定但版本不符会直接报错），否则依次尝试 `LLVM_SYS_<后缀>_PREFIX/bin/llvm-config`、PATH 中的 `llvm-config-<ver>` 与 `llvm-config`，以及平台默认路径。此外，可通过可选的 `inkwell` 特性将 `ModuleRef` / `FunctionRef` 无缝转换为 [`inkwell`](https://github.com/TheDan64/inkwell) 的安全 IR 视图。

## 快速开始 (Quick Start)

### 作为库使用 (Library)

```toml
[dependencies]
# 默认启用 llvm23
llvm-pass = "0.4"
# 或显式选择其他 LLVM 版本（必须与宿主工具链一致）
# llvm-pass = { version = "0.4", default-features = false, features = ["llvm18"] }
# llvm-pass = { version = "0.4", default-features = false, features = ["llvm23"] }
# 可选：启用 inkwell 互操作层（LLVM 版本会自动匹配，并重导出 llvm_pass::inkwell 与 llvm_pass::llvm_sys）
# llvm-pass = { version = "0.4", features = ["inkwell"] }
# llvm-pass = { version = "0.4", default-features = false, features = ["llvm21", "inkwell"] }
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

启用 `inkwell` 特性后，无需在 `Cargo.toml` 中额外引入 `inkwell`，即可通过 `with_inkwell` 或 `as_inkwell` 安全地读写 LLVM IR（`ModuleRef::as_inkwell` 返回的 `InkwellModule` 底层使用 `ManuallyDrop` 保护宿主编译器的模块所有权）：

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
# 将 <nightly-date> 替换为使用目标 LLVM 版本的 nightly 日期（可用 rustc -vV 核对）
rustc +nightly-<nightly-date> -Z llvm-plugins=./target/release/libmy_plugin.so \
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

- `AnyValueExt`：`as_instruction_value` 把 `BasicValueUse::get_user()` 返回的 `AnyValueEnum` 还原为 `InstructionValue`。
- `InstructionExt`：操作数分类、switch、内联汇编、`demote_reg_to_stack` / `demote_phi_to_stack`、`change_to_unreachable`、后继操作等。
- `BasicBlockExt`：`split_at`、`first_insertion_pt`、`first_non_phi_or_dbg_or_alloca`。
- `GlobalValueExt` / `FunctionExt`：清空 Comdat、`set_dso_local`、删除函数体，`FunctionExt` 还提供 `get_first_use`。
- `ModuleExt`：`intptr_type` 获取 DataLayout 对应的指针宽度整数类型。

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
    pb.register_module_pipeline_parsing_callback(|name, mpm| match name {
        "my-cleanup" => {
            mpm.add_adce();
            mpm.add_global_dce();
            true
        }
        "anti-disassembly" | "ad" => {
            mpm.add_pass(|m: &mut ModuleRef<'_>| {
                let _ = m.name();
                PreservedAnalyses::None
            });
            mpm.add_always_inliner();
            mpm.add_global_dce();
            true
        }
        "debug-verify" => {
            mpm.add_verifier();
            true
        }
        _ => false,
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

原生 Pass 方法与自定义 `add_pass` 都按调用顺序立即追加到同一个管线，不会重排或延迟：

- `add_always_inliner()` 封装 `AlwaysInlinerPass`，按 LLVM 原生规则处理目标：LLVM 18–22 内联带 `alwaysinline` 属性的函数；LLVM 23（新增 `flatten` 属性）还会展开带 `flatten` 属性函数体内的调用（`flatten` 作用于调用者，而不是将该函数本身内联到调用点）；它不等价于完整优化内联器。内联复用 LLVM `InlineFunction`，会保留调用指令属性（例如内联汇编的 `sideeffect`、`alignstack`、`inteldialect` 与约束字符串）、返回值类型及调试信息元数据。`AlwaysInlinerPass` 会清理部分已无引用的内部定义，comdat 等场景残留的死定义仍需配合 `add_global_dce()` 清理。
- `add_global_dce()` 封装 `GlobalDCEPass`，清理不可达的全局值，包括无引用的 internal 定义以及可丢弃链接性定义（如 comdat / linkonce 函数与全局变量）；external 定义（例如未 internalize 的模板函数）不会被自动删除，下游需要先将模板函数设为 `internal` 等内部链接性。
- `add_verifier()` 封装 `VerifierPass`，保持 LLVM 默认行为（`FatalErrors = true`）：IR 非法时打印 LLVM 诊断并以进程级错误终止，不会转成 Rust panic。通常只在测试/调试管线中使用，用于捕获前置 Pass 生成的非法 IR，会增加编译期校验成本；与 `-passes=ad,verify` 中的 LLVM 内建 `verify` 一样可组合。函数同时带有 `alwaysinline` 与 `noinline` 等冲突属性时，verifier 会报告属性不兼容错误。

`FunctionRef` 提供不依赖 `inkwell` 特性的属性与链接性辅助方法，便于下游在注入模板函数时完成 internalize 与属性设置：

```rust
use llvm_pass::*;

fn prepare_template(func: &mut FunctionRef<'_>) {
    func.set_internal_linkage();
    assert!(func.is_internal_linkage());
    func.clear_noinline();
    func.set_alwaysinline();
    assert!(func.has_enum_attribute("alwaysinline"));
    let _ = func.add_enum_attribute("cold", 0);
    let _ = func.remove_attribute("cold");
}
```

`add_enum_attribute` / `remove_attribute` / `has_enum_attribute` 只识别 LLVM 已知枚举属性名：未知名称下 `add_enum_attribute` / `remove_attribute` 返回 `false` 且不修改 IR，`has_enum_attribute` 返回 `false`；`set_alwaysinline()` 不会自动移除 `noinline`，调用方应先调用 `clear_noinline()`。修改函数属性或 IR 后，Pass 应返回合适的 [`PreservedAnalyses`]。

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

每个 `llvmXX` 都有对应的链接模式选择器 `llvmXX-link`（同大版本、同插件 API；启用 `inkwell` 时区别在于是否经 `inkwell`/`llvm-sys` 链接 LLVM 库，不启用 `inkwell` 时两者对 shim 本身没有区别，详见下方“链接模式”小节）。

- 每次构建必须且只能启用一个版本选择器（`llvmXX` 或 `llvmXX-link`）；同大版本的两种模式不可同时启用，同时启用多个或全部不启用都会在构建期得到明确错误。
- 插件工程与其依赖必须选择相同的 LLVM 版本，否则无法被宿主加载。注意，仅主版本一致并不够：插件须与宿主（`opt` / `clang` / `rustc`）按**相同点版本、同一发行版**构建。不同发行版对 C++ 符号的导出集并不一致（例如 macOS 上 rustc 1.92 自带的 LLVM 未导出部分分析 key 符号），即使主版本相同也可能在加载期报 `symbol not found`。构建前可用 `llvm-config --version`、`opt --version`、`rustc -vV`（查看 `LLVM version:` 行）三方核对版本一致。
- 插件入口（`llvmGetPassPluginInfo`）会在插件加载时调用宿主的 `LLVMGetVersion` 做运行时自检：主版本不一致时打印双方版本并终止进程，次版本不一致时打印警告。该自检只能覆盖“符号恰好能解析”的情形；跨大版本或跨发行版加载时若先出现符号缺失错误，应以构建期三方版本核对为准。
- LLVM 18 / 19 下带 LTO 阶段参数的回调（早期简化、优化器早期/末尾）不提供该阶段，此时 `LtoPhase` 恒为 `None`（表示信息不可用）；`PipelineStart` 回调在所有版本都只接收优化级别。
- LLVM 23 起 `OptimizationLevel` 移除了 `Os` / `Oz`：clang 的 `-Os` / `-Oz` 会以 `O2` 加 `optsize` / `minsize` 函数属性的方式传入扩展点回调，因此回调中的 `OptLevel` 不会再出现 `Os` / `Oz`（枚举变体保留用于跨版本 API 兼容）。
- 可通过 `llvm_pass::LLVM_VERSION_MAJOR` 获取当前绑定的主版本号；`llvm_pass::LLVM_VERSION`、`LLVM_VERSION_MINOR`、`LLVM_VERSION_PATCH` 提供构建期 `llvm-config` 报告的完整版本三元组。
- 启用可选的 `inkwell` 特性时，所选版本选择器会自动转发至 `inkwell`：宿主模式（`llvmXX`）启用对应的 `no-llvm-linking`（符号由宿主进程提供），链接模式（`llvmXX-link`）启用普通链接（llvm-sys 正常链接），并在根模块重导出 `llvm_pass::inkwell` 与 `llvm_pass::llvm_sys`；请勿在下游额外声明不同 LLVM 版本的 `inkwell` 依赖，以免 Cargo 特性合并后触发冲突。
- inkwell 集成默认不启用任何 target init 函数（`LLVMInitialize*`），部分 LLVM 发行版并未构建全部 target，无条件启用会导致链接失败。如确实需要跨 target 的 init API，显式启用 `inkwell-target-all` 特性（该特性隐含 `inkwell`）。若最终二进制仍提示缺失某个 `LLVMInitialize*目标符号`，多半是依赖图中的其它 crate 统一化带入了 `inkwell/target-all`，可用 `cargo tree -f "{p} {f}" -i inkwell --prefix none` 或 `cargo tree -e features -i inkwell --prefix none` 排查来源并在该 crate 侧关闭其默认 features。

### 链接模式 (Link Modes)

| 模式 | 选择器示例 | 启用 inkwell 时的转发 | 适用场景 |
|:--|:--|:--|:--|
| 宿主模式（默认） | `llvm23` | `inkwell/llvm23-1-no-llvm-linking`：不链接 LLVM，符号由宿主进程在插件加载时提供 | Linux/macOS 上构建供 `opt`/`clang`/`rustc` 加载的插件 |
| 链接模式 | `llvm23-link` | `inkwell/llvm23-1`：llvm-sys 按普通链接行为拉入 LLVM 库（默认偏好静态） | Windows 等无宿主符号绑定机制的平台；把 LLVM 静态内嵌到同一二进制的自托管程序 |

- 链接模式仅经 inkwell/llvm-sys 生效：不启用 `inkwell` 时两种模式对 shim 本身没有区别（C++ 符号始终依赖宿主或最终链接提供）。
- **双实例风险**：链接模式把 LLVM 链入插件后，插件内的 LLVM 与宿主进程内的 LLVM 是两个独立实例，`AnalysisKey` 等静态标识的地址不一致，分析查询可能失效或触发断言，并有跨实例对象所有权风险。链接模式主要面向 Windows 及自托管（同一二进制同时链接同一套 LLVM 库）场景，Linux/macOS 的宿主加载插件请使用默认宿主模式。
- Linux 静态链接前置条件：发行版须提供完整的静态组件库（Debian/Ubuntu 的 Polly 被拆包，需要额外安装 `libpolly-<ver>-dev`）；静态组件引用的 libffi 符号（`ffi_call` 等）须由最终二进制自行链接（本 crate 刻意保留 inkwell 的 `no-libffi-linking`），可通过最终 crate build.rs 发出 `cargo:rustc-link-lib=ffi` 或 `RUSTFLAGS="-l ffi"` 补齐。
- 每个大版本各有宿主与链接两种选择器（`llvm18`/`llvm18-link` … `llvm23`/`llvm23-link`），每次构建恰好启用一个；同时启用同大版本的两种模式会在构建脚本阶段被明确拒绝——Cargo feature 无法表达互斥，且 llvm-sys 在 `no-llvm-linking` 与链接偏好并存时会静默优先前者。

```bash
# 默认 LLVM 23
cargo build --release
# 切换到 LLVM 18
cargo build --release --no-default-features --features llvm18
# 链接模式（Windows / 静态内嵌场景；需要完整的静态组件库，见上方说明）
cargo build --release --no-default-features --features llvm23-link,inkwell
# 需要 inkwell 的全部 target init API（隐含 inkwell）
cargo build --release --no-default-features --features llvm23,inkwell-target-all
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

Windows：官方安装器版 LLVM **不包含** `llvm-config.exe`，只有 `clang+llvm-*-x86_64-pc-windows-msvc.tar.xz` 归档版包含，请改用归档版、vcpkg 或 MSYS2 的 LLVM，并通过 `LLVM_CONFIG_PATH` 或 `LLVM_SYS_<后缀>_PREFIX` 指向它。MSVC 目标下头文件经 `/I` 包含，不再需要编译器包装器。

Windows 的 DLL 未解析符号必须在链接期由导入库满足，无法像 Linux/macOS 那样借用宿主符号；官方归档只有 LLVM-C 共享库与导入库、没有 C++ 组件 DLL，宿主加载型插件不可行。可行形态是链接模式静态内嵌（CI 已以 LLVM 21 归档验证，代价见上方双实例风险）。另注意 LLVM 23.1.7 归档的 `--system-libs` 烘焙了构建机 `S:` 路径，当前 llvm-sys 231.x 会因此报错，Windows + LLVM 23 链接模式暂不可用，请用 LLVM 21 归档。

## API 预览 (API Overview)

### 核心组件速查

| 核心入口 / 类型                                  | 角色定位         | 职责说明                                                                             |
|:-------------------------------------------------|:-----------------|:-------------------------------------------------------------------------------------|
| `export_llvm_plugin!`                            | **插件入口**     | 生成 `llvmGetPassPluginInfo`，供 `opt` / `clang` / `rustc` 加载                       |
| `ModulePass` / `FunctionPass`                    | **扩展契约**     | 实现此 trait 定义自定义 Pass，返回的 `PreservedAnalyses` 决定分析失效范围            |
| `ModuleRef` / `FunctionRef`                      | **IR + AM 视图** | 读取模块/函数名与裸指针，内聚 `ModuleAnalysisManager` / `FunctionAnalysisManager`    |
| `ModuleRef::analysis` / `cached_analysis`        | **分析入口**     | 惰性计算或读取缓存的模块/函数级分析；`for_each_function` 支持模块内遍历函数          |
| `DominatorTree( Analysis )` / `LoopInfo`         | **函数级分析**   | 支配树、后支配树、循环信息；基本块查询方法（`dominates` / `loop_depth` 等）需配合 `inkwell` 使用 |
| `CallGraph( Analysis )` / `GlobalsAA`            | **模块级分析**   | 调用图（仅模块级）与永不失效的全局别名分析（支持从函数级跨层级查询）                 |
| `InkwellModule` / `as_inkwell` / `with_inkwell`  | **Inkwell 桥接** | 启用 `inkwell` 特性后以 `inkwell` API 安全读写 IR（同时重导出 `llvm_pass::inkwell` 与 `llvm_pass::llvm_sys`） |
| `PassBuilder`                                    | **注册中心**     | 注册 6 类管线扩展点与 Module/Function 级自定义 pass 名解析                           |
| `ModulePassManager` / `FunctionPassManager`      | **Pass 容器**    | 挂载 Pass；`ModulePassManager` 支持 `add_adce` / `add_always_inliner` / `add_global_dce` / `add_verifier`，`FunctionPassManager` 支持 `add_adce` / `add_simplify_cfg` / `add_promote` |
| `FunctionRef::set_alwaysinline` 等属性辅助        | **IR 修改辅助**  | 枚举属性增删查、清除 `noinline`、设置 `internal` 链接（不依赖 `inkwell` 特性）       |
| `PreservedAnalyses` / `OptLevel` / `LtoPhase`    | **值类型**       | 保留集合（`All` / `PreserveCFG` / `None` / `preserve::<A>()` / `preserve_function_analyses_proxy()`）、优化级别与 LTO 阶段 |
| `LLVM_VERSION_MAJOR` / `LLVM_VERSION_MINOR` / `LLVM_VERSION_PATCH` / `LLVM_VERSION` / `LLVM_PLUGIN_API_VERSION` | **版本信息** | 当前绑定的 LLVM 主版本号、完整版本三元组与插件 ABI 版本                              |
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
# 同时验证链接模式（静态组件不完整时至少保证 cargo check 通过；
# 完整测试需补齐静态库前置条件，见“链接模式”小节）
cargo clippy --all-targets --no-default-features --features llvm23-link,inkwell -- -D warnings
# 可选：用 cargo-hack 检查特性组合（需安装 cargo-hack）
# llvm*-link 选择器在本机以 llvm23 为基线时整组排除，由链接模式单独验证；
# 使用其他 LLVM 版本时，将 llvm23 与 exclude 列表同步替换。
cargo hack check --each-feature \
  --exclude-features "default,llvm18,llvm19,llvm20,llvm21,llvm22,llvm18-link,llvm19-link,llvm20-link,llvm21-link,llvm22-link,llvm23-link" \
  --features llvm23 --all-targets --locked
# 安装了其他 LLVM 版本时，替换为 llvm18 / llvm19 / llvm20 / llvm21 / llvm22
```

## 变更日志 (Changelog)

版本格式：主版本号.次版本号.修订号（遵循 SemVer）。各版本的详细变更记录请查阅 [CHANGELOG.md](CHANGELOG.md)。

## 开源协议 (License)

本项目基于 [Mozilla Public License 2.0](./LICENSE) 协议开源。除非另有明确声明，您提交的任何贡献默认按同等协议条款授权。
