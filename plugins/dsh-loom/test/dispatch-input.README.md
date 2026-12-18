# dispatch_input 专项

`dispatch-input.test.js` 验证 `loom.dispatch-upstream-input.v1` 的完整结构与实时 UTF-8 SHA-256/size 校验、依赖次序、稳定准入快照、ACK 前预算、双源拒绝和单 256 KiB / 总 512 KiB 边界。正向用例使用隔离目录与 mocked DSH Agent，保留真实 ordinary read v2 / bounded edit 字节证明，并断言只读 prompt 注入及全部新 Artifact 的有序 `parents`、`artifact_refs`；dispatch 投影移除旧单数 `artifact_ref`。未调用真实模型或跨机服务。

定向运行：`node --test test/dispatch-input.test.js`。
