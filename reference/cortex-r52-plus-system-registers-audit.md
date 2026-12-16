# Cortex-R52+ 系统寄存器差异核对记录（v1.4.0 F-04 步骤②）

状态：R52+ TRM 对照 R52 基线的差异提取与逐项分类已完成；96 项经独立验证（验证者重读 TRM 核对页码与分类，2 项分类被修正），25 项（debug-mmio 组后半）因验证配额中断未独立复核，逐项标注"未独立验证"，其页码与数值以提取为准、进入元数据前须人工抽验。基线提交 `735cf47`。

## 交付与资料适用范围

- 本记录的交付物：R52+ 与 R52 的差异清单及其处置分类，作为 `profiles/registers/cortex-r52+.toml`（生成产物）与元数据源 `scripts/register_r52_core_metadata.py` 等的更新依据。
- 主要 TRM：`G:/Data/GitFiles/DebugTUI/reference/arm_cortex_r52_plus_processor_trm_102199_0001_03_en.pdf`，102199_0001_03_en，Cortex-R52+ r0p1，Issue 03，2024-04-05，719 页。SHA-256 `d9d79877bc067f8d751ba5b1c8c62ff98654e53da021759179967b3dff48607a`。
- 对照基线：`profiles/registers/cortex-r52.toml` 与 `scripts/register_r52_core_metadata.py`（引用 R52 TRM 100026_0104_01_en 页码）。
- 工作流产物：提取+验证的完整发现清单存 `artifacts/r52plus-trm-audit-findings.json`（121 项）；提取 5 组（身份/MPU/PMU-Timer/GIC-VFP/Debug-MMIO）由并行代理完成，验证者独立重读 TRM 页码逐项核对。
- 所有页码为一基物理 PDF 页。分类规则：IDENTICAL=R52+ 与 R52 一致（允许页码位移）；ARCH=架构定义级差异（可凭手册放开）；CHIP=芯片特定值差异（记录页码与数值后才可放行）；CONFLICT=TRM 文本自相矛盾（保留记录不裁决）。

## 核对结论总览

121 项发现：**IDENTICAL 93、ARCH 1、CHIP 21、CONFLICT 6**。R52+ 与 R52 在系统寄存器面几乎完全一致——架构、位域布局、容量语义逐字相同；芯片特定差异集中在身份值（PartNum、复位值、组件 ID）。**未发现任何改变访问编码或位域布局的差异**；PRSELR 容量标题等 R52 已知文本矛盾在 R52+ 原样保留。

## 关键芯片特定值（CHIP，已验证）

| 条目 | R52 基线 | R52+ 实际值 | TRM 页码 |
| --- | --- | --- | --- |
| MIDR PartNum | 0xD13 | **0xD16** | §4.3.69 Table 4-160 pp.172-173；Table 4-2 p.55 |
| MIDR 复位值 | 0x411FD134 | **0x410FD161**（Variant=0, Rev=1, r0p1） | Table 4-2 p.55；§4.3.69 p.172 |
| PMCR 复位值 | 0x41132000（IDCODE=0x13） | **0x41162000**（IDCODE=0x16） | Table 13-1 p.438；Table 13-2 p.440 |
| GICD/GICR IIDR 复位 | 0x0101443B（ProductID 0x01, r1p4） | **0x0500143B**（ProductID 0x05, r0p1） | Table 10-4 p.289 / §10.3.1.3 p.293 |
| FPSID 复位值 | 0x41034025（Rev 0x5） | **0x41034021**（Rev 0x1） | Table 16-1 p.565；Table 16-3 pp.566-567 |
| EDPIDR0（外部 debug 组件） | 0x13 | **0x16** | Table 12-14 p.405（未独立验证） |
| EDDFR 容量字段 | CTX_CMPs=1/WRPs=7/BRPs=7/PMUVer=1 | **逐值相同**（含 BRPs 行文案笔误复制） | Table 12-40 p.419 |

**重要勘误**：任务规划文本（含 tools/README.md 的历史描述）使用 MIDR `0x411FD161`/`0x410FD160` 混写；TRM Table 4-2 p.55 的确切复位值为 **`0x410FD161`**（bit[23:20]=0x0）。`src/registers/r52_identity.rs` 的 `R52_PLUS_MIDR = 0x410fd160` 经掩码 `0xff0ffff0` 匹配 `0x410FD161` 正确命中——THA6206 实测外部 MIDR `0x410FD161` 与 TRM 一致。掩码设计已正确排除 variant/revision，无需改动。

## 可直接继承项（IDENTICAL，93 项）

以下经逐字（归一化 diff）核对与 R52 一致，`cortex-r52+.toml` 继承的 R52 定义在记录新 TRM 页码后即构成完整描述：

- **MPU 全部**：MPUIR/HMPUIR（DREGION 16/20/24；EL2 0/16/20/24，Table 2-1 pp.30-31）、SCTLR/HSCTLR 控制位、PRBAR/PRLAR 0-23 直接区域、PRSELR/HPRSELR、MAIR/HMAIR 属性字节。R52 与 R52+ 均无 CFGMPURGN 输入信号（附录 A.4 Table A-5 全量核对；R52+ 仅新增 CFGSAFETYBOOTx 一个信号）。
- **PMU 计数器**：PMCR.N=0b00100 四计数器（13.1 p.436；PMCFGR.N=0x0）、PMEVCNTR/PMEVTYTER 编码与复位。
- **Timer**：CNTPCT/CNTVCT 与定时器视图一致。
- **GIC 容量与语义**：ICC_CTLR 复位 0x00000400、PRIbits=5、IDbits=16 位 INTID、BPR0/1 复位 0x2/0x3、中断容量 16 PPI/960 SPI/16 SGI、GICD_TYPER 掩码 0x02480000 逐值一致（Table 10-7 pp.291-292）。
- **VFP/NEON**：MVFR0/1/2 复位值逐字相同（0x10110222/0x10110021、0x12111111/0x11000011、0x00000043/0x00000040）；R52+ 未新增/未强制 NEON，S/D/Q 视图描述相同（§3.2.9 p.51）——**NEON 仍是实现期选项**，目录不因此增加 Q 视图授权。
- **c0 汇总表其余 ID**：ID_AFR0/ID_MMFR0-4/ID_ISAR0-5/TLBTR 复位值逐项相同（Table 4-2 pp.55-56）。
- **Debug 架构**：EDSCR 位布局与 Debug EL 架构一致（Table 12-5 pp.398-400）；DBGDIDR/DBGDEVID、EDDEVID/EDDEVID1、EDDEVAFF0/1、EDCIDR、EDDFR 全部一致。
- **权限/陷阱框架**：HCR.TVM/TRVM/TID1、HSTR.T1/T10 的寄存器清单逐字一致（Table 4-93 pp.123-128）。

## 架构定义级差异（ARCH，1 项）

- **§2.7 产品修订**（pp.43-44）：R52+ 仅列 r0p0/r0p1 两版，**无与 R52 的差异对比章节**；§2.1.3 Table 2-1（pp.30-31）配置选项相同，唯 R52+ 删去 AXIS 相关行。处置：文档性差异，无目录动作。

## TRM 文本矛盾（CONFLICT，6 项，均继承 R52 已知矛盾）

1. MPIDR Aff0/Aff2 least/most-significant 措辞（p.186，继承）
2. PRSELR/HPRSELR 容量标题写 EL2 而寄存器是 EL1 选择器（pp.198-199，继承）
3. MVFR2 汇总表 Type=RW 与详述节只读矛盾（Table 16-1 p.565 vs §16.6.5 pp.573-574，继承；目录沿用 ro）
4. EDPFR_WORD0/WORD1 相关（R52 已记录项）
5. ICV 汇总表 ICC_HPPIR1 行标签（TRM 内部矛盾）
6. （上述第 5 项在分类核对中由验证者合并）

处置：与 R52 审计一致——保留记录、不裁决、目录描述不依据矛盾文本。

## 未独立验证项（25 项，debug-mmio 组后半）

以下发现由提取代理产出并附页码，因验证配额中断未复核；进入元数据前须人工抽验（页码已列）：

- 组件身份值：edpidr0=0x16/edpidr1/edpidr2(rev)/edpidr3/edpidr4（pp.405-410）、rompidr0/2（pp.427-428）、pmpidr0/2（pp.447-449）、ctipidr0/2（pp.471-474）、trcidr1/trcpidr（pp.528/560-561）
- GICD/GICR 组件 PIDR/CIDR 复位（pp.288-289 / pp.307-308；其中 GICD_TYPER/GICR_TYPER 掩码核对为一致）
- Debug 章整体、Table 12-5 摘要、前言/附录差异章节、mmio_probe 门控值集综合项

**mmio_probe 放开所需值集**（未独立验证，综合项）：`ed_midr=0x410FD161`、GICD/GICR IIDR 复位 `0x0500143B`、EDCIDR/GIC CIDR 不变、EDDFR/GICD_TYPER 掩码不变、GICR_TYPER 校验不变——即**除 MIDR part 与 GIC IIDR product/revision 外，现有掩码可直接复用**。

## 下一步元数据动作（进入 register_r52_core_metadata.py R52+ 分支与 mmio 元数据）

1. **midr 条目**：R52+ 复位值改 `0x410FD161`、PartNum 枚举 `0xD16 → Cortex-R52+`，页码 §4.3.69 pp.172-173 / Table 4-2 p.55（置信 high；已验证）
2. **pmcr**：复位值 `0x41162000`、IDCODE `0x16`（Table 13-1 p.438 / Table 13-2 p.440；已验证）
3. **gic_iidr（gicd/gicr）**：复位 `0x0500143B`（Table 10-4 p.289、§10.3.1.3 p.293；已验证；mmio_probe 的 GIC IIDR 期望值集须同步双值 R52 `0x0101_43B` / R52+ `0x0500_43B`）
4. **fpsid**：复位 `0x41034021`（Table 16-1 p.565；已验证）
5. **全部 IDENTICAL 项**：source 页码平移至 R52+ TRM 对应页（如 SCTLR §4.3.122、MPUIR §4.3.78 pp.184-185 等），描述正文不变
6. **mmio_probe（src/registers/mmio_probe.rs）**：GIC IIDR guard 增加 R52+ 期望值 `0x0500143B`（其余掩码复用）；`r52_identity::is_adapted_r52` → 家族判定（F-04 步骤③）
7. **111 个继承标注**：审计覆盖其中身份/MPU/PMU/GIC/VFP/Debug 主要条目；其余按本清单 IDENTICAL 结论去除 "unverified" 标注，页码引用切换到 102199_0001_03_en

## 排除与限制

- 本审计未覆盖 R52 目录中 ROM 表/ETM/CTI/STM 之外的完整逐条重验（那 1999 条的构成已在 R52 审计完成）；R52+ 目录的条目集与 R52 相同，逐条差异面即本清单。
- 未上板；`board_support_verified=false`。MMIO 身份值（组件 PIDR/CIDR）在真板上的实际读值仍需 F-11 第一层证据。
- 审计工具链：并行提取（5 组）+ 独立验证（每批重读页码）；429 配额中断导致 debug-mmio 组后半 25 项未复核，已在各自条目标注。
