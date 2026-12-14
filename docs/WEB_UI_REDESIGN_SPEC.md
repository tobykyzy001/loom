# Loom Web 前端视觉与交互重构设计方案（DSH 执行规范）

- **文档职责**：定义 `apps/web`（`http://127.0.0.1:8787/`）前端界面的视觉系统、布局架构、组件重构细则与零回归验收契约，供本地 DSH 直接按波次实施。
- **适用范围**：仅限 `apps/web/src/` 下的样式系统与 Vue 模板结构优化；**不修改**任何 `/api/v1` 请求/响应协议、权限与对账语义、Service Worker 缓存契约或 `plugins/dsh-loom` 现有未提交改动。
- **关联文档**：产品体验原则见 [`../vision.md`](../vision.md)，工程与测试分层约束见 [`../AGENTS.md`](../AGENTS.md)，浏览器自动化契约见 [`../tests/browser/README.md`](../tests/browser/README.md)。

---

## 1. 现状诊断：为什么当前页面“丑”且难用？

基于对 `apps/web/src/styles.css`、`App.vue` 及全部视图组件的逐行审计，当前界面存在 **5 个核心视觉与结构缺陷**：

### 1.1 严重的全站“灰紫雾霾色”与低对比度灾难
- `styles.css` 虽然在 `:root` 定义了 `--ink: #1e2430`，但在第 170–440 行对卡片标题、正文、弹窗、表单标签硬编码了大量**低饱和粉紫灰色**（如 `#92719a`、`#a17aad`、`#9877a5`、`#a181b2`、`#b298c3`、`#ae8ebe`、`#9679a9`）。
- 白底（`#ffffff` / `#fffdff`）配 `#a181b2` 或 `#b298c3` 正文的对比度仅为 **2.1:1 ~ 3.1:1**（远低于 WCAG AA 正文 `4.5:1` 标准），导致整个页面像蒙了一层紫灰色雾霾，既不专业又极易视觉疲劳。

### 1.2 桌面端字号极端微型化（7px–10px 泛滥）
- 全站有 **60+ 处**桌面端样式使用了 `7px`、`8px`、`9px`、`10px` 字号（例如 `.worker-heading .status-badge { font-size: 7px }`、`.worker-heading h3 { font-size: 8px }`、`.status-badge { font-size: 9px }`、`.nav-item / .filter-tab / .kind-button { font-size: 10px }`），而 `.conversation-intro > h1` 却高达 `35px–40px`、`.composer > textarea` 为 `18px`。
- 缺乏 `13px–15px` 的黄金阅读字号梯队，导致标题巨大、控件与元数据却像蚂蚁字一样难以辨认。

### 1.3 首屏桌面布局断层（CSS 块级流 Bug）
- 在 `App.vue` 中，当处于默认首页（`state.page === 'conversation'` 且 `!ticketOpen`）时，`#workspace-content` **没有开启双栏 Flex/Grid**（仅 `.has-selected-ticket` 时才设置 `display: flex`）：
  1. `.conversation-column`（`max-width: 800px`）偏左排列，右侧留下大片空白；
  2. `<ActivityPanel />`（`width: 267px; border-left: 1px solid`）没有出现在右侧栏，而是**掉到了任务列表正下方的新起一行**，孤零零贴在左下方；
  3. `<button class="source-open-button">打开受限 Source</button>` 继续掉在 `ActivityPanel` 下方成为孤立按钮；
  4. `.planner-entry` 在 `styles.css` 中**没有任何样式定义**，按钮与说明文字紧贴无间距；展开 `PlanDraftEditor.vue` 后，12+ 个未包裹 `.field` 的原生 `<input>` 与 `<select>` 裸露堆叠成一面原始表单墙。

### 1.4 “防御性协议免责声明”淹没主操作流
- `TicketComposer.vue` 在用户还没输入一句话之前，就在同一个卡片内平铺了 8 层元素：置于卡片顶部的“读取路径（可选）”灰框、标题栏、输入框、项目栏、类型栏、只读提示条、`Live 默认关闭` 长段警告框、默认撑开外框的 `BOUNDED BUDGET POLICY` 护栏框、底部待执行免责声明。
- 这违背了 `vision.md`“简洁入口 + 逐层深入”的渐进式披露（Progressive Disclosure）原则，把轻量任务入口做成了繁琐的后台审批表。

### 1.5 导航壳层冗余与装饰符号违和
- 左侧 `83px` 窄边栏纵向硬塞了 9 个“图标+10px小字”按钮 + 底部衬线体（Georgia）棕色圆形头像，同时顶栏 `82px` 右侧又重复渲染了一次一模一样的头像与用户名。
- 顶栏与问候语中的旋转星号 `✧`、`8px` 大写英文副标题 `ALL YOUR WORK, ONE PLACE`，以及散落在代码各处的非整数像素（`83px`、`82px`、`267px`、`49px`、`29px`、`37px`）破坏了本地算力与权限协作工具应有的精密感。

---

## 2. 设计目标与视觉语言定位

### 2.1 美学方向：**Tactile Precision（精密工作台风格）**
参考 **Linear / Claude Workbench / Raycast** 的现代桌面级生产力工具质感：
1. **中性冷灰白分层画布 + 高对比度纯正墨色文字**：全面清除粉紫灰色正文与标题；文字只用高可读性的深石板墨色梯队（`#111827` / `#4B5563` / `#6B7280`）。
2. **克制的单一品牌强调色（Electric Indigo `#4F46E5`）**：紫色/靛蓝**仅**用于主操作按钮（Primary CTA）、当前激活导航态、输入框 Focus Ring 和链接，绝不染指普通卡片标题和说明正文。
3. **渐进式披露（Progressive Disclosure）**：首屏聚焦“目标输入 → 项目与模式选择 → 提交”；可选路径、预算护栏、Plan 草案、受限 Source 与底层协议说明保持触手可及但退居次级视觉层级。
4. **工程级对齐与 4px/8px 栅格**：所有间距、圆角、字号、行高严格收敛到统一 Design Tokens，等宽字体（UUID / SHA-256 / 路径 / Lease）使用精致的浅底胶囊或代码块承载。

---

## 3. 全局 Design Tokens 规范（替换 `styles.css` `:root`）

DSH 实施时，首先在 `apps/web/src/styles.css` 建立以下标准 CSS 变量体系，并**全局清理所有硬编码的 `#9x7xxx` / `#ax8xxx` / `#bx9xxx` 紫灰文字色**：

```css
:root {
  /* 字体栈：优先现代无衬线与等宽代码字体（纯本地系统字体，零外部 CDN 请求） */
  --font-sans: -apple-system, BlinkMacSystemFont, "SF Pro Text", "PingFang SC", "Hiragino Sans GB", "Microsoft YaHei", system-ui, sans-serif;
  --font-mono: "SF Mono", "SFMono-Regular", ui-monospace, Menlo, Monaco, Consolas, "Liberation Mono", monospace;

  /* 画布与表面分层（Layered Neutral Surfaces） */
  --bg-canvas: #f4f5f7;        /* 全局底色：清爽冷灰白 */
  --bg-sidebar: #eceef2;       /* 侧边导航栏底色：微深半阶，形成自然分区 */
  --bg-surface: #ffffff;       /* 主卡片 / Composer / 侧栏面板底色 */
  --bg-subtle: #f8f9fb;        /* 次级内嵌块 / 代码区 / 折叠详情底色 */
  --bg-hover: #f1f3f6;         /* 列表与次级按钮悬停态 */
  --bg-active: #eef2ff;        /* 导航激活 / 选中行浅靛蓝底色 */

  /* 文本色彩层级（全部满足 WCAG AA >= 4.5:1 对比度） */
  --text-primary: #111827;     /* 主标题、正文、表单输入值（对比度 17:1） */
  --text-secondary: #4b5563;   /* 副标题、卡片描述、次级标签（对比度 7.5:1） */
  --text-tertiary: #6b7280;    /* 时间戳、辅助提示、次要元数据（对比度 4.8:1） */
  --text-on-brand: #ffffff;

  /* 品牌主色（Electric Indigo） */
  --brand: #4f46e5;
  --brand-hover: #4338ca;
  --brand-soft: #eef2ff;
  --brand-border: #c7d2fe;
  --focus-ring: 0 0 0 3px rgba(79, 70, 229, 0.18);

  /* 边框与分割线 */
  --border-subtle: #e5e7eb;
  --border-strong: #d1d5db;

  /* 语义状态色（高辨识度、带 1px 描边的现代胶囊体系） */
  --success-fg: #065f46;
  --success-bg: #ecfdf5;
  --success-border: #a7f3d0;
  --success-dot: #10b981;

  --warning-fg: #92400e;
  --warning-bg: #fffbeb;
  --warning-border: #fde68a;
  --warning-dot: #f59e0b;

  --danger-fg: #991b1b;
  --danger-bg: #fef2f2;
  --danger-border: #fecaca;
  --danger-dot: #ef4444;

  --neutral-fg: #374151;
  --neutral-bg: #f3f4f6;
  --neutral-border: #e5e7eb;
  --neutral-dot: #9ca3af;

  /* 阴影层级 */
  --shadow-xs: 0 1px 2px rgba(17, 24, 39, 0.04);
  --shadow-card: 0 1px 3px rgba(17, 24, 39, 0.06), 0 1px 2px rgba(17, 24, 39, 0.03);
  --shadow-composer: 0 4px 16px -2px rgba(17, 24, 39, 0.06), 0 1px 3px rgba(17, 24, 39, 0.04);
  --shadow-modal: 0 20px 48px -12px rgba(17, 24, 39, 0.20), 0 0 0 1px rgba(17, 24, 39, 0.06);

  /* 圆角体系 */
  --radius-sm: 6px;
  --radius-md: 8px;
  --radius-lg: 12px;
  --radius-xl: 16px;

  /* 兼容现有变量别名映射（防止局部 scoped CSS 失效） */
  --paper: var(--bg-canvas);
  --card: var(--bg-surface);
  --ink: var(--text-primary);
  --muted: var(--text-secondary);
  --faint: var(--text-tertiary);
  --purple: var(--brand);
  --purple-dark: var(--brand-hover);
  --purple-soft: var(--brand-soft);
  --line: var(--border-subtle);
  --green: var(--success-dot);
  --green-bg: var(--success-bg);
  --orange: var(--warning-fg);
  --orange-bg: var(--warning-bg);
  --red: var(--danger-fg);
  --red-bg: var(--danger-bg);
  --mono: var(--font-mono);
}
```

### 3.1 字号与排版铁律（消灭 `< 11px` 蚂蚁字）

| 层级 | 字号 / 行高 / 字重 | 适用元素 |
| --- | --- | --- |
| **Page Title (`h1`)** | `26px` / `1.3` / `650` (`letter-spacing: -0.02em`) | 页面主标题、TicketDetail 任务标题（取代原先突兀的 `35px–40px`） |
| **Modal / Hero Title** | `20px` / `1.35` / `620` | 模态框标题 `h2` |
| **Section / Card Heading** | `15px–16px` / `1.4` / `600` | 卡片标题（任务列表、项目卡、节点名称、交付产物标题） |
| **Composer Input** | `15px` / `1.6` / `400` | `TicketComposer` 主任务输入框 |
| **Body / Form Controls** | `14px` / `1.6` / `400` | 普通正文、输入框、下拉框、Ticket 列表摘要 |
| **UI Controls / Secondary** | `13px` / `1.5` / `500` | 按钮、侧栏导航项、Tab 标签、属性列表 `dd` |
| **Meta / Badge / Mono** | `12px` / `1.45` / `500` | 状态胶囊、时间戳、辅助说明 `.hint`、键名 `dt`、UUID / SHA-256（窄屏代码块最低允许 `11px`，**严禁出现 `7px–10px`**） |

---

## 4. 核心壳层与页面布局重构方案

### 4.1 桌面端导航与顶栏（`App.vue` + `.loom-app`）

1. **升级左侧导航栏（`216px` 宽左对齐现代侧栏，平板端自适应收缩）**：
   - **桌面端（`> 1080px`）**：`grid-template-columns: 216px minmax(0, 1fr)`；侧栏采用 `--bg-sidebar: #eceef2` 与右侧 `1px solid var(--border-subtle)`。
   - **品牌区**：顶部横向并排展示 `brand-mark` 图标 + `loom.` 字标（左对齐，高度与顶栏 `56px` 对齐），干净利落。
   - **导航项横向排布**：`.nav-item` 改为 `flex-direction: row; gap: 10px; padding: 8px 12px; font-size: 13px; font-weight: 500; border-radius: 8px; justify-content: flex-start;`。默认文字色 `--text-secondary`，悬停 `--bg-hover`，激活态 `background: #ffffff; color: var(--brand); box-shadow: var(--shadow-xs); font-weight: 600;`。
   - **视觉分组间距**：在保持 `<nav class="main-nav" aria-label="工作空间">` 内 8 个按钮顺序与文本不变的前提下，通过 CSS（例如 `:nth-child(2)`、`:nth-child(6)` 的 `margin-bottom: 10px` 与上方 `1px solid var(--border-subtle)` 分割线）自然形成「对话 / 活动」→「设备 / 项目 / 部署」→「记忆 / 技能 / 权限」三段节奏。
   - **消除双重头像冗余**：底部保留 `帮助` 导航项；将左侧栏底部的 Georgia 衬线棕色圆头像移除（或简化为紧凑连接状态卡，保留 `aria-label="个人工作空间与连接设置"` 若测试引用——核对后仅顶栏或侧栏保留统一入口；为兼容所有选择器，若保留 `.sidebar-avatar` 按钮可做成侧栏底部整行账户卡 `[头像] 个人工作空间`，顶栏右侧则专注展示「节点在线状态胶囊 + 协议版本 + 刷新按钮 + 连接设置按钮」）。
   - **中屏（`681px–1080px`）**：侧栏自动收缩为 `72px` 紧凑图标+12px短标签栏；**移动端（`<= 680px`）**：保持现有顶部品牌栏 + 底部固定 `.mobile-tabs` 玻璃拟态导航栏，不破坏 390px 移动端测试。

2. **精简顶栏（`.workspace-header` 从 `82px` 降至 `56px`）**：
   - 背景 `rgba(244, 245, 247, 0.85)` + `backdrop-filter: blur(12px)`，`position: sticky; top: 0; z-index: 10`。
   - **移除旋转星号 `✧` 与 `8px` 英文口号 `ALL YOUR WORK, ONE PLACE`**。左侧动态展示当前页面名称（如 `对话工作台`、`设备与节点`、`项目目录`、`权限与授权` 等，或保持简洁 `h1` 标题 + 当前在线摘要）。
   - 右侧状态胶囊 `.connection-pill` 使用清晰的语义状态色（在线绿底绿字带圆点，未连接/离线灰底深灰字），字号提升至 `12px`。

### 4.2 修复「对话」首页双栏工作台布局（重点解决布局跌落 Bug！）

在 `App.vue` 与 `styles.css` 中，将 `state.page === 'conversation'` 的主区域统一为**稳定的主栏 + 右侧检查器双栏结构**：

- 为 `<main id="workspace-content">` 增加 `:class="{ 'is-conversation-layout': state.page === 'conversation', 'has-selected-ticket': ticketOpen }"`。
- **桌面端（`> 960px`）`.workspace-content.is-conversation-layout`**：
  ```css
  .workspace-content.is-conversation-layout {
    display: grid;
    grid-template-columns: minmax(0, 1fr) 320px;
    gap: 28px;
    align-items: start;
    max-width: 1320px;
    padding: 32px 36px 48px;
  }
  ```
- **左侧主工作流栏（`.conversation-column`）**：`max-width: 840px; width: 100%;`：
  1. 紧凑型问候标题区（移除浮夸的 `✧` 和过大的 `40px` 字号，采用 `24px–26px` 沉稳标题 + 一行简明副标题，顶部留白从 `44px+11px` 收敛为舒适的 `8px`）；
  2. 无项目时的引导卡 `.first-project-callout` 或有项目时的 `TicketComposer`；
  3. **新增统一快捷工具条 `.composer-secondary-bar`**：将原本无样式的 `.planner-entry`（“先制作只读 Plan 草案”）与原本跌落到页面最底部的 `.source-open-button`（“打开受限 Source”）并排收纳在 `TicketComposer` 正下方的一排轻量次级操作栏中！
  4. `PlanDraftEditor`（当 `planningOpen` 展开时）；
  5. `TicketList`（最近任务列表卡片）。
- **右侧过程与证据检查器（`ActivityPanel`）**：
  - 宽度提升至 `320px`，`position: sticky; top: 80px;`。
  - 从透明无底色窄条升级为**独立白底表面卡片**（`background: var(--bg-surface); border: 1px solid var(--border-subtle); border-radius: var(--radius-lg); padding: 18px; box-shadow: var(--shadow-xs);`），无论是未选任务的概览态还是选中 Ticket 后的 `Activity / 协作 / 审计` 三栏切换，都始终稳固停靠在右侧！
- **窄屏（`<= 960px`）**：自动切换为单列纵向流；未选中 Ticket 时折叠或置于底部，选中 Ticket 时保持全宽展开以通过现有测试断言。

---

## 5. 重点组件精细化重构清单

### 5.1 `TicketComposer.vue`：从“8层审批表”变身现代 AI 任务输入框

保持所有 `id`、`aria-label`、表单校验逻辑与事件完全不变，重构内部视觉层次：

1. **输入优先的层次重排**：
   - **顶部紧凑控制栏**：左侧放置 `读取摘要` / `写入文件` 分段胶囊切换器（Segmented Control，底色 `--bg-subtle`，选中项纯白底色 + 阴影 + `--brand` 图标）；右侧放置项目下拉选择器 `#project-select` 与 `+` 新建项目按钮。
   - **核心文本域 `#task-objective`**：置于卡片视觉中心，字号 `15px`，行高 `1.6`，`min-height: 92px`，占位符颜色 `--text-tertiary`（`#6B7280`）。整个 `.composer` 在 `:focus-within` 时呈现柔和的靛蓝描边与聚焦光晕（`border-color: var(--brand); box-shadow: var(--focus-ring), var(--shadow-composer)`）。
   - **路径输入区下移并紧凑化**：
     - 当 `kind === 'read_summary'` 时，`#read-relative-path` 不再压在卡片最顶上，而是放在文本框下方的一行紧凑内嵌栏：`[图标] 读取路径（可选） | README.md...`（背景 `--bg-subtle`，等宽输入 `13px`）。
     - 当 `kind === 'edit_file'` 时，平滑展开文件路径 `#relative-path` 与代码编辑框 `#edit-content`（深灰边框 + `--bg-subtle` 代码底色 + `13px` 等宽字体）。
2. **渐进式折叠预算护栏（零测试破坏）**：
   - 将 `BudgetPolicyFields.vue` 默认未勾选状态从厚重的大框改为**单行紧凑折叠条**（`padding: 10px 12px; background: var(--bg-subtle); border-radius: 8px`），同行展示 `预算护栏（可选 · Live 默认关闭）` 与右侧 `#new-ticket-budget-enabled` 开关；**只有勾选“启用上限”时**才展开 2 列网格的 6 个数字输入框与详细说明；原有的 `.live-budget-note` 整合为小巧清晰的折叠说明或单行柔和提示（`12px` `--text-secondary`），把首屏 Composer 高度直接压缩 **35% 以上**！
3. **底部提交栏**：左侧一行简洁状态说明（`12px` `--text-tertiary`）+ 右侧 `⌘ ↵` 键盘按键徽标（`<kbd>` 样式）+ 高对比度靛蓝主按钮 `开始任务`（`min-height: 38px; padding: 0 18px; font-size: 13px`）。

### 5.2 `PlanDraftEditor.vue`：消除裸露原生控件墙

1. 为 `PlanDraftEditor` 内所有 `input:not([type='checkbox'])`、`select`、`textarea` 补齐统一的设计系统输入框样式（`height: 36px` / `padding: 8px 11px` / `border: 1px solid var(--border-subtle)` / `border-radius: 8px` / `font-size: 13px` / `:focus` 高亮）。
2. **双列资源选择器卡片化**：`.plan-resource-fields` 内的 6 组资源（Project / Grant / Binding / Node / Installation / Worker），每组原本是“一个 `<label>` + 一个文本 `<input>` + 一个 `<select>`”垂直拉长 18 行；重构为 **`repeat(2, minmax(0, 1fr))` 响应式网格**（窄屏回退 1 列），每个资源组封装在一个紧凑的 `.resource-field-group` 小卡片中（上方 Label，中间下拉选择框，下方紧凑等宽精确 ID 输入框）。
3. 草案事实与缺口区 `.plan-evidence` 改用 `--bg-subtle` 圆角信息面板，使用清晰的键值对与状态色标签区分 `observed` / `self_reported` / `unknown`。

### 5.3 `TicketList.vue` 与 `TicketDetail.vue`：高可读性的任务流与证据链

1. **`TicketList.vue`**：
   - 移除过矮的 `max-height: 310px` 局促滚动限制（放宽至 `520px` 或随页面自然延展）。
   - 状态筛选栏 `.task-filters` 改为胶囊分段或高对比度底边线 Tab（`13px`，选中态 `--brand` 加粗，待审批计数 `.filter-count` 使用醒目的琥珀色圆角徽标）。
   - 每条 `.ticket-item` 标题提升为 `14px` `#111827` `font-weight: 500`，左对齐清晰的状态胶囊（恢复背景色与描边，取代原先 `background: none; font-size: 8px` 的隐形标签），悬停与选中态有明确左边线或浅靛蓝背景指示。
2. **`TicketDetail.vue`**：
   - 顶部面包屑导航栏：清晰展示 `← 返回新任务`（桌面端也可见或提供显著返回入口）+ 等宽 `Ticket / <id>` 胶囊 + 更新时间。
   - 审批卡片 `.approval-card` 与状态提示卡 `.next-action-card`：使用 `1px` 语义色边框 + 浅语义底色 + `#111827` 标题 + `#374151` 正文，按钮层次分明。
   - 交付产物网格 `.artifact-grid`：将原本上下分离的“产物预览按钮 + 全宽下载按钮”整合为视觉统一的复合产物卡片（左侧文件图标、中间文件名与大小/MIME、右侧「查看」与「下载原始字节」操作区），保持原有 `<button>` 的 `aria-label="下载原始字节"` 与点击事件完全兼容。
   - 代码与产物查看器 `.artifact-content` / `CodeArtifactView.vue`：采用现代 IDE 浅灰代码块风格（`background: #f8fafc; border: 1px solid #e2e8f0; color: #0f172a; font-size: 12.5px; line-height: 1.65`），Diff 新增/删除行使用清晰柔和的绿/红高亮底色。

### 5.4 管理页面统一升级（设备 / 项目 / 权限 / 部署 / 记忆 / 技能）

1. **统一页面头部（`.page-title`）**：收敛上下过大的空白（`margin: 4px 0 24px`），`eyebrow` 使用 `11px` `--brand` 或 `--text-tertiary` 大写字母徽标，`h1` 使用 `26px` `--text-primary`，副标题 `14px` `--text-secondary`。
2. **`DevicesView.vue`（设备页）**：
   - 顶部 `.device-summary` 改造为 3 栏数据概览条（当前在线节点数 / 已注册总节点数 / 配对说明 + 右侧主色「生成配对码」按钮）。
   - 节点卡片 `.node-item` 改为独立白底描边卡片或带清晰分隔的结构化面板：节点名 `15px` `#111827`，系统/架构/内存/模型适配 `.node-facts` 渲染为整齐的 4 格指标小块（Stat Pills），能力列表 `.capability-list` 使用干净的代码标签（`#F3F4F6` 底 + `#1F2937` 字）。
3. **`ProjectsView.vue`（项目页）**：
   - `.project-grid` 保持桌面 2 列网格，卡片标题改为 `#111827`，目录观测 `.inventory-facts` 采用对齐紧凑的数据表样式，底部操作按钮（`重新读取本地事实` 与 `绑定本地节点资源`）在桌面端并排放置于卡片底部操作栏，避免两个 `width: 100%` 全宽大按钮纵向堆叠拉长卡片。
4. **`AccessView.vue`、`MemoriesView.vue`、`SkillsView.vue`、`InstallPlansView.vue`**：
   - 所有卡片标题与描述文字统一改为 `--text-primary` / `--text-secondary`；
   - UUID 与 SHA-256 统一应用 `.mono-pill` / `.uuid-value`（`font-size: 12px; color: var(--text-secondary); background: var(--bg-subtle); padding: 2px 6px; border-radius: 4px; overflow-wrap: anywhere; word-break: break-all`），既精致又保证 390px 视口绝不横向溢出。

---

## 6. 零回归红线契约（DSH 实现时必须严格遵守）

前端拥有 20 个 Vitest 测试文件与 `tests/browser/*.mjs` 真实 Edge E2E 用例。重构 UI 时**严禁破坏以下契约**：

1. **保留所有 `data-*` 测试与状态属性**：
   - `data-testid="client-read-stale"`（`App.vue` 断连提示条）
   - `data-testid="delegation-source"`（`ActivityPanel.vue` 委派来源块）
   - `data-testid="consecutive-source-intent"`、`data-selected-event`（`SourceWorkPanel.vue`）
   - `data-installation-id`、`data-device-presence`、`data-revoke-installation`、`data-node-id`（`DevicesView.vue`）
   - `data-project-probe`（`ProjectsView.vue`）
   - `data-budget-field`（`BudgetPolicyFields.vue`）
   - `data-candidate-id`（`MemoryCandidateList.vue` / `SkillsView.vue`）
   - `data-plan-id`、`data-plan-digest`、`data-target-id`、`data-status`（`InstallPlansView.vue`）
   - `data-revision`（`PlanDraftEditor.vue`）
   - `data-model-id`、`data-workspace-node-id`、`data-node-assessment`、`data-wait-code`、`data-exit-code`、`data-test="grant-review"`
2. **保留所有表单控件 `id`、`role`、`aria-label` 与核心按钮文案**：
   - 如 `#task-objective`、`#project-select`、`#read-relative-path`、`#relative-path`、`#edit-content`、`aria-label="重新读取工作空间"`、`aria-label="下载原始字节"`、`aria-label="打开撤销此安装的确认"` 等不得改名。
3. **保留模态框叠加层级与指针可点击性（Pointer Hit-Test）**：
   - `ConfirmDialog`（`z-index: 60`）必须高于普通 `.modal-backdrop`（`z-index: 50`）与 `.source-work-modal`（`z-index: 49`）；在 390px 与桌面视口下，确认按钮中心点不得被任何 sticky header、遮罩或浮动按钮遮挡。
4. **严禁引入任何外部网络资源（PWA 5 静态文件铁律）**：
   - `tests/browser/offline-shell.mjs` 严格校验生产构建产物仅含 **root HTML、manifest、favicon 和 Vite 生成的单个 hash JS / CSS 共 5 份公开同源静态资源**。
   - **禁止**引入 Google Fonts、外部图标 CDN、外部 CSS 框架或产生额外 chunk 的动态懒加载；所有改动保持纯原生 CSS + 现有内联 SVG `AppIcon.vue`。
5. **390×844 窄视口零横向溢出**：
   - 所有网格在小屏必须回退为 `minmax(0, 1fr)`，所有长 ID / SHA-256 / 路径必须保留 `min-width: 0; overflow-wrap: anywhere;`，确保 `document.documentElement.scrollWidth <= window.innerWidth`。

---

## 7. 建议 DSH 执行波次与验收步骤

### Wave 1：设计系统地基与色彩/字号全面净化（`styles.css` + `index.html`）
- 替换 `:root` 为第 3 节高对比度中性色 + Electric Indigo 变量体系，同步更新 `index.html` 的 `<meta name="theme-color" content="#f4f5f7" />`。
- 全局清理 `styles.css` 与各 `.vue` `<style scoped>` 中所有 `#9x7xxx` / `#ax8xxx` / `#bx9xxx` 紫灰文字色，以及所有 `7px–10px` 字号规则。
- 统一 `.button`、`.card`、`.status-badge`、`.field`、`.modal` 的现代圆角、描边与阴影。

### Wave 2：应用壳层与「对话」首页双栏布局修复（`App.vue` + `ActivityPanel.vue`）
- 升级 `216px` 桌面左对齐侧边导航栏与 `56px` 吸顶状态顶栏，移除 `✧` 等杂乱装饰。
- 修复 `.workspace-content.is-conversation-layout` 双栏 Grid，使 `ActivityPanel` 稳定停靠在右侧卡片位，收纳“Plan 草案”与“受限 Source”到 `.composer-secondary-bar`。

### Wave 3：Composer、Plan 草案与任务详情体验打磨（`TicketComposer.vue`、`PlanDraftEditor.vue`、`TicketList.vue`、`TicketDetail.vue`）
- 重排 `TicketComposer` 层次并实现未启用预算护栏时的单行紧凑折叠展示。
- 美化 `PlanDraftEditor` 表单样式与 2 列资源选择卡片，优化 `TicketList` 行排版与 `TicketDetail` 产物卡片/代码块质感。

### Wave 4：资源管理页统一与自动化回归构建
- 统一优化 `DevicesView`、`ProjectsView`、`AccessView`、`MemoriesView`、`SkillsView`、`InstallPlansView` 的间距、键值对与按钮排布。
- 依次运行以下验证命令并重新生成 `apps/web/dist`（使 `http://127.0.0.1:8787/` 同源静态目录立即生效）：

```sh
# 1. 类型检查与前端全量单元测试
corepack pnpm@12.21.0 --dir apps/web typecheck
corepack pnpm@12.21.0 --dir apps/web test

# 2. 生产静态资源构建（供 127.0.0.1:8787 直接托管）
corepack pnpm@12.21.0 --dir apps/web build

# 3. PWA 静态壳缓存契约检查与隔离浏览器窄屏/桌面几何验收（若本机浏览器环境就绪）
node --test --test-timeout=20000 tests/browser/shell-cache.test.mjs
node tests/browser/run.mjs --narrow-viewport
```
