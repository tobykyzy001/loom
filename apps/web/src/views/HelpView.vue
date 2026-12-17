<script setup lang="ts">
import AppIcon from '../components/AppIcon.vue'
import ConsolePageHeader from '../components/ConsolePageHeader.vue'

const emit = defineEmits<{ connect: [] }>()
const facts: { a: string; b: string; note: string }[] = [
  { a: 'Agent', b: 'Host', note: 'Agent 是执行角色；Host 是承载它的机器。' },
  { a: 'Worker', b: 'Agent', note: 'Worker 是节点上报的执行单元，不等于某个 Agent。' },
  { a: 'Project', b: 'Chat', note: '项目是受控工作目录；会话只是编排入口。' },
  { a: 'Discovery', b: 'Permission', note: '发现设备或目录不会自动产生 Grant。' },
  { a: 'Capability', b: 'Grant', note: '能力声明 ≠ 授权；授权必须显式创建。' },
  { a: 'Assignment', b: 'Ticket', note: 'Assignment 是某次尝试的执行租约，Ticket 是任务实体。' },
  { a: 'Delivered', b: 'Read', note: '交付产物不等于已被读取或理解。' },
  { a: 'Unknown Outcome', b: 'Failed', note: '结果未知进入对账，严禁盲目重试。' },
  { a: 'Saved Skill', b: 'Standing Grant', note: '保存技能只复用流程说明，不携带常驻权限。' },
  { a: 'Device Reachable', b: 'Device Trusted', note: '设备可达不等于已明确信任。' },
  { a: 'Built', b: 'Installed', note: '构建、安装、激活、注册、授权各不相同。' },
  { a: 'Collapsed Transcript', b: 'Deleted Transcript', note: '折叠过程只改变显示，不删除审计与证据。' },
]
const states: { status: string; label: string; handling: string }[] = [
  { status: 'proposed', label: '待审草案', handling: '仅草案，尚未获批或生成执行 Ticket；需显式批准。' },
  { status: 'running', label: '执行中', handling: '远端 Worker 正在推进；状态以结构化 Report 为准。' },
  { status: 'succeeded', label: '已完成', handling: '只有结构化成功报告才显示已完成。' },
  { status: 'reconciling', label: '待对账', handling: '结果未知；先核对副作用，不能当作失败盲目重试。' },
  { status: 'budget_exceeded', label: '预算耗尽', handling: '因触达 BudgetPolicy 护栏受控停机，独立于失败；可显式审阅并扩展预算。' },
  { status: 'failed', label: '执行失败', handling: '明确的失败终态；可创建一次新的尝试。' },
]
</script>

<template>
  <section class="page-view help-view console-page">
    <ConsolePageHeader title="帮助与边界" note="Loom 领域事实速查表与状态处置指南" />
    <div class="help-grid">
      <section class="card help-facts" aria-labelledby="help-facts-heading">
        <div class="section-heading"><h2 id="help-facts-heading">领域事实速查表</h2><span class="muted tiny">A ≠ B</span></div>
        <dl class="fact-pairs">
          <div v-for="item in facts" :key="`${item.a}-${item.b}`" class="fact-pair">
            <dt><code>{{ item.a }}</code> <span aria-hidden="true">≠</span> <code>{{ item.b }}</code></dt>
            <dd>{{ item.note }}</dd>
          </div>
        </dl>
      </section>
      <section class="card help-states" aria-labelledby="help-states-heading">
        <div class="section-heading"><h2 id="help-states-heading">状态处置指南</h2><span class="muted tiny">6 维状态</span></div>
        <ul class="state-guide">
          <li v-for="item in states" :key="item.status">
            <span class="status-indicator" :data-status="item.status" :data-status-kind="item.status">{{ item.label }}</span>
            <p>{{ item.handling }}</p>
          </li>
        </ul>
      </section>
    </div>
    <section class="card help-faq">
      <div class="section-heading"><h2>常见问题</h2><span class="muted tiny">边界说明</span></div>
      <details open><summary>没有项目时，我应该怎么做？<AppIcon name="chevron" :size="17" /></summary><p>从「项目」创建一个真实项目。输入协调器所在机器上的已存在目录，默认选择只读。服务器会验证目录；前端不会获取或扫描你的真实文件系统。</p></details>
      <details><summary>如何安全地连接？<AppIcon name="chevron" :size="17" /></summary><p>与你的协调器管理员取得 Client Token，在连接设置中手动输入。它保存在当前浏览器的 localStorage，请避免在不受信任的共享浏览器保存。</p><button class="button secondary" @click="emit('connect')">打开连接设置</button></details>
      <details><summary>过程折叠后，记录会被删除吗？<AppIcon name="chevron" :size="17" /></summary><p>不会。折叠和发送者筛选只是显示偏好，不会改变 Ticket、Report、Artifact 或审计事实。看到过程不等于越过资源访问权限。</p></details>
      <details><summary>手机离开后，任务会停止吗？<AppIcon name="chevron" :size="17" /></summary><p>手机是查看与审批的客户端，不是长期在线 Worker。桌面 Host 的任务不依赖手机浏览器保持打开；断网恢复后以协调器权威状态为准。</p></details>
      <details><summary>默认零网络；发送消息会做什么？<AppIcon name="chevron" :size="17" /></summary><p>协调器先把自然语言理解为 capability_report 或 proposed 分发草案，只有你显式批准后才会创建授权与执行 Ticket。gemini_live 缺配置或网络错误会原样显示服务端错误；浏览器只保存会话选择 ID，Grant、Ticket 和凭据不进入会话存储键。</p></details>
      <details><summary>设备、项目与授权有何不同？<AppIcon name="chevron" :size="17" /></summary><p>设备注册和能够连接不代表被授权。项目的读取与操作需要明确 Grant；执行时还需要独立的短期 Lease；项目绑定只确认位置，不授予读写权限。</p></details>
    </section>
    <p class="help-footer"><AppIcon name="shield" :size="16" />开放、受控、诚实 —— Loom 的工作方式。</p>
  </section>
</template>
