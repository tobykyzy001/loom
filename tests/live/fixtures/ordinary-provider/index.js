import { LlmAdapter } from '@deepseek-ai/dsh-llm'

// No HTTP client, credentials, source-file reads, process execution or ToolResult
// construction live here. DSH's actual public tools perform every side effect.
const textOf = message => (message?.content || []).filter(block => block?.type === 'text').map(block => block.text).join('\n')
const objectiveOf = messages => messages.filter(message => message?.role === 'user').map(textOf).find(value => /(?:run|运行) node --test/.test(value) || value.includes('docs/source.md')) || ''
function *tool(id, name, args) {
  const serialized = JSON.stringify(args)
  yield { type: 'block-start', index: 0, blockType: 'tool-call' }
  yield { type: 'tool-call-delta', index: 0, id, name, argumentsDelta: serialized }
  yield { type: 'block-end', index: 0, block: { type: 'tool-call', id, name, arguments: serialized } }
  yield { type: 'usage', usage: { inputTokens: 0, outputTokens: 0, totalTokens: 0 } }
  yield { type: 'finish', reason: { kind: 'tool-calls' } }
}
function *assistant(text) {
  yield { type: 'block-start', index: 0, blockType: 'text' }
  yield { type: 'text-delta', index: 0, text }
  yield { type: 'block-end', index: 0, block: { type: 'text', text } }
  yield { type: 'usage', usage: { inputTokens: 0, outputTokens: 0, totalTokens: 0 } }
  yield { type: 'finish', reason: { kind: 'stop' } }
}

class OrdinaryReadAdapter extends LlmAdapter {
  providerInfo(provider) { return { id: provider, name: 'Loom zero-network ordinary public-tools provider' } }
  async listModels(provider) { return [{ provider, id: 'loom-stub-v1', name: 'Offline ordinary tools', inputModalities: ['text'] }] }
  async resolveModel(provider, model) { return { provider, id: model, name: 'Offline ordinary tools', inputModalities: ['text'], context: { contextWindow: 131072 } } }
  async *stream(options) {
    const toolCalls = options.messages.flatMap(message => (message.content || []).filter(block => block.type === 'tool-call').map(block => block.name))
    const objective = objectiveOf(options.messages)
    if (objective.includes('docs/source.md')) {
      if (toolCalls.filter(name => name === 'read').length > 1) throw new Error('Offline ordinary read exceeded its tool bound')
      if (!toolCalls.includes('read')) {
        yield *tool('ordinary-public-read-call', 'read', { file_path: 'docs/source.md' })
        return
      }
      yield *assistant('Alpha adds auditable local artifacts. Beta remains a draft.')
      return
    }
    if (!/(?:run|运行) node --test/.test(objective)) throw new Error('Offline ordinary provider only handles explicit bounded ordinary document/code scenarios')
    const target = objective.match(/\b(?:inspect|correct|edit|change)\s+(src\/[A-Za-z0-9._/-]+\.js)\b/i)?.[1]
      || objective.match(/\b(src\/[A-Za-z0-9._/-]+\.js)\b/)?.[1]
    const test = objective.match(/(?:run|运行) (node --test [A-Za-z0-9._/-]+\.js)/)?.[1]
    if (!target || !test) throw new Error('Offline ordinary code objective must identify one source and explicit node test')
    const edits = toolCalls.filter(name => name === 'edit').length
    const writes = toolCalls.filter(name => name === 'write').length
    const useWrite = /full-file write/i.test(objective)
    const holdForCancel = /hold execution for runtime cancellation/i.test(objective)
    const laterError = /introduce a later literal-edit failure/i.test(objective)
    if (useWrite && writes === 0) {
      yield *tool('ordinary-public-write-call', 'write', { file_path: target, content: "export function message() { return 'after' }\n" })
      return
    }
    if (!useWrite && edits === 0) {
      yield *tool('ordinary-public-edit-call', 'edit', { file_path: target, old_string: "'before'", new_string: "'after'" })
      return
    }
    if (holdForCancel) {
      let release
      const pending = new Promise(resolve => { release = resolve })
      const aborted = () => release()
      options.signal?.addEventListener('abort', aborted, { once: true })
      await pending
      options.signal?.removeEventListener('abort', aborted)
      if (options.signal?.aborted) throw options.signal.reason || Object.assign(new Error('ordinary provider cancelled'), { name: 'AbortError' })
      throw new Error('offline cancellation hold ended without an SDK abort')
    }
    if (laterError && edits === 1) {
      yield *tool('ordinary-public-edit-error-call', 'edit', { file_path: target, old_string: 'not present in the target', new_string: 'unused' })
      return
    }
    if (!laterError && !toolCalls.includes('bash')) {
      yield *tool('ordinary-public-test-call', 'bash', { description: 'Run the explicitly declared unit test', command: test })
      return
    }
    yield *assistant(laterError
      ? 'The independent adapter must classify the confirmed bytes separately from the unresolved tool sequence.'
      : 'The ordinary edit and test calls are complete; independent evidence determines the outcome.')
  }
}

export function apply(ctx) {
  return ctx.llm.registerAdapter(['loom-stub'], new OrdinaryReadAdapter())
}
