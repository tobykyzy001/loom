# Loom 后续完善路线导航

- **文档职责**：为后续需求找到对应的实施契约，不重复维护一份已关闭的缺陷清单，也不作为协议或测试通过证明。
- **关闭范围**：2026-11-28 审查中的连接安全、配对预检、身份/事务、阻塞 I/O、Notify、分页、PWA、超时与缓存、重复撤权威胁、JS 单一来源和短期仓库治理均已完成并验收（2026-12-04）。原始问题及它们当时的约束保存在 [已解决归档](archive/2026-11-28_RESOLVED_ISSUES.md)。
- **验收记录**：实现、定向返回码及未验证平台边界见 [IMPLEMENTATION_STATUS](IMPLEMENTATION_STATUS.md)，单机确定性基线见 [DETERMINISTIC_BASELINE](DETERMINISTIC_BASELINE.md)。归档中的历史命令计数不外推为新的全平台证明。

## 后续工作的唯一执行入口

### M0.5：真实可用闸门与并行工程治理

以下未完事项统一由 [M0_5_GATE_PLAN](M0_5_GATE_PLAN.md) 管理范围和并行顺序，不再使用旧 P0/P1/P2 标签表示已解决缺陷：

- `A-1`：生产路径的 Fixture 隔离、DSH 能力与版本协商。
- `A-2`：Live LLM 预算、配额和熔断护栏。
- `A-3`：Concierge 只读 Plan 草案层；草稿与 Grant、Ticket、Assignment 严格分离。
- `A-4`：首个真实 IM 渠道和人工审批闭环。
- `A-5`：Live 资料及独立 Worktree 编程任务、iOS/Android 真机生命周期验收。
- `B-1`：`api.rs`、`workspace.ts` 的模块化拆分，保持路由、错误码、权限和状态语义。
- `B-2`：后续主文档瘦身归档及临时证据链接清理。
- `B-3`：按需拆分 `maintenance.rs`。

M0.5 的外部条件由该计划列明；真实 IM、Live Provider、预算阈值及真实移动设备访问尚未验收，不把长期事项当作当前已完成。

## M1 & M2：设备感知、跨平台与双机部署

- M1：支持 Linux / Windows 实际设备库存，验证真实本地图像运行时或如实的能力缺口，不把单张 macOS 探针扩展成全平台支持。
- M2：双物理 Host 的加密、断线恢复、Lease fencing、跨机大 Artifact 直传和 `/nodes/effects/reconcile` 双向协议。
- M2：多 OS/架构的包签名、选择性安装、健康检查、回滚与受审计的运维 Bootstrap。运维登记不等于后续业务 Grant。

## M3–M6：按既定里程碑演进

- M3：通用 Pipeline、真实模型治理和开放工作流。
- M4：第二类真实 Harness、企业／个人 Worker 隔离与 Tauri 桌面壳。
- M5：可审阅、可撤回的习惯与 Skill 建议，持久保存不等于持续执行授权。
- M6：版本化公开协议、连接器兼容审查和正式发布准备。

## 后续遗留的候选方向（待独立评估与入里程碑）

- 客户端长期管理 Token 的分端短期会话、轮换与吊销优先使用平台支持的安全凭据机制；不把长期明文浏览器存储直接推广为长期 OS 凭据。该改动另需独立迁移路径，不与本轮连接修复合并。
- 设备/任务的轻量事件通知（SSE/WebSocket）可作为后续相应里程碑独立评估，不能将单个 Node Notify 的持续可用性与全工作区推送混为一谈。
- 工程拆分时不得删除现有权限／副作用／重启负例，也不得把 Unknown Effect 重新写成普通 failed 或 succeeded。
