# TODO：Windows/macOS 可移植性与链接模式修复计划

> 状态：PR1–PR5 已完成（2026-12-13）。PR4 平台冒烟 CI 全绿（Windows 21 link 模式静态链接验证通过、Windows 23 因归档打包缺陷收窄为 check/clippy、macOS 21/23 完整测试通过）；PR5 spike 结论为 Windows 宿主加载不可行（见 PR5 节）。剩余仅发布决策（版本号 0.4.0）与后续版本规划。
>
> 编写日期：2026-12-13
>
> 基准版本：llvm-pass `v0.3.2`（`283325a`，与 `main` 的 `build.rs` 经 md5 核对完全一致）
>
> 触发来源：下游项目 Albedollvm 的三平台 CI 矩阵（Linux/macOS/Windows × LLVM 21–23，见下游 `.github/workflows/ci.yml`）首次在 Windows/macOS 上构建 llvm-pass 时暴露的问题清单（下文编号 D1–D10），以及在本地复核报告过程中额外确认的 2 个相邻问题（A1、A2）。
>
> 关联版本：inkwell 0.11.0、llvm-sys 211.1.2（LLVM 21 系）、cc 1.11.2、cxx-build 1.0.205。

---

## 1. 总览与结论

下游报告的归因经逐条核对后基本准确，结论如下：

| 编号 | 问题 | 性质 | 严重程度 | 计划归属 |
|:--|:--|:--|:--|:--|
| D1 | `-isystem` 无条件硬编码，MSVC/clang-cl 拒绝 | 真缺陷 | 高（Windows 编译直接失败） | PR1 |
| D2 | Windows 无 cdylib 未解析符号处理 | 设计缺口（原理性限制） | 高（Windows 宿主加载不可行） | PR3（链接模式）+ PR5（spike） |
| D3 | `--cxxflags` 原样透传（`-MD` 与静态库冲突、路径空格截断） | 真缺陷 | 中高 | PR1 |
| D4 | `llvm-config` 查找候选全为 Unix 布局 | 真缺陷 | 中 | PR1 |
| D5 | 强制 `target-all`，引用官方 Windows 归档未构建的 55 个符号 | 真缺陷（feature 解耦） | 中 | PR3 |
| D6 | 强制 `no-llvm-linking`，无链接模式可选 | 设计缺口 | 中 | PR3 |
| D7 | 只校验主版本号，`CFGAnalyses::SetKey` 符号在 macOS 宿主不可见导致加载失败 | 真缺陷（校验不足 + 符号面过宽） | 中 | PR2 |
| D8 | 测试用链接仅 Unix 且仅 `--libs core` | 真缺陷（小） | 低中 | PR4/PR5（依赖 D2/D6 的结论） |
| D9 | 上游 CI 只有 Ubuntu，Windows/macOS 从未被构建 | 流程缺陷（D1–D8 的总根因） | 高 | PR4 |
| D10 | `rustc-cdylib-link-arg` 在依赖中的传播性存疑 | **经实测不成立**（见 §3.10） | 无（仅需文档化） | PR4 附带验证 |
| A1 | `build.rs` 用 `#[cfg(target_os)]` 判断目标平台（实际指宿主） | 相邻真缺陷 | 低（交叉编译时出错） | PR1 |
| A2 | 测试 harness 假设 `opt-<major>` 工具名存在于 PATH | 相邻缺陷 | 低中（Windows/macOS 必需绕行） | PR4 |

因果链（为什么这么多问题集中爆发）：

```text
D9（仅 Ubuntu CI）
 ├─→ D1 / D3 / D4 从未在 Windows/macOS 上被构建触发
 └─→ D2（Windows 无宿主符号绑定机制）+ D6（无链接模式可选）
      └─→ 下游被迫静态链入 LLVM 副本（下游 setup-llvm/action.yml:217-293）
           ├─→ D5 放大：target-all 的 55 个未构建 target 符号需空桩补齐
           └─→ 双实例：AnalysisKey 地址不一致 + CRT 堆不一致 → STATUS_HEAP_CORRUPTION
D7（macOS）：Homebrew LLVM 21.1.8 构建的插件加载进 rustc 1.92（LLVM 21.1.0 系）→ CFGAnalyses::SetKey 缺失
```

### 1.1 发行节奏总览

| 阶段 | 内容 | 建议版本 | 破坏性 |
|:--|:--|:--|:--|
| PR1 + PR2 | build.rs 可移植性（D1/D3/D4/A1）、版本稳健性（D7） | **0.3.3** | 无（D7 的 PreserveCFG 语义收窄与现有文档宣称一致，CHANGELOG 注明即可） |
| PR3 | feature 解耦（D5/D6） | **0.4.0** | 有：移除隐含的 `target-all`、新增 `*-link` feature，附迁移说明 |
| PR4 | 平台冒烟 CI（D9、A2、D10 佐证） | 不发版（纯 CI 变更，随下一版本一并生效） | 无 |
| PR5 | Windows 共享 libLLVM spike（D2 最终裁决、D8 剩余部分） | 视结论定 README 支持矩阵 | 无 |

PR1、PR2、PR4 互不阻塞，可以并行推进；PR3 与 PR1 都触及 `build.rs` 的版本选择逻辑（`selected_llvm_version`，`build.rs:11-35`），建议 PR1 先合入；PR5 是独立 spike，不阻塞任何发版。

---

## 2. 已验证的技术事实（后续修复方案的前提）

以下结论均已本地核查/实测，修复方案据此设计：

1. **inkwell 0.11.0 特性矩阵完整**：`llvmXX-1`、`llvmXX-1-force-static`、`llvmXX-1-force-dynamic`、`llvmXX-1-prefer-static`、`llvmXX-1-prefer-dynamic`、`llvmXX-1-no-llvm-linking`（六个 LLVM 大版本各一组），以及 `target-all`（拉入 17 个 `target-*`，inkwell `src/targets.rs:196-783` 逐 target 门控）、`no-libffi-linking`（空标记 feature，inkwell `build.rs` 在非 Windows 且未启用时 `rustc-link-lib=dylib=ffi`）。
2. **llvm-sys 211.1.2 的 `no-llvm-linking` 静默优先**：其 `build.rs` 在建成 target wrapper 后检查 `cfg!(feature = "no-llvm-linking")` 即提前返回，**不**与同时启用的链接偏好冲突报错。唯一带 panic 的是多个链接偏好（prefer/force）互斥。另：`get_llvm_cflags`（`llvm-sys/build.rs:653-674`）对 MSVC 原样返回 `--cflags` 不做清洗（注释自认是为保留 MSVC 布局），wrapper 对象仍可能带 `-MD`——这是 D3 在 llvm-sys 侧的残留，不在本库修复范围，但下游迁移时要单列（见 §6）。
3. **cc 的 CRT 语义**：MSVC 目标上 cc 按 Rust 目标是否含 `crt-static` 自动输出 `/MD` 或 `/MT`（`static_crt` 未显式设置时）；`builder.flag()` 为逐字透传，`builder.include()` 按编译器族输出 `-I`/`/I`。因此过滤 `--cxxflags` 中的运行时标志后，CRT 选择权回到 cc 默认/用户 `CXXFLAGS`，这是正确分层。
4. **本地 Linux 发行版 `--cxxflags` 实测**（LLVM 18/21/22/23 均为 `-I<includedir> -std=c++17 -fno-exceptions -D...` 等，不含运行时标志）；Windows 官方归档带 `-MD` 是下游 CI 实测证据（其 `setup-llvm/action.yml:162-165` 注释与包装器代码为证）。
5. **`CFGAnalyses::SetKey` 符号实测**：它是 `llvm/IR/Analysis.h:73-79` 的 `LLVM_ABI static` 数据成员。本机 Debian 系 libLLVM 与 rustc 自带 `libLLVM.so.21.1-rust-1.92.0-stable` 均导出 `_ZN4llvm11CFGAnalyses6SetKeyE`；下游报告 macOS 场景下 rustc 1.92 宿主不可见。结论：问题本质是“发行版 × 平台链接器的导出符号集”差异，不纯粹是点版本问题（详见 §3.7）。
6. **D10 实测**（cargo/rustc 1.100.1，对照实验在 `/tmp` 完成）：依赖 crate 发出 `rustc-cdylib-link-arg` + `rustc-link-arg`，下游 cdylib 的 rustc 命令行中**前者传递、后者不传递**；以 `crate-type = ["cdylib", "rlib"]` 的依赖（与本库同构）复验结论不变。详见 §3.10。
7. **`build.rs` 中 `#[cfg(target_os)]` 指宿主而非目标**：`build.rs:118-121` 两处 cfg 在交叉编译时误判；同文件 `build.rs:131` 的测试链接判断已正确使用 `CARGO_CFG_TARGET_FAMILY`，可照此风格统一。

---

## 3. 逐项分析与修复方案

### 3.1 D1：`-isystem` 硬编码导致 MSVC/clang-cl 编译失败【PR1】

**现状证据**

- `build.rs:162`、`build.rs:173`、`build.rs:181` 三处 `builder.flag("-isystem").flag(path)`。
- 下游在 `.github/actions/setup-llvm/action.yml:139-215` 编译了一个原生 `cl.exe` 包装器（源码模板 `:177-206`）专门把 `-isystem <dir>` 改写为 `/I<dir>`，并补 vcvars 的 `INCLUDE` 捕获（`:146-160`），注释明确指向本问题。
- 失败形态：`cl.exe` 给出 D9002/D9024/D9027（忽略 `-isystem`、把目录当源文件），靠 `INCLUDE` 环境变量兜底才编过；`clang-cl` 直接多源文件报错。

**根因**：意图是用 system-include 路径抑制第三方头文件警告，但绕过了 cc 的编译器抽象。`flag()` 逐字透传，MSVC 族编译器不识别 GNU 的 `-isystem`。

**修复方案（二选一，需维护者裁决，见 §7 决策 1）**

- 方案 A（推荐）：按目标环境分支。`CARGO_CFG_TARGET_ENV == "msvc"` 时用 `builder.include(path)`；其余平台保留 `-isystem`。效果：Linux/macOS 行为与警告抑制零变化，仅 MSVC 转 `/I`。
- 方案 B：无条件改 `builder.include()`。代码最简，但 Linux 上 LLVM 头文件警告将进入构建日志（仅噪音，不报错）。

两方案共用一个小 helper（在 `build.rs` 内）：

```rust
fn add_include(builder: &mut cxx_build::Build, is_msvc: bool, path: &str) {
    if is_msvc {
        builder.include(path);
    } else {
        builder.flag("-isystem").flag(path);
    }
}
```

注意：路径含空格时把路径作为**单个参数**传给编译器没有问题（cc 以一个 argv 传递），截断只发生在 D3 的分词环节。

**验收标准**

- [ ] Windows job（PR4）中以默认 `cl.exe` **和** `clang-cl.exe` 各自 `cargo check --all-targets` 通过，且构建命令中不再出现 `-isystem`；
- [ ] Linux 既有测试套件（LLVM 21/23）全绿，构建日志无新增警告爆炸；
- [ ] 下游 `setup-llvm/action.yml:162-215` 的 cl 包装器可以删除（下游迁移项，见 §6）。

### 3.2 D2：Windows 没有 cdylib 未解析符号处理【PR3 提供链接模式 + PR5 spike】

**现状证据**

- `build.rs:118-121` 仅 macOS 发 `-undefined,dynamic_lookup`、Linux 发 `--unresolved-symbols=ignore-all`，Windows 无处理。
- `Cargo.toml:20-25` 六个 `llvmXX` feature 全部强制 `inkwell/llvmXX-1-no-llvm-linking`，即设计上插件永不链接 LLVM、期望符号由宿主进程提供。
- 下游实测 Windows 插件链接报 688 个未解析符号（LNK2019/LNK1120）。

**根因（比“缺一行 link-arg”更深）**

Windows 没有 flat-namespace 或 `--unresolved-symbols=ignore-all` 的等价物：DLL 的导入必须在链接期由导入库满足，加载期无法“借用”宿主进程符号。下游被迫静态链入 LLVM 后出现的堆损坏有**两个独立根因**：

1. CRT 不一致（/MT 静态库 vs /MD 对象，属 D3），修正 CRT 对齐后仍存在；
2. **双实例的类型身份不一致**：静态链入插件的 LLVM 副本与宿主进程的 LLVM 是两个独立实例；`AnalysisKey`/`AnalysisSetKey` 的静态变量在两副本中地址不同，插件侧 `getResult<DominatorTreeAnalysis>()` 按插件副本的 key 地址查询宿主的 AnalysisManager，键永远对不上。这一层无法靠对齐 CRT 修复。

**解决方案分三步，不指望一次修完**

1. **立即（随 PR3 的 README 更新）**：在 README 平台支持表中明确标注——Windows 下“宿主加载型插件（opt/clang/rustc）”为 unsupported；静态链接模式（`llvmXX-link`）仅适用于与宿主同二进制内嵌、或插件本身即宿主的场景，并写明双实例限制（分析 key 不通、跨实例对象所有权风险）。
2. **中期（PR3）**：通过 D6 的 `llvmXX-link` feature 提供正规静态链接通道，替代下游手工拼 `RUSTFLAGS=-L native=... -l static=...` 的做法（下游 `setup-llvm/action.yml:221-241`），使链入的静态组件清单由 llvm-sys 自己维护。
3. **长期 spike（PR5）**：仅当 LLVM 发行版为**共享单体 libLLVM**（如 MSYS2 的 mingw-w64-llvm、vcpkg shared 构建）且宿主 `opt` 来自同一安装前缀时，插件链接该单体库的导入库（`LLVM.lib`/`libLLVM.dll.a`）才有单实例语义。官方 MSVC 归档只提供 LLVM-C 导入库 + 全量静态库，C++ 组件级 DLL 不存在，此路线在官方包上不可行。spike 的成功标准是 demo_plugin 能被同前缀 `opt.exe` 成功加载并跑通一条管线；失败则结论回写为“Windows 宿主加载不支持，仅静态内嵌模式”。

### 3.3 D3：`--cxxflags` 原样透传【PR1】

**现状证据**

- `build.rs:167-186`：`cflags.split_whitespace()` 分词，非 include token 全部 `builder.flag(flag)` 原样转发。
- 下游证据链：包装器改写 `-MD → /MT`（`setup-llvm/action.yml:194-197`）、`CFLAGS/CXXFLAGS=/MT` 双保险（`:299-302`）、注入 `INCLUDE`（`:158-160`）。
- 附带问题：`split_whitespace()` 按空白切分，含空格路径（`C:\Program Files\LLVM\include`）被截断为残片 token。需要指出：llvm-config 本身输出未加引号的含空格路径时上游输出即有损，分词层无法完全恢复——但主 include 目录已有单值来源 `--includedir`（`build.rs:153`），丢弃 `--cxxflags` 中的 `-I` token 后，截断问题对主路径自然消失。

**修复方案**

1. **include 单源化**：`--includedir` 的整段输出作为唯一主 include 路径（trim 后单参数传入，保持 HashSet 去重）；`--cxxflags` 解析时**跳过**所有 `-I`/`-isystem` 形态 token（分离式与粘连式、带 `/I` 的 MSVC 形式一并处理）。附带在 cxxflags 里出现的其他 `-I` 目录极罕见，如后续有报例再议。
2. **分词器重写**：手写一个尊重单/双引号的 shell 式分词函数（约 30 行），规则：双引号内反斜杠仅在跟随 `"` 或 `\` 时转义；引号外反斜杠在 Windows 路径下作字面量。配套单测（用例表见 PR1 任务清单）。不引入 `shlex` 等新构建依赖（供应链最小化），如维护者偏好用现成 crate 可替换。
3. **运行时标志过滤（仅 MSVC 目标）**：当 `CARGO_CFG_TARGET_ENV == "msvc"` 时，丢弃大小写不敏感等于 `MD`/`MDd`/`MT`/`MTd`（前缀 `-` 或 `/`）的 token。CRT 由 cc 默认（随 Rust 目标 `crt-static`）或用户 `CXXFLAGS` 决定。**严禁**在 GNU 目标过滤 `-MD`（GCC 下是依赖生成开关）。
4. 保留其余 token 透传（`-D...`、`-std=c++17`、GNU 的 `-fno-exceptions` 等），不做扩大化裁剪；`-std`/`-fno-*` 在 cl.exe 下的翻译由 cc 负责（下游实测包装器未改写这两类标志且 check 通过，说明 cc 的 MSVC 翻译层覆盖了它们）。

**残留（本库外）**：llvm-sys 对 MSVC 返回原始 `--cflags` 导致其 wrapper 对象可能仍带 `-MD`（`llvm-sys/build.rs:662`）。本库修完后，静态链接场景仍可能需要下游保留 target 专属 `CFLAGS_<triple>=/MT`，直到 llvm-sys 上游修复。迁移时逐项实测确认（见 §6）。

**验收标准**

- [ ] 解析单测覆盖：粘连/分离 `-I`、引号路径、`-DNAME="a b"`、MSVC `/MDd` 等用例全过；
- [ ] Windows check 不再需要 cl 包装器与 `/MT` 环境变量的“纠偏”用途（静态链接场景除外，见残留说明）；
- [ ] Linux 构建产出的 shim 对象编译参数与修复前等价（`cargo build -v` 对照，`-D` 与 `-std` 均在）。

### 3.4 D4：`llvm-config` 查找候选全为 Unix 布局【PR1】

**现状证据**：`build.rs:72-79` 四个候选无 Windows 路径；失败信息（`build.rs:92-95`）只提 Homebrew 与 `LLVM_CONFIG_PATH`。下游被迫在 CI 显式设置 `LLVM_CONFIG_PATH` + `LLVM_SYS_211_PREFIX` 并把 `bin` 目录加 PATH（`setup-llvm/action.yml:134-136`）。另注意官方 Windows **安装器版不含 `llvm-config.exe`**，只有 `clang+llvm-*-x86_64-pc-windows-msvc.tar.xz` 归档版才带，下游极易误装。

**修复方案**：候选顺序调整为——

1. `LLVM_CONFIG_PATH`（现有严格校验保持：版本不匹配直接 panic，不降级）；
2. `LLVM_SYS_<后缀>_PREFIX/bin/llvm-config[.exe]`，后缀 = `major*10+1`（18→181 … 23→231，与现有 CI 的公式一致）。这一回退还有额外收益：避免 llvm-pass 与 llvm-sys 分别找到不同安装前缀的隐蔽不一致；
3. PATH 中的 `llvm-config-{major}[.exe]` 与 `llvm-config[.exe]`（沿用现有“版本匹配才用、不匹配则 warning 跳过”的探活循环，`build.rs:81-90`；`.exe` 后缀用 `std::env::consts::EXE_SUFFIX` 拼接）；
4. 平台默认路径：Windows 为 `%ProgramFiles%\LLVM\bin\llvm-config.exe`（`ProgramFiles` 环境变量缺失时回退字面路径）；Linux 为 `/usr/lib/llvm-{major}/bin/llvm-config`；macOS 保留现有 Homebrew 两个候选。

同步更新失败 panic 文案与 README：写明 Windows 须用归档版（含 `llvm-config.exe`），并给出 `LLVM_SYS_<后缀>_PREFIX` 的推荐设置。

### 3.5 D5：强制 `target-all`【PR3】

**现状证据**

- `Cargo.toml:30`：`inkwell = { version = "0.11.0", default-features = false, features = ["target-all", "no-libffi-linking"] }`，硬编码不可关闭。
- inkwell 的 `target-all` 拉入 17 个 target；llvm-sys 的 `wrappers/target.c` 无条件引用全部 `LLVMInitialize*` 符号。官方 Windows 归档只构建了 X86/ARM/AArch64/RISCV/NVPTX/WebAssembly/BPF 等子集，下游在 `setup-llvm/action.yml:245-289` 生成了 55 个空桩函数补齐链接（Mips/Lanai/Sparc/MSP430/XCore/AMDGPU/Hexagon/PowerPC/SystemZ/LoongArch 等）。

**修复方案**

- 从 inkwell 依赖的硬编码 features 中移除 `target-all`；
- 新增 llvm-pass 自有 feature 转发：`inkwell-target-all = ["inkwell/target-all"]`，供确实需要跨 target init API 的用户显式开启；
- **`no-libffi-linking` 保留硬编码并加注释说明**：inkwell 的 build.rs 在非 Windows 且未启用该 feature 时链接 `dylib=ffi`；去掉它会让没有 libffi 开发包的 Linux/macOS 机器构建失败，得不偿失。需要 libffi 的 JIT 场景由用户自行 `rustc-link-lib` 补加。

**注意事项**

- feature 统一化陷阱：即使本库摘掉 `target-all`，若下游依赖图的其它 crate 直接以默认 features 启用 inkwell，仍会统一化带入。README 需提示用 `cargo tree -f "{p} {f}"` 排查；
- 这是破坏性变更：此前代码若调用 `X86Target::init()` 等 API 而未显式开启任何 target feature，升级后编译失败。0.x 按 SemVer 随 0.4.0 发布并在 CHANGELOG 给出迁移方法（加 `inkwell-target-all`）。过渡方案（0.3.3 先加 `inkwell-target-all` 但不摘硬编码）实质不能帮下游消掉空桩，不推荐采用，见 §7 决策 2。

**验收标准**

- [ ] 不启用 `inkwell-target-all` 时，`cargo tree -e features` 显示 inkwell 无任何 `target-*` feature，静态链接 Windows 演示工程（PR3 的验证工程）链接成功且无需空桩；
- [ ] 启用 `inkwell-target-all` 后，inkwell 的 target init API 可用，与 0.3.2 行为一致。

### 3.6 D6：链接模式与版本 feature 强耦合【PR3】

**现状证据**：`Cargo.toml:20-25` 每大版本一个 feature 且全部转发至 `inkwell/llvmXX-1-no-llvm-linking`。inkwell/llvm-sys 实际提供 `llvmXX-1`（默认偏好静态）、`-force-static`、`-force-dynamic`、`-prefer-static`、`-prefer-dynamic`、`-no-llvm-linking` 完整矩阵（§2 事实 1）。Cargo feature 只能累加，`no-llvm-linking` 一旦透传无法从下游关闭。更隐蔽的是（§2 事实 2）：若用户再自行启用其它链接偏好，llvm-sys 以 `no-llvm-linking` 静默优先，行为与预期相反且无报错。

**修复方案**

新增并行 feature（每个大版本一组，共 6 个），现有 feature 语义保持不变（向后兼容）：

```toml
llvm21 = ["inkwell?/llvm21-1-no-llvm-linking"]          # 现状：宿主提供符号（Unix 插件默认）
llvm21-link = ["inkwell?/llvm21-1"]                     # 新增：llvm-sys 正常链接（静态内嵌/Windows 场景）
# llvm18-link … llvm23-link 同理
```

设计约束（下游原建议未覆盖，必须补）：

1. **互斥校验自建**：Cargo 无法表达 XOR。扩展 `selected_llvm_version()`，统计 12 个选择器（6 个版本 × 2 种模式）的启用数，≠1 时 panic 并列明当前启用的全部选择器与正确用法；
2. **横向单 feature 不可行**：不能用一个 `link-llvm = ["inkwell?/llvm18-1", ..., "inkwell?/llvm23-1"]` 的写法——那会同时启用 6 个 llvm-sys 大版本，inkwell 的 cfg 逻辑直接冲突。所以必须按版本成对；
3. **细粒度变体暂不提供**：`force-static`/`prefer-dynamic` 等再各 ×6 会让 feature 面爆炸到 48 个、CI 矩阵不可维护。本期只提供 `*-link`（默认链接行为）一档；如有用户需要偏好档位，在 README 注明可用 `[patch]` 或直接依赖 inkwell 并注意与本库 feature 统一化的问题，由后续迭代再议；
4. **非 inkwell 用户须知**：`*-link` 仅经 inkwell/llvm-sys 生效；不启用 `inkwell` 时 shim 的 C++ 符号在任何平台都不由本库链接（Unix 靠 D2 的两条 link-arg，Windows 无解），README 须写明；
5. README 增加“链接模式矩阵”表：模式 × 平台 × 适用场景（宿主加载 / 静态内嵌 / 双实例风险）。

下游接入方式（以 Albedollvm 为例）：其 `Cargo.toml:131-133` 的转发从 `llvm21 = ["llvm-pass/llvm21"]` 扩展出按需的 `llvm21-link` 转发，Windows job 启用 `llvm21-link` 后可删除手工 `RUSTFLAGS` 静链拼接（`setup-llvm/action.yml:221-241`）。

### 3.7 D7：只校验主版本号【PR2】

**现状证据**

- `build.rs:39-51` 的 `parse_major_version` 只取主版本号；`build.rs:189-192` 只向 C++ 注入期望主版本；`cxx/shim.cpp:31-35` 只做 `LLVM_VERSION_MAJOR` 的 static_assert。
- 下游 macOS 实测：插件对着 Homebrew LLVM 21.1.8 头文件构建，加载进 rustc 1.92.0（内置 LLVM 21.1.0 系）时 `dlopen` 报 `symbol not found in flat namespace: __ZN4llvm11CFGAnalyses6SetKeyE`。引用点是 `cxx/shim.cpp:104-106` 的 `PA.preserveSet<CFGAnalyses>()`；触发路径为下游 `remove_leak.rs:158` 返回 `PreserveCFG`。

**根因纠正（比下游报告更准）**：该符号是 `CFGAnalyses` 的 `LLVM_ABI static AnalysisSetKey SetKey`（`llvm/IR/Analysis.h:73-79`）。本地实测它在 Debian libLLVM 与 rustc 自带 libLLVM（Linux）中均导出，但 macOS 上 rustc 1.92.0 的宿主导出集里不可见——这是“发行版 × 平台”导出面差异，不是单纯点版本差异。因此：

- 下游建议的“加载期用 `LLVMGetVersion()` 比对”**治不了本案**：数据符号在 dlopen 阶段即需解析，入口函数根本不会执行；
- 真正的治本是**缩小对冷门模板符号的依赖**。

**修复方案按性价比排序**

1. **符号面收窄（优先做）**：`map_preserved_analyses` 中把 `preserveSet<CFGAnalyses>()` 换成逐个保留核心分析：
   ```cpp
   if (mask & PA_CFG) {
       PA.preserve<DominatorTreeAnalysis>();
       PA.preserve<PostDominatorTreeAnalysis>();
       PA.preserve<LoopAnalysis>();
   }
   ```
   这正是 Rust 侧文档宣称的语义（`src/analysis.rs:51-52`：CFG 含 DominatorTree/PostDominatorTree/LoopInfo），且 `is_preserved::<A>()` 的判断逻辑（`src/analysis.rs:93-97`）无需改动。语义差异须如实记录：不再命中“仅检查 `preservedSet<CFGAnalyses>()`”的其它分析（如 MemorySSA 的 invalidate 路径），后果是重算而非错误，属保守化，CHANGELOG 注明。
2. **完整版本暴露（纵深防御）**：`build.rs` 解析 `llvm-config --version` 的完整三元组（处理可能的后缀，如 `21.1.8-rust-...`，截取数字前缀），经 `cargo:rustc-env=LLVM_PASS_LLVM_VERSION=<major.minor.patch>` 注入；`src/lib.rs` 新增 `pub const LLVM_VERSION: &str` 及 minor/patch 常量（用 `const fn` 从 env 字符串解析），原 `LLVM_VERSION_MAJOR` consts 保持不变。C++ 侧除已有主版本断言外可增次版本 define——但构建期头文件与 llvm-config 同源，编译期比对意义有限，不做。
3. **加载期自检（有效但有限）**：`export_llvm_plugin!` 生成的入口（`src/lib.rs:734`）在返回 `PassPluginLibraryInfo` 前调用 shim 新增的检查函数（内部调用 C API 的 `LLVMGetVersion`——该符号是 LLVM-C 导出，宿主普遍提供）：主版本不一致时 `eprintln!` 打印插件版本与宿主版本后 `abort`；次版本不一致仅警告。对“符号恰好都能解析但 ABI 已漂移”的场景有效，能把隐晦的 dlopen 错误提前变成明确诊断。
4. **文档（必做）**：README 写明“插件须与宿主（opt/clang/rustc）同点版本、同发行版构建”，并给出对照方法（`llvm-config --version`、`opt --version`、`rustc -vV` 的 LLVM 行）。

**验收标准**

- [ ] 修复后插件的未定义符号中不再出现 `CFGAnalyses`（`nm -D -u libdemo_plugin.so | grep CFGAnalyses` 为空；AArch64/x86_64 与 macOS/Linux 各验一次）；
- [ ] macOS 场景复现验证：以 Homebrew LLVM 21 构建插件、rustc 1.92.0 宿主加载，下游 `remove_leak` 的 `PreserveCFG` 路径不再在加载期失败（在 PR4 的 macOS job 中固化为用例，或以手工验证记录归档——取决于 rustc 1.92 在 macos runner 上的可得性，见 PR4）；
- [ ] 版本错配（用 LLVM 22 插件喂 LLVM 21 opt）时，报错信息明确包含双方版本号，而不是段错误/符号缺失。

### 3.8 D8：测试链接逻辑仅 Unix 且仅 `--libs core`【PR4 部分 + PR5 剩余】

**现状证据**：`build.rs:131-151`，以 `CARGO_CFG_TARGET_FAMILY == unix` 为门；`cargo:rustc-link-arg-tests` 仅追加 `--link-shared --libs core` 的组件。该逻辑的目的（注释 `build.rs:127-130`）是只给测试可执行文件补链接、避免污染插件 cdylib，best-effort。

**问题拆解**

- Windows 下集成测试完全无链接处理，与 D2 同源：no-llvm-linking 模式下测试二进制引用 C API 符号无人满足；
- `--libs core` 在共享单体发行版够用，但在静态发行版组件清单不足（下游实测只有 7 个组件、覆盖不了 inkwell 测试的全部 C API 调用）。

**修复方案**

- 链接模式依赖顺序：本项在 PR3（`*-link`）落地后才有完整解。link 模式下 llvm-sys 本身会向下游传递静态/动态链接库，测试二进制无需 build.rs 再猜组件；no-link 模式保留现有 Unix 逻辑不动；
- Windows 分支（PR4 的 smoke job 阶段先行）：补 `cargo:rustc-link-search` 指向 libdir 并解析 `--libnames`（按 `--link-shared`/`--link-static` 各试一次、失败降级为警告保持 best-effort 语义），测试 exe 的 DLL 搜索路径靠 CI 把 libdir 加 PATH；
- 在此之前，Windows CI 的可测范围 = `cargo check --all-targets` + clippy + lib 单测（与下游当前 `ci.yml:201-206` 的限制一致）；opt 加载型集成测试待 PR5 决定 Windows 支持形态后再开。

### 3.9 D9：上游 CI 只有 Ubuntu【PR4】

**现状证据**：`.github/workflows/ci.yml` 的 fmt（`:17-27`）、test 12 组矩阵（`:29-130`，全 `ubuntu-24.04`）、msrv（`:132-159`）、docs（`:161-198`），以及 `publish.yml:31-59` 的发布前测试，全部只有 Ubuntu job。D1–D8 全部源于此。

**修复方案：新增 `platform-smoke` job，不复制 12 组全矩阵**

| Runner | LLVM | 步骤 | 备注 |
|:--|:--|:--|:--|
| `windows-2022` | 21（对应 rustc 1.92） | check --all-targets、clippy、cargo test --lib | 加载型测试禁用（待 PR5） |
| `windows-2022` | 23（默认） | 同上 | 与默认 feature 对齐 |
| `macos-15` | 21 | check、clippy、完整 cargo test | 完整测试即 D10 传播性的最强佐证（见 §3.10） |
| `macos-15` | 23 | 同上 | |

实施要点移植自下游已验证的 `.github/actions/setup-llvm/action.yml`（抽为上游自有 composite action，两个仓库各一份、互不引用）：

- Windows：官方 `clang+llvm-<ver>-x86_64-pc-windows-msvc.tar.xz` 归档下载（4–5 GB）、`actions/cache` 按版本缓存、7z 两段解压（先 `.tar.xz` 后 `.tar`）、Defender 排除用 try/catch 包裹失败不中断（对应下游 `:48-136`；注意下游的 cl 包装器与 INCLUDE 补丁段 `:139-215` 是 D1/D3 的绕行，PR1 合入后**不要**移植这两段）；
- macOS：`brew install llvm@<ver>`，且**不**把 libdir 塞进 `DYLD_LIBRARY_PATH`（会污染 stable rustc 的自带 LLVM，见下游 `:42-46`）；
- 与下游不同，本库的 harness 需要 A2 的工具解析修复后才能在非 Ubuntu 上跑通 opt/clang 用例（见 §3.11），PR4 内含该修复。

发布工作流（`publish.yml`）的测试 job 维持 Ubuntu 即可（发布物是源码 crate，测试矩阵不改变发布产物）；但建议在 PR4 合入的同时把 smoke 纳入 PR 必过检查（branch protection 层面由仓库设置决定，文档中声明）。

### 3.10 D10：`rustc-cdylib-link-arg` 传播性存疑【已实测不成立，降级为文档项】

**复核结论：下游的怀疑不成立，现有实现正确。**

对照实验（本地 cargo/rustc 1.100.1，依赖 crate 以 `cdylib+rlib` 构建、发出标记字符串区分两条指令）：

| 指令 | 依赖自身 cdylib | 下游 cdylib |
|:--|:--|:--|
| `cargo:rustc-cdylib-link-arg` | 应用 | **应用（传递）** |
| `cargo:rustc-link-arg` | 应用 | 不应用（仅本包） |

即 `build.rs:118-121` 的两条 cdylib 专用参数本就是为“库影响下游插件链接”这一场景设计的传递语义，macOS 插件能加载不是 ld64 默认行为的巧合。`rustc-link-arg-tests`（`build.rs:132-140`）按 Cargo 文档同属仅本包语义，与现有用法一致。

**剩余动作（文档级）**

- README 写明生效条件：仅作用于 cdylib 目标；依赖方构建自身 cdylib 时自动继承；构建静态/rlib 目标时不生效；
- PR4 的 macOS 冒烟中，demo 插件加载测试通过即完成跨工具链版本（cargo 1.92 系）的佐证；如该版本下行为不同，再升级为真问题重新评估。

### 3.11 相邻问题 A1、A2

**A1：`#[cfg(target_os)]` 在 build.rs 中指宿主而非目标**（`build.rs:118-121`）。交叉编译（如在 Linux 上为 Windows target 构建）时会发错平台的链接参数。修复：改读 `CARGO_CFG_TARGET_OS` 环境变量（与同文件 `:131` 的既有风格一致）。随 PR1 一并改，改动 4 行。

**A2：测试 harness 假设 Unix 版工具名**（`tests/test_llvm_pass.rs:175-178` 的 `llvm_tool()` 拼 `opt-{major}`）。官方 Windows 包只有 `opt.exe`、Homebrew 只有 `opt`，下游不得不专门复制/软链出 `opt-21`（其 `setup-llvm/action.yml:44-46,137`）。修复方案：`llvm_tool()` 依次尝试——① `LLVM_CONFIG_PATH` 同目录下的 `<tool>[.exe]`；② PATH 中的 `<tool>-{major}[.exe]`；③ PATH 中的 `<tool>[.exe]` 并校验 `--version` 主版本匹配。随 PR4 实施，实施后下游 CI 中的复制/软链步骤可删。

---

## 4. 实施计划（按 PR 拆分）

### PR1：build.rs 可移植性（D1、D3、D4、A1）→ 0.3.3

目标：让本库在 MSVC/clang-cl 下以“零包装器”方式完成 `cargo check/clippy/test --lib`，并使 Linux 行为可证明不变。

任务清单：

- [x] `build.rs`：引入 `is_msvc_target()`（读 `CARGO_CFG_TARGET_ENV`），在 main 中按 MSVC 与否分支（cxx_build::Build 不可命名、无法抽 helper），替换三处 `-isystem` 硬编码（`:162`、`:173`、`:181`）（方案 A/B 待决策 1）；
- [x] `build.rs`：新增 shell 式分词函数 + 单测。单测用例至少覆盖：
  - `-I/usr/lib/llvm/include`（粘连）
  - `-I /usr/lib/llvm/include`、`-isystem /opt/llvm/include`（分离）
  - `-I"C:\Program Files\LLVM\include"`（双引号 + 空格 + 反斜杠字面量）
  - `-DNAME="a b"`（引号内的空格不切分）
  - `-std=c++17 -fno-exceptions`（普通 token）
  - MSVC 形式 `/I"C:\Program Files\LLVM\include"`、`/MDd`、`/MT`
  - 注：build script 的 `#[cfg(test)]` 单测用 `cargo test` 验证确实执行（若该版本 Cargo 不运行 build.rs 单测，则改放 `tests/` 下的纯函数测试——解析函数需从 build.rs 抽到可测位置时再定）；
- [x] `build.rs`：`--cxxflags` 解析改为“跳过全部 include 形态 token、MSVC 目标额外过滤 MD/MTd 家族、其余透传”，主 include 仅由 `--includedir` 单值提供（纯函数抽到 build_support.rs 由集成测试覆盖，Cargo 不运行 build script 单测）；
- [x] `build.rs`：`find_llvm_config` 候选升级为 §3.4 的四级顺序（含 `LLVM_SYS_<后缀>_PREFIX` 与 `.exe` 后缀、Windows `ProgramFiles` 路径），同步更新 panic 文案；
- [x] `build.rs`：两处 `#[cfg(target_os)]` 改为 `CARGO_CFG_TARGET_OS` 判断（A1）；
- [x] README 对应段落同步：Windows 工具链要求（归档版）、`LLVM_SYS_*_PREFIX` 推荐设置、失败信息的排查顺序。

验收：

- [x] `cargo fmt --all -- --check`、clippy（llvm23、llvm23+inkwell）、`cargo test`（llvm23、llvm23+inkwell、llvm21+inkwell）全绿；
- [x] `cargo build -v` 对照：修复前后 Linux 下 shim 的编译参数等价（重点核对 `-D` 宏与 `-std=` 未丢）；
- [ ] Windows 真机验证在 PR4 的 job 中完成（PR1 单独不具备 Windows runner，故 PR1 的合并门槛为 Linux 全绿 + 代码审查，Windows 证据在 PR4 补齐后回填本 PR 的验收记录）；
- [x] CHANGELOG 新增条目（`## [Unreleased]` 下的 Changed：MSVC 可移植性修复三项）。

### PR2：版本稳健性（D7）→ 0.3.3

任务清单：

- [x] `cxx/shim.cpp:104-106`：`preserveSet<CFGAnalyses>()` 改为三个 `preserve<...>()` 逐个保留，并加注释说明缘由（避免引用 `CFGAnalyses::SetKey` 数据符号，该符号在部分宿主导出集中不可见）；确认不再需要为此 include `llvm/IR/Analysis.h` 的相关声明之外的变化；
- [x] `build.rs`：新增完整版本解析（`(major, minor, patch)` 三元组，容忍后缀字符串），发出 `cargo:rustc-env=LLVM_PASS_LLVM_VERSION=<full>`；
- [x] `src/lib.rs`：基于该 env 新增 `LLVM_VERSION: &str`、`LLVM_VERSION_MINOR: u32`、`LLVM_VERSION_PATCH: u32` 常量（`const fn` 解析），保留现有 `LLVM_VERSION_MAJOR` 语义不变；
- [x] `cxx/shim.cpp` + `src/lib.rs` 的 ffi 桥：新增运行时检查函数（内部调 `LLVMGetVersion`）；`export_llvm_plugin!` 入口在返回信息前调用：主版本不一致 `eprintln!` + `abort`，次版本不一致仅警告（信息含插件编译版本与宿主版本）。注意该检查本身新增对 `LLVMGetVersion` 的引用——属 LLVM-C 稳定导出符号，风险可接受；
- [x] README：新增“版本一致性要求”段落（同点版本、同发行版；`llvm-config --version` / `opt --version` / `rustc -vV` 对照法；macOS 上 `CFGAnalyses::SetKey` 的历史问题背景）；
- [x] 符号面回归检查：构建 demo_plugin 后 `nm -D -u` 确认无 `CFGAnalyses` 引用（x86_64 Linux 本地执行；macOS 由 PR4 job 补）。

验收：

- [x] `cargo test`（llvm21/23 × inkwell 开关）全绿，`PreserveCFG` 相关既有用例（demo 的 `PreserveCFG.preserve::<DominatorTreeAnalysis>()…`，`tests/demo/plugin/src/lib.rs:87-89`）行为不变；
- [x] 版本错配实验（实测结论修正）：LLVM 23 插件喂 LLVM 21 opt 时在 dlopen 阶段即因缺失符号（SmallPtrSetImplBase）失败、入口自检不可达；运行时自检仅在符号恰可解析时生效，此限制已写入 README 与 src/lib.rs 注释，跨大版本/跨发行版一致性仍须靠构建期三方版本核对（非 0 退出，报错为明确的符号缺失而非段错误）；
- [x] macOS 下游场景复核结论修正（PR4 实测）：Homebrew LLVM 21 插件加载进 rustc 1.92（macOS）仍失败，但首报符号已由 CFGAnalyses::SetKey 变为 LoopAnalysis::Key——rustc 1.92 自带 libLLVM 在 macOS 上未导出全部 analysis key 数据符号，属宿主导出集限制，opt/clang 宿主不受影响（macOS 23 的 rustc 集成测试通过）。该组合在测试 harness 中明确跳过，下游建议维持 macOS 以 LLVM 23 对齐宿主 rustc。

### PR3：特性解耦（D5、D6）→ 0.4.0

任务清单：

- [x] `Cargo.toml`：inkwell 依赖去掉 `target-all`（保留 `no-libffi-linking` 并加注释说明保留理由，引用 inkwell build.rs 的 libffi 链接行为）；
- [x] `Cargo.toml`：新增 `inkwell-target-all = ["inkwell/target-all"]`；
- [x] `Cargo.toml`：新增 `llvm18-link` … `llvm23-link` 六个 feature（转发至对应的 `inkwell/llvmXX-1`），每个上方加注释标注适用场景；
- [x] `build.rs` 的 `selected_llvm_version()`：扩展为统计 12 个选择器，启用数 ≠1 时 panic 并列出已启用的选择器；
- [x] `src/lib.rs` 编译期断言同步扩展（`:22-33` 的 count 逻辑须覆盖 link 变体：恰一个版本选择器）；
- [x] README：新增链接模式矩阵（`llvmXX` 宿主模式 vs `llvmXX-link` 静态模式 × 平台 × 场景 × 双实例风险）与 feature 统一化排错提示；
- [x] CI（`.github/workflows/ci.yml` 的 cargo-hack 步骤）：exclude 列表同步纳入 *-link 变体，并新增至少一组 `llvm23-link,inkwell` 的 check 组合；
- [x] CHANGELOG：BREAKING 标记 + 迁移说明（需要 target init API 的用户加 `inkwell-target-all`；Windows 用户改用 `llvmXX-link`）。

验收：

- [x] 六个大版本的 plain/link × inkwell 开关共 24 个组合中抽样（至少 llvm21/llvm23 两版）`cargo check` 通过；同时启用 `llvm21,llvm21-link` 时在 build.rs 阶段得到明确 panic；
- [ ] Windows 演示工程：以 `llvm21-link` + 官方归档静态库构建 demo 插件，链接成功且不再需要空桩（此验证依赖 PR4 的 Windows job 或下游迁移联测）；
- [x] 开启 `inkwell-target-all` 后 inkwell target API 可用性与 0.3.2 一致（抽 `X86Target::init()` 的编译用例）。

### PR4：平台冒烟 CI（D9、A2、D8 Windows 部分、D10 佐证）

任务清单：

- [x] 新增 `.github/actions/setup-llvm` composite action（移植下游已验证的逻辑，删去 D1/D3 的绕行段）：
  - Linux：维持现有 apt 方式（供既有 job 复用，非必须）；
  - Windows：官方归档下载 + `actions/cache`（key 含版本号与 `v3` 式防旧缓存命名）+ Defender 排除（try/catch 不中断）+ 7z 两段解压 + 拉平顶层目录；输出 `LLVM_CONFIG_PATH`、`LLVM_SYS_<后缀>_PREFIX`、bin 目录入 PATH；
  - macOS：`brew install llvm@<ver>`，设置双 env，不动 `DYLD_LIBRARY_PATH`；
- [x] 新增 `platform-smoke` job，矩阵按 §3.9 表（windows-2022 × LLVM 21/23、macos-15 × LLVM 21/23）；Windows 步骤为 check/clippy/`cargo test --lib`，macOS 为完整 `cargo test`；
- [x] `tests/test_llvm_pass.rs` 的 `llvm_tool()` 改为三级解析（`LLVM_CONFIG_PATH` 同目录 → 版本化名 → 裸名 + 版本校验），使 opt/clang 用例在 Windows/macOS 可运行（A2）；
- [x] Windows 测试链接：按 §3.8 补 `rustc-link-search` + `--libnames` 解析的 best-effort 分支（与 D8 一并），或在 PR4 阶段先以“仅 check/lib 测试”为限、把该分支记为 PR5 前置项——二选一在实施 PR4 时按工时定，文档中写明当前可测边界；
- [x] README/贡献指南同步：注明新 CI job、本地跨平台验证方式。

验收：

- [x] 四组 smoke 全绿（Windows 加载型测试的禁用状态在 job 名与步骤注释中明示原因并链回本文件 D2/PR5）；
- [x] macOS 完整测试通过即关闭 D10 的剩余存疑（cdylib-link-arg 在 cargo 1.92 系下亦传递）；
- [x] 任一 job 失败输出中可见所用 `llvm-config --cxxflags` 原文，便于 §3.3 残留问题的后续定位。

### PR5：Windows 宿主加载可行性 spike（D2 裁决、D8 剩余）


**Spike 结论（2026-12-13，已关闭）：不可行，维持 Windows 宿主加载 unsupported。**

- 官方 MSVC 归档（以 23.1.7 实测）bin 下只有 LLVM-C.dll、libclang.dll、LTO.dll、Remarks.dll，lib 下只有 LLVM-C.lib 导入库，没有 C++ 组件 DLL 也没有单体 libLLVM.dll，MSVC 宿主（opt/clang/rustc）无法为插件提供单实例 C++ 符号界面。
- MSYS2 的 mingw-w64-llvm 为 GNU ABI（libstdc++/mingw CRT），与默认 MSVC rustc 工具链不兼容；仅在 windows-gnu 工具链 + MSYS2 opt 同栈时理论可通，属另一发行风味，不在本库支持范围。
- Windows 当前可行形态为 PR3 的链接模式静态内嵌，其双实例风险已在 README 链接模式小节明示；CI 以 LLVM 21 + 官方归档验证了 lib 测试与 demo 插件的静态链接（不再需要空桩）。
- 附带发现（LLVM 23.1.7 打包缺陷）：其 llvm-config --system-libs 烘焙了构建机路径 S:/llvm/utils/release/llvm_package_23.1.7/build_amd64_stage0/zstdbuild/install/lib/zstd_static.lib 及 zs.lib/xml2s.lib 短名，llvm-sys 231.x 将其原样写入 rustc-link-lib 后被 cargo 按冒号解析为重命名语法（renaming of the library S）。Windows + LLVM 23 链接模式在 LLVM 上游修复打包前不可用，已在 README 注明，CI 的 Windows 23 冒烟亦收窄为 check/clippy。

独立 spike，不阻塞发版。任务：

- [x] 准备共享单体 libLLVM 发行版（MSYS2 mingw-w64-llvm 或 vcpkg shared），记录其 `opt` 是否导出 C++ 符号、是否存在可用的导入库（`LLVM.lib`/`libLLVM.dll.a`）；
- [x] 以该前缀构建 demo_plugin（链接导入库），验证同前缀 `opt` 能 `-load-pass-plugin` 并跑通一条透传管线（demo 的基础用例即可）；
- [x] 验证分析类调用（`getResult<DominatorTreeAnalysis>`）在单实例语义下正确（无 key 不一致的静默重算/断言）；
- [x] 结论二选一回写 README 支持矩阵：
  - 成功：Windows 支持范围限定为“共享 libLLVM 发行版 + 同前缀宿主版本”，补齐 D8 的 Windows 测试链接并开放 Windows 完整测试；
  - 失败：维持 §3.2 第 1 步的 unsupported 声明，`*-link` 定位为静态内嵌专用，关闭本项。

---

## 5. 验证矩阵（全部 PR 的总门槛）

本地（Linux，已装 llvm-config-18/19/21/22/23）：

```bash
cargo fmt --all -- --check
cargo clippy --all-targets --no-default-features --features llvm23 -- -D warnings
cargo clippy --all-targets --no-default-features --features llvm23,inkwell -- -D warnings
cargo test --no-default-features --features llvm23
cargo test --no-default-features --features llvm23,inkwell
cargo test --no-default-features --features llvm21,inkwell   # 与 downstream macOS 场景同版本组合
```

PR3 额外（feature 组合）：

```bash
# 至少覆盖 plain/link 两模式在 llvm21 与 llvm23 下的组合（完整 24 组合可交 CI 的 cargo-hack）
cargo hack check --each-feature --exclude-features "default,llvm18,llvm19,llvm20,llvm22,llvm23,llvm18-link,llvm19-link,llvm20-link,llvm22-link,llvm23-link" --features llvm21 --all-targets
```

CI（PR4 提供）：Windows-2022（cl.exe 与 clang-cl 各一轮 check）、macOS-15（完整 test）。

符号面检查（PR2 起常态化到 CI 的 Linux/macOS job）：

```bash
nm -D -u <libdemo_plugin.so/dylib> | grep -i cfganalyses   # 期望：无输出
```

---

## 6. 下游 Albedollvm 迁移映射（上游发版后的清理清单）

| 上游版本 | 下游可删除/改写的 workaround | 位置 |
|:--|:--|:--|
| 0.3.3（PR1） | cl.exe 编译包装器整段、vcvars INCLUDE 捕获段 | `setup-llvm/action.yml:139-215` |
| 0.3.3（PR1） | `/MT` 环境变量组需实测后定：先删通用 `CFLAGS/CXXFLAGS`（`:299-300`），target 专属变量（`:301-302`）在 llvm-sys 残留修复前大概率保留 | `setup-llvm/action.yml:295-302` |
| 0.3.3（PR2） | macOS 被迫用 LLVM 23 + nightly-2026-12-05 对齐宿主的特殊矩阵项，恢复为 LLVM 21 + rustc 1.92.0 | 下游 `ci.yml:143-149` |
| 0.4.0（PR3） | RUSTFLAGS 手工静链拼接 + 55 符号空桩库，改为 Cargo feature 转发 `llvm21-link` | `setup-llvm/action.yml:217-293`、下游 `Cargo.toml:131-133` |
| PR4（同独立） | `opt-21` 复制/软链步骤在上游 harness 修复后可删（下游自有 harness 若同改则同步） | `setup-llvm/action.yml:44-46,137` |
| PR5 成功后 | Windows 仅跑 `--lib` 的限制解除（限共享 LLVM 发行版环境） | 下游 `ci.yml:201-206` |

下游的 `.symbols` CRLF 归一化（其 `build.rs:50-52`）、7z/Defender、macOS `DYLD_LIBRARY_PATH` 等属下游自身问题，不在本计划范围（下游报告 §9 归因经核对成立：7z/Defender 为 CI 环境问题、`.symbols` CRLF 为其仓库 autocrlf 问题、macOS DYLD 污染为其初始配置错误）。

本地联测手段：下游在上游正式发版前可用 `[patch.crates-io]` 指向本仓库工作区，逐 PR 验证删除 workaround 后其 CI 仍全绿，再随上游版本正式切换。

---

## 7. 开放决策（实施前需维护者拍板）

1. **D1 的 include 方案**：A（MSVC 用 `include()`、其余保留 `-isystem`，Linux 零影响）vs B（无条件 `include()`，代码更简但 Linux 构建日志变吵）。建议 A。
2. **D5 的节奏**：0.4.0 一步摘除 `target-all`（推荐，下游立即可删空桩）vs 0.3.3 先加 `inkwell-target-all` 过渡、0.4.0 摘除（过渡期下游仍需空桩，收益仅为提前预告）。
3. **D7 的 PreserveCFG 语义收窄**是否接受（核心三分析逐个保留；后果是少数只认 CFG set 的分析被重算）。建议接受，并以 CHANGELOG 明示。
4. **Windows 支持声明措辞**：PR5 出结论前，README 标 unsupported（保守、属实）vs experimental（暗示可玩）。建议 unsupported 并链回本文件 §3.2。
5. **D3 分词器实现**：手写（无新依赖、规则可控）vs 引入 `shlex` 构建依赖（成熟但增供应链面）。建议手写。
6. **D10 的验证版本下限**：以 cargo 1.92 系的 macOS CI 通过作为关闭依据是否足够（本库 MSRV 1.88，但插件场景的实际工具链下限由宿主 rustc 决定）。

---

## 8. 风险与非目标

**风险**

- PR1 分词器若规则有漏，Linux 既有构建可能丢 `-D` 宏——以 `cargo build -v` 参数对照（§5）作为合并前必查项，并保留旧逻辑路径的快速回退提交。
- PR3 的 feature 统一化：下游或其它用户若在依赖图中别处启用了 inkwell 默认 features（自带 `target-all`），摘除硬编码后仍会带入，README 排错指引必须到位（`cargo tree -f "{p} {f}"`）。
- PR4 的 Windows job 受官方归档体积（4–5 GB）与 Defender 扫描影响，单 job 可能数分钟；用 cache 与 `timeout-minutes` 上限管理成本，smoke 矩阵刻意收窄到 4 组。
- PR2 的运行时自检若选错符号（引入对冷门符号的引用）会反噬加载——只准用 `LLVMGetVersion` 等 LLVM-C 稳定导出，并保留 `nm -D -u` 的符号面检查兜底。

**非目标**

- 不修复 llvm-sys 对 MSVC 的 `--cflags` 清洗（上游 taricorp/llvm-sys.rs 的议题）；本库只保证自身 shim/bridge 对象的参数正确，静态链接场景可整档建议下游另行向 llvm-sys 反馈。
- 不提供 `force-static`/`prefer-dynamic` 等细粒度链接偏好 feature（§3.6 约束 3），只开 `*-link` 一档。
- 不改变 PassPluginLibraryInfo 的 ABI 与 `export_llvm_plugin!` 的既有签名（PR2 的入口自检对宏调用方透明）。
- 不把 Windows“静态链接 + 宿主加载”包装成可用方案；在 PR5 给出肯定证据前，文档与代码注释都不暗示其可行。

---

## 9. 附录：核查证据索引

| 结论 | 证据 |
|:--|:--|
| v0.3.2 与 main 的 build.rs 一致 | `git show v0.3.2:build.rs \| md5sum` = 工作区 `build.rs` md5 |
| D10：`rustc-cdylib-link-arg` 传递、`rustc-link-arg` 不传递 | 本地双 crate 对照实验（dep/app，标记字符串区分），cargo/rustc 1.100.1，结果表见 §3.10 |
| `CFGAnalyses::SetKey` 本地导出情况 | `nm -D` 于 `/usr/lib/llvm-21/lib/libLLVM.so`（有 `@@LLVM_21.1` 版本符号）与 rustc 1.92 的 `libLLVM.so.21.1-rust-1.92.0-stable`（有导出）；下游 macOS 宿主无导出为其 CI 实测 |
| inkwell 特性矩阵 | inkwell-0.11.0 注册表 `Cargo.toml` 的 `[features]` 段（`llvm21-1` 家族 `:242-262`、`target-all` `:308` 起） |
| llvm-sys `no-llvm-linking` 静默优先与 wrapper 行为 | llvm-sys-211.1.2 `build.rs:694-697,709,751-754` 及 `get_llvm_cflags` `:653-674` |
| cc 按 `crt-static` 输出 /MD 或 /MT | cc 1.11.2 `src/lib.rs` 文档段（`CARGO_CFG_TARGET_FEATURE` 条目）与 `static_crt` 实现 |
| 下游 workaround 全貌 | 下游 `setup-llvm/action.yml:139-302`（INCLUDE 段 `:139-160`、cl 包装器 `:162-215`、静链+空桩 `:217-293`、/MT 段 `:295-302`）、下游 `ci.yml:201-206`（Windows 仅 lib 测试） |

---

*本文档随各 PR 的合入更新进度：每项验收标准勾选后在对应 PR 描述中回链本文件编号（D1–D10、A1、A2），PR5 结论出来后回填 §3.2 与 README 支持矩阵。*
