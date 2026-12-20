// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

#include "shim.h"
#include "llvm-pass/src/lib.rs.h"

#include "llvm/Config/llvm-config.h"
#include "llvm-c/Core.h"
#include <iterator>
#include <optional>

#include "llvm/IR/GetElementPtrTypeIterator.h"
#include "llvm/Bitcode/BitcodeReader.h"
#include "llvm/Bitcode/BitcodeWriter.h"
#include "llvm/IR/Verifier.h"
#include "llvm/Support/Error.h"
#include "llvm/Support/MemoryBuffer.h"
#include "llvm/Support/raw_ostream.h"
#include "llvm/Transforms/Utils/Cloning.h"
#include "llvm/Transforms/Utils/ValueMapper.h"
#include "llvm/Transforms/IPO/AlwaysInliner.h"
#include "llvm/Transforms/IPO/GlobalDCE.h"
#include "llvm/Transforms/Scalar/ADCE.h"
#include "llvm/Transforms/Scalar/SimplifyCFG.h"
#include "llvm/Transforms/Utils/Local.h"
#include "llvm/Transforms/Utils/Mem2Reg.h"

// `PassPlugin.h` 在 LLVM 22 才迁移到 `llvm/Plugins/` 目录
#if LLVM_VERSION_MAJOR >= 22
#include "llvm/Plugins/PassPlugin.h"
#else
#include "llvm/Passes/PassPlugin.h"
#endif

using namespace llvm;

namespace llvm_pass {

// 校验 C++ 头文件版本与 Cargo 特性选择的版本一致。
#ifdef LLVM_PASS_EXPECTED_LLVM_MAJOR
static_assert(
    LLVM_VERSION_MAJOR == LLVM_PASS_EXPECTED_LLVM_MAJOR,
    "LLVM header version (LLVM_VERSION_MAJOR) does not match the enabled Cargo feature!");
#endif

// 校验 LLVM 18 ~ 23 的 PassPluginLibraryInfo 布局与 API 版本预期一致。
#if LLVM_VERSION_MAJOR >= 22
static_assert(LLVM_PLUGIN_API_VERSION == 2,
              "Expected LLVM_PLUGIN_API_VERSION == 2 for LLVM 22+");
static_assert(
    offsetof(llvm::PassPluginLibraryInfo, PreCodeGenCallback) +
            sizeof(llvm::PassPluginLibraryInfo::PreCodeGenCallback) ==
        sizeof(llvm::PassPluginLibraryInfo),
    "Unexpected PassPluginLibraryInfo layout on LLVM 22+");
#else
static_assert(LLVM_PLUGIN_API_VERSION == 1,
              "Expected LLVM_PLUGIN_API_VERSION == 1 for LLVM 18-21");
static_assert(
    offsetof(llvm::PassPluginLibraryInfo, RegisterPassBuilderCallbacks) +
            sizeof(llvm::PassPluginLibraryInfo::RegisterPassBuilderCallbacks) ==
        sizeof(llvm::PassPluginLibraryInfo),
    "Unexpected PassPluginLibraryInfo layout on LLVM 18-21");
#endif

// 与 Rust 侧 `PreservedAnalyses` 位掩码常量严格对应
static constexpr uint32_t PA_NONE           = 0;
static constexpr uint32_t PA_ALL            = 1u << 0;
static constexpr uint32_t PA_CFG            = 1u << 1;
static constexpr uint32_t PA_DOMINATOR_TREE = 1u << 2;
static constexpr uint32_t PA_POST_DOM_TREE  = 1u << 3;
static constexpr uint32_t PA_LOOP_INFO      = 1u << 4;
static constexpr uint32_t PA_CALL_GRAPH     = 1u << 5;
static constexpr uint32_t PA_FAM_PROXY      = 1u << 6;
static constexpr uint32_t PA_GLOBALS_AA     = 1u << 7;

static OptLevel map_opt_level(OptimizationLevel Level) {
    if (Level == OptimizationLevel::O0) return OptLevel::O0;
    if (Level == OptimizationLevel::O1) return OptLevel::O1;
    if (Level == OptimizationLevel::O2) return OptLevel::O2;
    if (Level == OptimizationLevel::O3) return OptLevel::O3;
#if LLVM_VERSION_MAJOR < 23
    // LLVM 23 起 `OptimizationLevel` 移除 Os / Oz，改为 O2 + optsize/minsize
    // 函数属性，扩展点回调不会再收到这两个值。
    if (Level == OptimizationLevel::Os) return OptLevel::Os;
    if (Level == OptimizationLevel::Oz) return OptLevel::Oz;
#endif
    return OptLevel::O2;
}

// LLVM 18 / 19 的模块级扩展点回调不携带 LTO 阶段，此函数仅在 20+ 使用。
#if LLVM_VERSION_MAJOR >= 20
static LtoPhase map_lto_phase(ThinOrFullLTOPhase Phase) {
    switch (Phase) {
        case ThinOrFullLTOPhase::None: return LtoPhase::None;
        case ThinOrFullLTOPhase::ThinLTOPreLink: return LtoPhase::ThinLTOPreLink;
        case ThinOrFullLTOPhase::ThinLTOPostLink: return LtoPhase::ThinLTOPostLink;
        case ThinOrFullLTOPhase::FullLTOPreLink: return LtoPhase::FullLTOPreLink;
        case ThinOrFullLTOPhase::FullLTOPostLink: return LtoPhase::FullLTOPostLink;
    }
    return LtoPhase::None;
}
#endif

static llvm::PreservedAnalyses map_preserved_analyses(uint32_t mask) {
    if (mask & PA_ALL) {
        return llvm::PreservedAnalyses::all();
    }
    if (mask == PA_NONE) {
        return llvm::PreservedAnalyses::none();
    }

    llvm::PreservedAnalyses PA;
    if (mask & PA_CFG) {
        // 不用 preserveSet<CFGAnalyses>()：其 SetKey 数据符号在部分
        // 宿主未导出，会在加载期失败；逐个保留三项核心分析，依赖 CFG set
        // 的其他分析可能被重算，但不影响正确性。
        PA.preserve<DominatorTreeAnalysis>();
        PA.preserve<PostDominatorTreeAnalysis>();
        PA.preserve<LoopAnalysis>();
    }
    if (mask & PA_DOMINATOR_TREE) {
        PA.preserve<DominatorTreeAnalysis>();
    }
    if (mask & PA_POST_DOM_TREE) {
        PA.preserve<PostDominatorTreeAnalysis>();
    }
    if (mask & PA_LOOP_INFO) {
        PA.preserve<LoopAnalysis>();
    }
    if (mask & PA_CALL_GRAPH) {
        PA.preserve<CallGraphAnalysis>();
    }
    if (mask & PA_FAM_PROXY) {
        PA.preserve<FunctionAnalysisManagerModuleProxy>();
    }
    if (mask & PA_GLOBALS_AA) {
        PA.preserve<GlobalsAA>();
    }
    return PA;
}

uint64_t llvm_pass_runtime_llvm_version() {
    // 打包为 (major << 32) | (minor << 16) | patch，解包在 Rust 侧。
    unsigned Major = 0;
    unsigned Minor = 0;
    unsigned Patch = 0;
    LLVMGetVersion(&Major, &Minor, &Patch);
    return (static_cast<uint64_t>(Major) << 32) |
           (static_cast<uint64_t>(Minor) << 16) |
           static_cast<uint64_t>(Patch);
}

template <typename T>
struct CopyableCallback {
    rust::Box<T> inner;

    explicit CopyableCallback(rust::Box<T> b) noexcept : inner(std::move(b)) {}
    CopyableCallback(const CopyableCallback &other) : inner(other.inner->clone_cb()) {}
    CopyableCallback(CopyableCallback &&) noexcept = default;

    CopyableCallback &operator=(const CopyableCallback &other) {
        if (this != &other) {
            inner = other.inner->clone_cb();
        }
        return *this;
    }
    CopyableCallback &operator=(CopyableCallback &&) noexcept = default;

    const T *operator->() const noexcept { return inner.operator->(); }
};

struct RustModulePassProxy : public PassInfoMixin<RustModulePassProxy> {
    rust::Box<BoxedModulePass> rust_pass;

    explicit RustModulePassProxy(rust::Box<BoxedModulePass> pass) noexcept
        : rust_pass(std::move(pass)) {}

    llvm::PreservedAnalyses run(Module &M, ModuleAnalysisManager &MAM) {
        uint32_t mask = rust_pass->run(M, MAM);
        return map_preserved_analyses(mask);
    }

    void printPipeline(raw_ostream &OS, function_ref<StringRef(StringRef)>) {
        rust::Str name = rust_pass->name();
        OS << StringRef(name.data(), name.size());
    }

    static bool isRequired() { return true; }
};

struct RustFunctionPassProxy : public PassInfoMixin<RustFunctionPassProxy> {
    rust::Box<BoxedFunctionPass> rust_pass;

    explicit RustFunctionPassProxy(rust::Box<BoxedFunctionPass> pass) noexcept
        : rust_pass(std::move(pass)) {}

    llvm::PreservedAnalyses run(Function &F, FunctionAnalysisManager &FAM) {
        uint32_t mask = rust_pass->run(F, FAM);
        return map_preserved_analyses(mask);
    }

    void printPipeline(raw_ostream &OS, function_ref<StringRef(StringRef)>) {
        rust::Str name = rust_pass->name();
        OS << StringRef(name.data(), name.size());
    }

    static bool isRequired() { return true; }
};

void mpm_add_module_pass(ModulePassManager &MPM, rust::Box<BoxedModulePass> pass) {
    MPM.addPass(RustModulePassProxy(std::move(pass)));
}

void mpm_add_function_pass(ModulePassManager &MPM, rust::Box<BoxedFunctionPass> pass, bool eagerly_invalidate) {
    MPM.addPass(createModuleToFunctionPassAdaptor(
        RustFunctionPassProxy(std::move(pass)), eagerly_invalidate));
}

void fpm_add_function_pass(FunctionPassManager &FPM, rust::Box<BoxedFunctionPass> pass) {
    FPM.addPass(RustFunctionPassProxy(std::move(pass)));
}

void mpm_add_adce_pass(ModulePassManager &MPM) {
    MPM.addPass(createModuleToFunctionPassAdaptor(ADCEPass()));
}

void mpm_add_global_dce_pass(ModulePassManager &MPM) {
    MPM.addPass(GlobalDCEPass());
}

void mpm_add_always_inliner_pass(ModulePassManager &MPM) {
    MPM.addPass(AlwaysInlinerPass());
}

void mpm_add_verifier_pass(ModulePassManager &MPM) {
    MPM.addPass(VerifierPass());
}

void fpm_add_adce_pass(FunctionPassManager &FPM) {
    FPM.addPass(ADCEPass());
}

void fpm_add_simplify_cfg_pass(FunctionPassManager &FPM) {
    FPM.addPass(SimplifyCFGPass());
}

void fpm_add_promote_pass(FunctionPassManager &FPM) {
    FPM.addPass(PromotePass());
}

void pb_register_pipeline_start_ep(PassBuilder &PB, rust::Box<BoxedModuleEpCallback> cb) {
    CopyableCallback<BoxedModuleEpCallback> wrapper(std::move(cb));
    PB.registerPipelineStartEPCallback(
        [wrapper](ModulePassManager &MPM, OptimizationLevel Level) {
            wrapper->call(MPM, map_opt_level(Level));
        });
}

void pb_register_pipeline_early_simplification_ep(PassBuilder &PB, rust::Box<BoxedModuleLtoEpCallback> cb) {
    CopyableCallback<BoxedModuleLtoEpCallback> wrapper(std::move(cb));
#if LLVM_VERSION_MAJOR >= 20
    PB.registerPipelineEarlySimplificationEPCallback(
        [wrapper](ModulePassManager &MPM, OptimizationLevel Level, ThinOrFullLTOPhase Phase) {
            wrapper->call(MPM, map_opt_level(Level), map_lto_phase(Phase));
        });
#else
    PB.registerPipelineEarlySimplificationEPCallback(
        [wrapper](ModulePassManager &MPM, OptimizationLevel Level) {
            wrapper->call(MPM, map_opt_level(Level), LtoPhase::None);
        });
#endif
}

void pb_register_optimizer_early_ep(PassBuilder &PB, rust::Box<BoxedModuleLtoEpCallback> cb) {
    CopyableCallback<BoxedModuleLtoEpCallback> wrapper(std::move(cb));
#if LLVM_VERSION_MAJOR >= 20
    PB.registerOptimizerEarlyEPCallback(
        [wrapper](ModulePassManager &MPM, OptimizationLevel Level, ThinOrFullLTOPhase Phase) {
            wrapper->call(MPM, map_opt_level(Level), map_lto_phase(Phase));
        });
#else
    PB.registerOptimizerEarlyEPCallback(
        [wrapper](ModulePassManager &MPM, OptimizationLevel Level) {
            wrapper->call(MPM, map_opt_level(Level), LtoPhase::None);
        });
#endif
}

void pb_register_optimizer_last_ep(PassBuilder &PB, rust::Box<BoxedModuleLtoEpCallback> cb) {
    CopyableCallback<BoxedModuleLtoEpCallback> wrapper(std::move(cb));
#if LLVM_VERSION_MAJOR >= 20
    PB.registerOptimizerLastEPCallback(
        [wrapper](ModulePassManager &MPM, OptimizationLevel Level, ThinOrFullLTOPhase Phase) {
            wrapper->call(MPM, map_opt_level(Level), map_lto_phase(Phase));
        });
#else
    PB.registerOptimizerLastEPCallback(
        [wrapper](ModulePassManager &MPM, OptimizationLevel Level) {
            wrapper->call(MPM, map_opt_level(Level), LtoPhase::None);
        });
#endif
}

void pb_register_peephole_ep(PassBuilder &PB, rust::Box<BoxedFunctionEpCallback> cb) {
    CopyableCallback<BoxedFunctionEpCallback> wrapper(std::move(cb));
    PB.registerPeepholeEPCallback(
        [wrapper](FunctionPassManager &FPM, OptimizationLevel Level) {
            wrapper->call(FPM, map_opt_level(Level));
        });
}

void pb_register_scalar_optimizer_late_ep(PassBuilder &PB, rust::Box<BoxedFunctionEpCallback> cb) {
    CopyableCallback<BoxedFunctionEpCallback> wrapper(std::move(cb));
    PB.registerScalarOptimizerLateEPCallback(
        [wrapper](FunctionPassManager &FPM, OptimizationLevel Level) {
            wrapper->call(FPM, map_opt_level(Level));
        });
}

void pb_register_module_pipeline_parser(PassBuilder &PB, rust::Box<BoxedModulePipelineParser> cb) {
    CopyableCallback<BoxedModulePipelineParser> wrapper(std::move(cb));
    PB.registerPipelineParsingCallback(
        [wrapper](StringRef Name, ModulePassManager &MPM, ArrayRef<PassBuilder::PipelineElement>) -> bool {
            rust::Str name_str(Name.data(), Name.size());
            return wrapper->parse(name_str, MPM);
        });
}

void pb_register_function_pipeline_parser(PassBuilder &PB, rust::Box<BoxedFunctionPipelineParser> cb) {
    CopyableCallback<BoxedFunctionPipelineParser> wrapper(std::move(cb));
    PB.registerPipelineParsingCallback(
        [wrapper](StringRef Name, FunctionPassManager &FPM, ArrayRef<PassBuilder::PipelineElement>) -> bool {
            rust::Str name_str(Name.data(), Name.size());
            return wrapper->parse(name_str, FPM);
        });
}

rust::Str get_module_name(const Module &M) {
    StringRef name = M.getName();
    return rust::Str(name.data(), name.size());
}

rust::Str get_function_name(const Function &F) {
    StringRef name = F.getName();
    return rust::Str(name.data(), name.size());
}

bool is_function_declaration(const Function &F) {
    return F.isDeclaration();
}

Function *module_first_function(Module &M) {
    return M.empty() ? nullptr : &*M.begin();
}

Function *module_next_function(Module &M, Function &F) {
    auto It = F.getIterator();
    ++It;
    return It == M.end() ? nullptr : &*It;
}

// === C++ 专属 IR 变换与查询实现 ===

static bool lookup_function_attr_kind(rust::Str name, Attribute::AttrKind &kind) {
    kind = Attribute::getAttrKindFromName(StringRef(name.data(), name.size()));
    return kind != Attribute::None;
}

bool ir_add_function_enum_attribute(Function &F, rust::Str name, uint64_t value) {
    Attribute::AttrKind kind;
    if (!lookup_function_attr_kind(name, kind)) {
        return false;
    }
    F.addFnAttr(Attribute::get(F.getContext(), kind, value));
    return true;
}

bool ir_remove_function_enum_attribute(Function &F, rust::Str name) {
    Attribute::AttrKind kind;
    if (!lookup_function_attr_kind(name, kind)) {
        return false;
    }
    F.removeFnAttr(kind);
    return true;
}

bool ir_has_function_enum_attribute(const Function &F, rust::Str name) {
    Attribute::AttrKind kind;
    if (!lookup_function_attr_kind(name, kind)) {
        return false;
    }
    return F.hasFnAttribute(kind);
}

void ir_function_set_internal_linkage(Function &F) {
    F.setLinkage(GlobalValue::InternalLinkage);
}

bool ir_function_has_internal_linkage(const Function &F) {
    return F.hasInternalLinkage();
}

uint32_t ir_change_to_unreachable(Instruction *I) {
    return static_cast<uint32_t>(llvm::changeToUnreachable(I));
}

void ir_delete_function_body(Function &F) {
    F.dropAllReferences();
    F.deleteBody();
}

void ir_set_dso_local(Value *GV, bool dso_local) {
    if (auto *GVal = dyn_cast_or_null<GlobalValue>(GV)) {
        GVal->setDSOLocal(dso_local);
    }
}

BasicBlock *ir_split_basic_block(BasicBlock *BB, Instruction *SplitPt, rust::Str Name) {
    StringRef NameRef(Name.data(), Name.size());
    return BB->splitBasicBlock(SplitPt->getIterator(), NameRef);
}

Instruction *ir_first_insertion_pt(BasicBlock *BB) {
    auto It = BB->getFirstInsertionPt();
    return It == BB->end() ? nullptr : &*It;
}

Instruction *ir_first_non_phi_or_dbg_or_alloca(BasicBlock *BB) {
    auto It = BB->getFirstNonPHIOrDbgOrAlloca();
    return It == BB->end() ? nullptr : &*It;
}

void ir_move_inst_before(Instruction *I, Instruction *Before) {
    I->moveBefore(*Before->getParent(), Before->getIterator());
}

void ir_move_inst_to_first_insertion_pt(Instruction *I, BasicBlock *BB) {
    auto InsertPt = BB->getFirstInsertionPt();
    if (InsertPt == BB->end()) {
        return;
    }
    I->moveBefore(*BB, InsertPt);
}

Instruction *ir_demote_reg_to_stack(
    Instruction *I, bool volatile_loads, Instruction *alloca_pt) {
#if LLVM_VERSION_MAJOR >= 19
    std::optional<BasicBlock::iterator> Pt = std::nullopt;
    if (alloca_pt) {
        Pt = alloca_pt->getIterator();
    }
    return llvm::DemoteRegToStack(*I, volatile_loads, Pt);
#else
    return llvm::DemoteRegToStack(*I, volatile_loads, alloca_pt);
#endif
}

Instruction *ir_demote_phi_to_stack(Instruction *Phi, Instruction *alloca_pt) {
    auto *PN = dyn_cast<PHINode>(Phi);
    if (!PN) {
        return nullptr;
    }
#if LLVM_VERSION_MAJOR >= 19
    std::optional<BasicBlock::iterator> Pt = std::nullopt;
    if (alloca_pt) {
        Pt = alloca_pt->getIterator();
    }
    return llvm::DemotePHIToStack(PN, Pt);
#else
    return llvm::DemotePHIToStack(PN, alloca_pt);
#endif
}

bool ir_may_throw(const Instruction *I) {
    return I->mayThrow();
}

bool ir_may_have_side_effects(const Instruction *I) {
    return I->mayHaveSideEffects();
}

bool ir_is_static_alloca(const Instruction *I) {
    if (const auto *AI = dyn_cast<AllocaInst>(I)) {
        return AI->isStaticAlloca();
    }
    return false;
}

bool ir_is_used_outside_of_block(const Instruction *I, const BasicBlock *BB) {
    return I->isUsedOutsideOfBlock(BB);
}

bool ir_gep_index_is_struct(const Instruction *GEP, uint32_t operand_no) {
    const auto *GEPInst = dyn_cast<GetElementPtrInst>(GEP);
    if (!GEPInst || operand_no == 0 || operand_no >= GEPInst->getNumOperands()) {
        return false;
    }
    uint32_t cur_op = 1;
    for (auto GTI = gep_type_begin(GEPInst), GTE = gep_type_end(GEPInst);
         GTI != GTE; ++GTI, ++cur_op) {
        if (cur_op == operand_no) {
            return GTI.isStruct();
        }
    }
    return false;
}

Value *ir_switch_case_value(Instruction *I, uint32_t idx) {
    auto *SI = dyn_cast<SwitchInst>(I);
    if (!SI || idx >= SI->getNumCases()) {
        return nullptr;
    }
    auto It = SI->case_begin();
    std::advance(It, idx);
    return It->getCaseValue();
}

// === ModuleAnalysisManager 实现 ===

const CallGraph &mam_get_call_graph(const ModuleAnalysisManager &MAM, const Module &M) {
    auto &MutMAM = const_cast<ModuleAnalysisManager &>(MAM);
    auto &MutM = const_cast<Module &>(M);
    return MutMAM.getResult<CallGraphAnalysis>(MutM);
}

const CallGraph *mam_get_cached_call_graph(const ModuleAnalysisManager &MAM, const Module &M) {
    auto &MutM = const_cast<Module &>(M);
    return MAM.getCachedResult<CallGraphAnalysis>(MutM);
}

FunctionAnalysisManager &mam_get_function_analysis_manager(
    ModuleAnalysisManager &MAM, Module &M) {
    return MAM.getResult<FunctionAnalysisManagerModuleProxy>(M).getManager();
}

void mam_invalidate_module(
    ModuleAnalysisManager &MAM, Module &M, uint32_t preserved_mask) {
    MAM.invalidate(M, map_preserved_analyses(preserved_mask));
}

const GlobalsAAResult &mam_get_globals_aa(const ModuleAnalysisManager &MAM, const Module &M) {
    auto &MutMAM = const_cast<ModuleAnalysisManager &>(MAM);
    auto &MutM = const_cast<Module &>(M);
    return MutMAM.getResult<GlobalsAA>(MutM);
}

const GlobalsAAResult *mam_get_cached_globals_aa(const ModuleAnalysisManager &MAM, const Module &M) {
    auto &MutM = const_cast<Module &>(M);
    return MAM.getCachedResult<GlobalsAA>(MutM);
}

// === FunctionAnalysisManager 实现 ===

const DominatorTree &fam_get_dominator_tree(
    const FunctionAnalysisManager &FAM, const Function &F) {
    // SAFETY: FAM 与 F 在 PassManager::run 中原本即为非 const 对象；
    // AnalysisManager 内部使用 std::list<pair<AnalysisKey*, unique_ptr<ResultConceptT>>> 存储结果，
    // getResult 仅在未命中时追加节点，绝不会使已有分析引用失效。
    auto &MutFAM = const_cast<FunctionAnalysisManager &>(FAM);
    auto &MutF = const_cast<Function &>(F);
    return MutFAM.getResult<DominatorTreeAnalysis>(MutF);
}

const DominatorTree *fam_get_cached_dominator_tree(
    const FunctionAnalysisManager &FAM, const Function &F) {
    auto &MutF = const_cast<Function &>(F);
    return FAM.getCachedResult<DominatorTreeAnalysis>(MutF);
}

const PostDominatorTree &fam_get_post_dominator_tree(
    const FunctionAnalysisManager &FAM, const Function &F) {
    auto &MutFAM = const_cast<FunctionAnalysisManager &>(FAM);
    auto &MutF = const_cast<Function &>(F);
    return MutFAM.getResult<PostDominatorTreeAnalysis>(MutF);
}

const PostDominatorTree *fam_get_cached_post_dominator_tree(
    const FunctionAnalysisManager &FAM, const Function &F) {
    auto &MutF = const_cast<Function &>(F);
    return FAM.getCachedResult<PostDominatorTreeAnalysis>(MutF);
}

const LoopInfo &fam_get_loop_info(
    const FunctionAnalysisManager &FAM, const Function &F) {
    auto &MutFAM = const_cast<FunctionAnalysisManager &>(FAM);
    auto &MutF = const_cast<Function &>(F);
    return MutFAM.getResult<LoopAnalysis>(MutF);
}

const LoopInfo *fam_get_cached_loop_info(
    const FunctionAnalysisManager &FAM, const Function &F) {
    auto &MutF = const_cast<Function &>(F);
    return FAM.getCachedResult<LoopAnalysis>(MutF);
}

const GlobalsAAResult *fam_get_cached_globals_aa(
    const FunctionAnalysisManager &FAM, const Function &F) {
    const Module *M = F.getParent();
    if (!M) return nullptr;
    auto &MutFAM = const_cast<FunctionAnalysisManager &>(FAM);
    auto &MutF = const_cast<Function &>(F);
    const auto *Proxy =
        MutFAM.getCachedResult<ModuleAnalysisManagerFunctionProxy>(MutF);
    if (!Proxy) {
        const auto &ComputedProxy =
            MutFAM.getResult<ModuleAnalysisManagerFunctionProxy>(MutF);
        return ComputedProxy.getCachedResult<GlobalsAA>(*const_cast<Module *>(M));
    }
    return Proxy->getCachedResult<GlobalsAA>(*const_cast<Module *>(M));
}

void fam_invalidate_function(
    FunctionAnalysisManager &FAM, Function &F, uint32_t preserved_mask) {
    FAM.invalidate(F, map_preserved_analyses(preserved_mask));
}

// === 分析结果查询辅助函数 ===

bool dt_dominates_bb(const DominatorTree &DT, const BasicBlock *A, const BasicBlock *B) {
    return DT.dominates(A, B);
}

bool dt_strictly_dominates_bb(const DominatorTree &DT, const BasicBlock *A, const BasicBlock *B) {
    return DT.properlyDominates(A, B);
}

bool dt_is_reachable_from_entry(const DominatorTree &DT, const BasicBlock *BB) {
    return DT.isReachableFromEntry(BB);
}

bool pdt_dominates_bb(const PostDominatorTree &PDT, const BasicBlock *A, const BasicBlock *B) {
    return PDT.dominates(A, B);
}

bool pdt_strictly_dominates_bb(const PostDominatorTree &PDT, const BasicBlock *A, const BasicBlock *B) {
    return PDT.properlyDominates(A, B);
}

bool li_is_empty(const LoopInfo &LI) {
    return LI.empty();
}

size_t li_top_level_loops_count(const LoopInfo &LI) {
    return static_cast<size_t>(std::distance(LI.begin(), LI.end()));
}

uint32_t li_get_loop_depth(const LoopInfo &LI, const BasicBlock *BB) {
    return LI.getLoopDepth(BB);
}

bool li_is_loop_header(const LoopInfo &LI, const BasicBlock *BB) {
    return LI.isLoopHeader(BB);
}

// === 事务性快照、验证与回滚辅助 ===

struct FunctionSnapshot::Impl {
    std::unique_ptr<Module> owner;
    Function *backup = nullptr;

    ~Impl() {
        if (backup) {
            backup->dropAllReferences();
        }
    }
};

FunctionSnapshot::~FunctionSnapshot() {
    delete impl;
}

rust::String ir_verify_module(const Module &M) {
    std::string Err;
    raw_string_ostream OS(Err);
    if (verifyModule(M, &OS)) {
        OS.flush();
        return rust::String(Err);
    }
    return rust::String();
}

rust::String ir_verify_function(const Function &F) {
    std::string Err;
    raw_string_ostream OS(Err);
    if (verifyFunction(F, &OS)) {
        OS.flush();
        return rust::String(Err);
    }
    return rust::String();
}

rust::Vec<uint8_t> ir_snapshot_module(const Module &M) {
    SmallVector<char, 0> Buf;
    raw_svector_ostream OS(Buf);
    WriteBitcodeToFile(M, OS);
    rust::Vec<uint8_t> Out;
    Out.reserve(Buf.size());
    for (char Ch : Buf) {
        Out.push_back(static_cast<uint8_t>(Ch));
    }
    return Out;
}

rust::String ir_restore_module(Module &M, rust::Slice<const uint8_t> bytes) {
    if (bytes.empty()) {
        return rust::String("empty module snapshot");
    }
    StringRef Buf(reinterpret_cast<const char *>(bytes.data()), bytes.size());
    MemoryBufferRef MemBuf(Buf, M.getModuleIdentifier());
    Expected<std::unique_ptr<Module>> Parsed = parseBitcodeFile(MemBuf, M.getContext());
    if (!Parsed) {
        return rust::String(toString(Parsed.takeError()));
    }
    std::unique_ptr<Module> Restored = std::move(*Parsed);

    M.dropAllReferences();
    while (!M.aliases().empty()) {
        M.aliases().begin()->eraseFromParent();
    }
    while (!M.ifuncs().empty()) {
        M.ifuncs().begin()->eraseFromParent();
    }
    M.getFunctionList().clear();
    while (!M.globals().empty()) {
        M.globals().begin()->eraseFromParent();
    }

    SmallVector<NamedMDNode *, 16> OldNMDs;
    for (NamedMDNode &NMD : M.named_metadata()) {
        OldNMDs.push_back(&NMD);
    }
    for (NamedMDNode *NMD : OldNMDs) {
        M.eraseNamedMetadata(NMD);
    }
    M.getComdatSymbolTable().clear();

    M.setSourceFileName(Restored->getSourceFileName());
    M.setDataLayout(Restored->getDataLayout());
    M.setTargetTriple(Restored->getTargetTriple());
    M.setModuleInlineAsm(Restored->getModuleInlineAsm());

    // 先重建 Comdat 表并将恢复出的 GlobalObject 重新绑定到 M 的 Comdat 实例。
    for (const auto &Entry : Restored->getComdatSymbolTable()) {
        Comdat *Dst = M.getOrInsertComdat(Entry.first());
        Dst->setSelectionKind(Entry.second.getSelectionKind());
    }
    auto rebind_comdat = [&M](GlobalObject &GO) {
        if (Comdat *OldC = GO.getComdat()) {
            GO.setComdat(M.getOrInsertComdat(OldC->getName()));
        }
    };
    for (GlobalVariable &GV : Restored->globals()) {
        rebind_comdat(GV);
    }
    for (Function &F : Restored->functions()) {
        rebind_comdat(F);
    }

    while (!Restored->globals().empty()) {
        GlobalVariable *GV = &*Restored->globals().begin();
        GV->removeFromParent();
        M.insertGlobalVariable(GV);
    }
    M.getFunctionList().splice(M.getFunctionList().end(), Restored->getFunctionList());
    while (!Restored->aliases().empty()) {
        GlobalAlias *OldGA = &*Restored->aliases().begin();
        std::string Name = OldGA->getName().str();
        OldGA->setName("");
        GlobalAlias *NewGA = GlobalAlias::create(
            OldGA->getValueType(),
            OldGA->getAddressSpace(),
            OldGA->getLinkage(),
            Name,
            OldGA->getAliasee(),
            &M);
        NewGA->setVisibility(OldGA->getVisibility());
        NewGA->setDLLStorageClass(OldGA->getDLLStorageClass());
        NewGA->setThreadLocalMode(OldGA->getThreadLocalMode());
        NewGA->setUnnamedAddr(OldGA->getUnnamedAddr());
        NewGA->setDSOLocal(OldGA->isDSOLocal());
        OldGA->replaceAllUsesWith(NewGA);
        OldGA->eraseFromParent();
    }
    while (!Restored->ifuncs().empty()) {
        GlobalIFunc *OldGI = &*Restored->ifuncs().begin();
        std::string Name = OldGI->getName().str();
        OldGI->setName("");
        GlobalIFunc *NewGI = GlobalIFunc::create(
            OldGI->getValueType(),
            OldGI->getAddressSpace(),
            OldGI->getLinkage(),
            Name,
            OldGI->getResolver(),
            &M);
        NewGI->setVisibility(OldGI->getVisibility());
        NewGI->setDLLStorageClass(OldGI->getDLLStorageClass());
        NewGI->setUnnamedAddr(OldGI->getUnnamedAddr());
        NewGI->setDSOLocal(OldGI->isDSOLocal());
        OldGI->replaceAllUsesWith(NewGI);
        OldGI->eraseFromParent();
    }

    for (NamedMDNode &SrcNMD : Restored->named_metadata()) {
        NamedMDNode *DstNMD = M.getOrInsertNamedMetadata(SrcNMD.getName());
        for (MDNode *Op : SrcNMD.operands()) {
            DstNMD->addOperand(Op);
        }
    }
    SmallVector<NamedMDNode *, 16> RestoredNMDs;
    for (NamedMDNode &NMD : Restored->named_metadata()) {
        RestoredNMDs.push_back(&NMD);
    }
    for (NamedMDNode *NMD : RestoredNMDs) {
        Restored->eraseNamedMetadata(NMD);
    }
    Restored->getComdatSymbolTable().clear();

    return rust::String();
}

std::unique_ptr<FunctionSnapshot> ir_snapshot_function(const Function &F) {
    if (F.isDeclaration()) {
        return nullptr;
    }
    const Module *Parent = F.getParent();
    if (!Parent) {
        return nullptr;
    }
    auto Impl = std::make_unique<FunctionSnapshot::Impl>();
    Impl->owner = std::make_unique<Module>("__llvm_pass_fn_snap", F.getContext());
    Impl->owner->setDataLayout(Parent->getDataLayout());
    Impl->owner->setTargetTriple(Parent->getTargetTriple());

    Function *Backup = Function::Create(
        F.getFunctionType(),
        F.getLinkage(),
        F.getAddressSpace(),
        F.getName(),
        Impl->owner.get());
    ValueToValueMapTy VMap;
    auto DestArg = Backup->arg_begin();
    for (const Argument &SrcArg : F.args()) {
        DestArg->setName(SrcArg.getName());
        VMap[&SrcArg] = &*DestArg;
        ++DestArg;
    }
    SmallVector<ReturnInst *, 8> Returns;
    CloneFunctionInto(Backup, &F, VMap, CloneFunctionChangeType::LocalChangesOnly, Returns);
    Impl->backup = Backup;
    return std::make_unique<FunctionSnapshot>(Impl.release());
}

rust::String ir_restore_function(Function &F, const FunctionSnapshot &snap) {
    if (!snap.impl || !snap.impl->backup) {
        return rust::String("missing function snapshot");
    }
    Function *Backup = snap.impl->backup;
    F.deleteBody();
    F.setAttributes(Backup->getAttributes());
    F.setCallingConv(Backup->getCallingConv());
    F.setAlignment(Backup->getAlign());
    F.setSection(Backup->getSection());
    F.setPersonalityFn(Backup->hasPersonalityFn() ? Backup->getPersonalityFn() : nullptr);

    ValueToValueMapTy VMap;
    auto DestArg = F.arg_begin();
    for (const Argument &SrcArg : Backup->args()) {
        DestArg->setName(SrcArg.getName());
        VMap[&SrcArg] = &*DestArg;
        ++DestArg;
    }
    SmallVector<ReturnInst *, 8> Returns;
    CloneFunctionInto(&F, Backup, VMap, CloneFunctionChangeType::LocalChangesOnly, Returns);
    return rust::String();
}

} // namespace llvm_pass
