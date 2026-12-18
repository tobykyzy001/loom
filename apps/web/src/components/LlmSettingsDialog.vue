<script setup lang="ts">
import { computed, nextTick, onBeforeUnmount, onMounted, reactive, ref, watch } from 'vue'
import type { ConciergeLlmConfig, ConciergeLlmTestResult, ConciergeLlmUpdateInput, LlmProviderKind } from '../api/conversations'
import AppIcon from './AppIcon.vue'

const props = withDefaults(defineProps<{
  config: ConciergeLlmConfig | null
  busy?: boolean
  testing?: boolean
  error?: string
  testResult?: ConciergeLlmTestResult | null
}>(), { busy: false, testing: false, error: '', testResult: null })
const emit = defineEmits<{
  close: []
  save: [input: ConciergeLlmUpdateInput]
  test: [input: { provider: LlmProviderKind; base_url: string; model: string; api_key?: string }]
}>()

const provider = ref<LlmProviderKind>('openai_compatible')
const baseUrl = ref('')
const model = ref('')
const apiKey = ref('')
const clearKey = ref(false)
const autoDispatch = ref(false)
const keyVisible = ref(false)
const firstInput = ref<HTMLInputElement>()
const baseUrlInput = ref<HTMLInputElement>()

const configured = computed(() => props.config ?? null)
const hasSavedKey = computed(() => configured.value?.has_api_key === true)
const canSave = computed(() => !props.busy && model.value.trim().length > 0 && baseUrl.value.trim().length > 0)
const keyHint = computed(() => configured.value?.api_key_hint ? `已保存：${configured.value.api_key_hint}；留空保持不变` : '')
const baseUrlPlaceholder = computed(() => provider.value === 'gemini'
  ? 'https://generativelanguage.googleapis.com'
  : 'https://api.deepseek.com/v1')
const modelPlaceholder = computed(() => provider.value === 'gemini' ? 'gemini-2.5-flash' : 'DeepSeek-V4.1 / deepseek-chat')
const keyWillBeRemoved = computed(() => clearKey.value)

function hydrate() {
  const current = configured.value
  provider.value = current?.provider === 'gemini' ? 'gemini' : 'openai_compatible'
  baseUrl.value = current?.base_url ?? ''
  model.value = current?.model ?? ''
  autoDispatch.value = current?.auto_dispatch_authorized_readonly === true
  apiKey.value = ''
  clearKey.value = false
}
watch(configured, hydrate, { immediate: true, deep: true })
watch([provider, baseUrl, model, apiKey, clearKey], () => {
  if (clearKey.value && apiKey.value.trim() !== '') clearKey.value = false
})
watch(provider, (value, previous) => {
  if (value === previous) return
  if (value === 'gemini' && (baseUrl.value.trim() === '' || baseUrl.value.trim() === 'https://api.deepseek.com/v1')) baseUrl.value = 'https://generativelanguage.googleapis.com'
  if (value === 'openai_compatible' && baseUrl.value.trim() === 'https://generativelanguage.googleapis.com') baseUrl.value = ''
})

function buildSaveInput(): ConciergeLlmUpdateInput {
  const input: ConciergeLlmUpdateInput = {
    provider: provider.value,
    base_url: baseUrl.value.trim(),
    model: model.value.trim(),
    auto_dispatch_authorized_readonly: autoDispatch.value,
  }
  if (clearKey.value) input.clear_api_key = true
  else if (apiKey.value.trim() !== '') input.api_key = apiKey.value.trim()
  return input
}
function buildTestInput() {
  const input: { provider: LlmProviderKind; base_url: string; model: string; api_key?: string } = {
    provider: provider.value,
    base_url: baseUrl.value.trim(),
    model: model.value.trim(),
  }
  // An empty key falls back to the saved secret on the server; a newly typed
  // key is tested before it is ever persisted.
  if (apiKey.value.trim() !== '') input.api_key = apiKey.value.trim()
  return input
}
function save() {
  if (!canSave.value) return
  emit('save', buildSaveInput())
}
function test() {
  if (props.testing || props.busy) return
  emit('test', buildTestInput())
}

function onKeydown(event: KeyboardEvent) {
  if (event.key === 'Escape' && !props.busy && !props.testing) emit('close')
  if (event.key === 'Tab') {
    const focusable = [...document.querySelectorAll<HTMLElement>('#llm-settings-dialog button:not(:disabled), #llm-settings-dialog input:not(:disabled), #llm-settings-dialog select:not(:disabled)')]
    if (!focusable.length) return
    if (event.shiftKey && document.activeElement === focusable[0]) { event.preventDefault(); focusable.at(-1)?.focus() }
    if (!event.shiftKey && document.activeElement === focusable.at(-1)) { event.preventDefault(); focusable[0].focus() }
  }
}
onMounted(() => {
  document.addEventListener('keydown', onKeydown)
  void nextTick(() => (baseUrl.value.trim() ? model.value.trim() ? firstInput.value : null : baseUrlInput.value)?.focus())
})
onBeforeUnmount(() => document.removeEventListener('keydown', onKeydown))
</script>

<template>
  <Teleport to="body">
    <div class="modal-backdrop" @click.self="!busy && !testing && emit('close')">
      <section id="llm-settings-dialog" class="modal llm-settings-dialog" role="dialog" aria-modal="true" aria-labelledby="llm-settings-heading" data-testid="llm-settings-dialog">
        <div class="modal-top">
          <span class="modal-icon"><AppIcon name="sparkle" :size="22" /></span>
          <button class="icon-button" type="button" aria-label="关闭模型大脑设置" :disabled="busy || testing" @click="emit('close')"><AppIcon name="close" /></button>
        </div>
        <h2 id="llm-settings-heading">模型大脑</h2>
        <p class="modal-effect">配置 Loom Concierge 使用的模型供应商。Rust Concierge 仍是身份、授权、预算与审计的权威；模型输出只是待校验的提案，API Key 仅保存在协调器本机的受保护密钥文件中，不会写入数据库或审计日志。</p>
        <form @submit.prevent="save">
          <div class="field">
            <label for="llm-provider">供应商</label>
            <select id="llm-provider" v-model="provider" :disabled="busy || testing">
              <option value="openai_compatible">OpenAI 兼容（DeepSeek / 中转 / 本地）</option>
              <option value="gemini">Gemini</option>
            </select>
          </div>
          <div class="field">
            <label for="llm-base-url">Base URL</label>
            <input id="llm-base-url" ref="baseUrlInput" v-model="baseUrl" type="url" autocomplete="off" spellcheck="false" :placeholder="baseUrlPlaceholder" :disabled="busy || testing" />
            <p class="hint">OpenAI 兼容供应商填写到 <code>/v1</code>（如 DeepSeek 的 <code>https://api.deepseek.com/v1</code>）；Gemini 默认 <code>https://generativelanguage.googleapis.com</code>。</p>
          </div>
          <div class="field">
            <label for="llm-model">模型</label>
            <input id="llm-model" ref="firstInput" v-model="model" type="text" autocomplete="off" spellcheck="false" :placeholder="modelPlaceholder" :disabled="busy || testing" />
          </div>
          <div class="field">
            <label for="llm-api-key">API Key <span class="muted">仅本机协调器保存</span></label>
            <div class="token-input">
              <input id="llm-api-key" v-model="apiKey" :type="keyVisible ? 'text' : 'password'" autocomplete="new-password" spellcheck="false" :placeholder="keyHint || '粘贴 API Key（本地服务器可留空）'" :disabled="busy || testing" />
              <button type="button" class="icon-button" :aria-label="keyVisible ? '隐藏密钥' : '显示密钥'" :disabled="busy || testing" @click="keyVisible = !keyVisible"><AppIcon :name="keyVisible ? 'eye-off' : 'eye'" :size="17" /></button>
            </div>
            <p v-if="hasSavedKey" class="hint">已保存：<code>{{ configured?.api_key_hint }}</code>；留空保持不变。</p>
            <label v-if="hasSavedKey" class="confirmation-check llm-clear-key"><input v-model="clearKey" type="checkbox" :disabled="busy || testing" /><span>清除已保存的密钥（清除后远程地址将无法使用）</span></label>
            <p v-if="keyWillBeRemoved" class="hint">保存后将移除已保存的 API Key。</p>
          </div>
          <div class="effect-box llm-auto-dispatch">
            <label class="switch-label">
              <input v-model="autoDispatch" type="checkbox" :disabled="busy || testing" />
              <span class="switch" aria-hidden="true" />
              <span><strong>已授权的只读任务低摩擦自动派发</strong></span>
            </label>
            <p class="hint">开启后，当模型提议的每一个阶段都是只读（<code>read_summary</code> 或 <code>dsh_agent_turn</code>）且已有精确匹配的有效 ProjectBinding + Grant 时，将自动批准并派发。写入 / 修改文件（<code>edit_file</code>）以及缺少任何授权的阶段始终停在待审 <code>proposed</code>，必须由你显式批准。</p>
          </div>
          <div v-if="testResult" class="inline-note llm-test-result" :class="testResult.ok ? 'llm-test-ok' : 'llm-test-failed'" role="status" data-testid="llm-test-result" :data-ok="testResult.ok ? 'true' : 'false'">
            <AppIcon :name="testResult.ok ? 'check' : 'warning'" :size="17" />
            <p v-if="testResult.ok">连接成功 · {{ testResult.provider }} / {{ testResult.model }} · {{ testResult.latency_ms }} ms<template v-if="testResult.reply_preview"><br />回复预览：{{ testResult.reply_preview }}</template></p>
            <p v-else>连接失败 · {{ testResult.provider }} / {{ testResult.model }} · {{ testResult.latency_ms }} ms<br />{{ testResult.error || '未知错误' }}</p>
          </div>
          <p v-if="error" class="form-error" role="alert">{{ error }}</p>
          <div class="inline-note security-note"><AppIcon name="shield" :size="17" /><p>测试连接只发送一条最小请求（“Reply with OK”），不会派发任何任务；保存后模型大脑会立即用于「对话」页的默认模式。</p></div>
          <div class="modal-actions">
            <button type="button" class="button secondary" :disabled="busy || testing || !baseUrl.trim() || !model.trim()" @click="test"><AppIcon name="activity" :size="16" />{{ testing ? '正在测试…' : '测试连接' }}</button>
            <button type="button" class="button secondary" :disabled="busy || testing" @click="emit('close')">取消</button>
            <button type="submit" class="button primary" :disabled="!canSave || testing"><AppIcon name="check" :size="16" />{{ busy ? '正在保存…' : '保存配置' }}</button>
          </div>
        </form>
      </section>
    </div>
  </Teleport>
</template>
