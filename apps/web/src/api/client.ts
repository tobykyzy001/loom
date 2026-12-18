import type { AdoptWorkspaceInput, AdoptWorkspaceResponse, AgentSkill, AgentSkillList, ApiErrorBody, CreateAgentSkillInput, Memory, MemoryCategory, MemorySuggestion, MemorySuggestionAcceptInput, UpdateAgentSkillInput } from './types'

export class ApiError extends Error {
  constructor(
    readonly status: number,
    readonly code: string,
    message: string,
    readonly path: string,
  ) {
    super(message)
    this.name = 'ApiError'
  }
}

export interface LoomClientRequestInit extends RequestInit {
  /** Only explicit no-side-effect reads may opt into this post freshness gate. */
  requireCurrentCredential?: boolean
}

/** One parsed Server-Sent Event frame (`event:` name and JSON-decoded `data:`). */
export interface SseFrame {
  event: string
  data: unknown
}

export interface LoomClientStreamOptions {
  signal?: AbortSignal
  /** Whole-stream deadline; defaults to 120s. */
  timeoutMs?: number
  /** Maximum bytes accepted for a single SSE frame before failing closed. */
  maxFrameBytes?: number
  /** Poll interval for the caller-owned stream deadline. */
  timeoutCheckMs?: number
}

export interface LoomClientOptions {
  token: () => string
  fetch?: typeof globalThis.fetch
  /** Optional authentication revision, shared only by this workspace, not a server credential. */
  credentialEpoch?: () => number
  /** Upper bound for read snapshot acquisition. */
  readTimeoutMs?: number
  /** Upper bound for waiting on a write response; timeout does not undo remote side effects. */
  writeTimeoutMs?: number
}

export interface MemoryCreateInput {
  content: string
  scope?: string
  project_id?: string | null
  category?: MemoryCategory
  title?: string
  tags?: string[]
  enabled?: boolean
  source_ticket_id?: string | null
}

export interface MemoryUpdateInput {
  content?: string
  scope?: string
  project_id?: string | null
  category?: MemoryCategory
  title?: string
  tags?: string[]
  enabled?: boolean
}

export class LoomClient {
  private readonly fetchFn: typeof globalThis.fetch
  constructor(private readonly options: LoomClientOptions) {
    this.fetchFn = options.fetch ?? globalThis.fetch.bind(globalThis)
  }

  async request<T>(path: string, init: LoomClientRequestInit = {}): Promise<T> {
    const epoch = this.options.credentialEpoch?.()
    const read = ['GET', 'HEAD', 'OPTIONS'].includes((init.method ?? 'GET').toUpperCase())
    const token = this.options.token().trim()
    const currentCredential = () => {
      if ((read || init.requireCurrentCredential === true) && this.options.credentialEpoch
        && (epoch !== this.options.credentialEpoch() || token !== this.options.token().trim())) {
        throw new ApiError(0, 'credential_epoch_changed', '凭据已更新，这次旧读取的结果不再用于更新工作区。', path)
      }
    }
    const headers = new Headers(init.headers)
    headers.set('Accept', 'application/json')
    const timeoutMs = (read ? this.options.readTimeoutMs : this.options.writeTimeoutMs) ?? (read ? 30000 : 45000)
    const ownSignal = !init.signal
    const deadline = ownSignal ? new AbortController() : undefined
    const timeout = deadline ? setTimeout(() => deadline.abort(new DOMException('Loom request deadline exceeded', 'TimeoutError')), timeoutMs) : undefined
    const signal = init.signal ?? deadline?.signal
    if (init.body) headers.set('Content-Type', 'application/json')
    if (token) headers.set('Authorization', `Bearer ${token}`)

    try {
      const response = await this.fetchFn(`/api/v1${path}`, { ...init, signal, headers })
      const contentType = response.headers.get('content-type') ?? ''
      currentCredential()
      if (!response.ok) {
        let code = `http_${response.status}`
        let message = response.status === 401
          ? '令牌无效或已过期。请在连接设置中更新后再试。'
          : response.status === 403
            ? '当前身份无权执行此操作。'
            : `请求未完成（HTTP ${response.status}）。`
        if (contentType.includes('application/json')) {
          // Decode only bounded envelope semantics. Abort/body decoding failures
          // retain normal response/issue handling unless this request's deadline fired.
          const body = await response.json().catch(() => null) as Partial<ApiErrorBody> | null
          if (typeof body?.error?.code === 'string') code = body.error.code
          if (typeof body?.error?.message === 'string') message = body.error.message
        }
        currentCredential()
        throw new ApiError(response.status, code, message, path)
      }

      if (response.status === 204) return undefined as T
      if (!contentType.includes('application/json')) {
        throw new ApiError(response.status, 'invalid_content_type', '协调器返回了非预期的响应格式。', path)
      }
      try {
        const body = (await response.json()) as T
        currentCredential()
        return body
      } catch (error) {
        if (error instanceof ApiError && error.code === 'credential_epoch_changed') throw error
        throw new ApiError(response.status, 'invalid_json', '协调器返回了无法读取的响应。', path)
      }
    } catch (error) {
      if (deadline?.signal.aborted) {
        if (!read) throw new ApiError(0, 'write_timeout', '写入请求超时，服务端可能已处理，请刷新确认权威状态，不要盲目重复提交。', path)
        throw new ApiError(0, 'read_timeout', '读取超时，未取得新的授权、项目或节点快照；不据此改变 Grant 或任务状态。', path)
      }
      if (error instanceof ApiError) throw error
      if (error instanceof DOMException && error.name === 'AbortError') throw error
      throw new ApiError(0, 'network_error', '无法连接协调器，请检查服务后再试。', path)
    } finally {
      // Request headers, JSON body reading and timeout error mapping all belong
      // to this same request deadline. Caller-owned abort is never converted.
      if (timeout !== undefined) clearTimeout(timeout)
    }
  }

  get<T>(path: string, signal?: AbortSignal) {
    return this.request<T>(path, { signal })
  }

  post<T>(path: string, body?: unknown, options: Pick<LoomClientRequestInit, 'signal' | 'requireCurrentCredential'> = {}) {
    return this.request<T>(path, { method: 'POST', body: JSON.stringify(body ?? {}), ...options })
  }

  put<T>(path: string, body: unknown) {
    return this.request<T>(path, { method: 'PUT', body: JSON.stringify(body) })
  }

  patch<T>(path: string, body: unknown) {
    return this.request<T>(path, { method: 'PATCH', body: JSON.stringify(body) })
  }

  delete<T>(path: string) {
    return this.request<T>(path, { method: 'DELETE' })
  }

  /**
   * POST to a Server-Sent Events endpoint and deliver each parsed frame to
   * `onEvent`. Adds `Accept: text/event-stream` and the same Bearer credential
   * as `request()`. Frames are bounded (default 256 KiB) and the whole stream
   * is bounded by `timeoutMs` (default 120s) plus `credentialEpoch` protection.
   * A non-SSE JSON response or 404/405 rejects with a typed `ApiError` so the
   * caller can transparently fall back to the synchronous `message()` call.
   */
  async stream(path: string, body: unknown, onEvent: (frame: SseFrame) => void, options: LoomClientStreamOptions = {}): Promise<void> {
    const epoch = this.options.credentialEpoch?.()
    const token = this.options.token().trim()
    const currentCredential = () => {
      if (this.options.credentialEpoch
        && (epoch !== this.options.credentialEpoch() || token !== this.options.token().trim())) {
        throw new ApiError(0, 'credential_epoch_changed', '凭据已更新，这次的旧流式结果不再用于更新工作区。', path)
      }
    }
    const maxFrameBytes = options.maxFrameBytes ?? 256 * 1024
    const timeoutMs = options.timeoutMs ?? 120_000
    const timeoutCheckMs = options.timeoutCheckMs ?? Math.min(1000, Math.max(10, timeoutMs))
    const headers = new Headers()
    headers.set('Accept', 'text/event-stream')
    headers.set('Content-Type', 'application/json')
    if (token) headers.set('Authorization', `Bearer ${token}`)
    const controller = new AbortController()
    const forwardAbort = () => controller.abort(options.signal?.reason)
    if (options.signal) {
      if (options.signal.aborted) throw options.signal.reason ?? new DOMException('Aborted', 'AbortError')
      options.signal.addEventListener('abort', forwardAbort, { once: true })
    }
    let timedOut = false
    // The stream deadline re-checks on every read AND via a timer, so a hung
    // `reader.read()` still rejects promptly when the transport ignores AbortSignal.
    const deadlineStartedAt = Date.now()
    const abortIfDeadlineExceeded = () => {
      if (!timedOut && Date.now() - deadlineStartedAt >= timeoutMs) {
        timedOut = true
        controller.abort(new DOMException('Loom stream deadline exceeded', 'TimeoutError'))
      }
      return timedOut
    }
    const timeout = setInterval(abortIfDeadlineExceeded, timeoutCheckMs)
    const readWithDeadline = (reader: ReadableStreamDefaultReader<Uint8Array>) =>
      new Promise<ReadableStreamReadResult<Uint8Array>>((resolve, reject) => {
        let settled = false
        const finish = (fn: () => void) => { if (!settled) { settled = true; fn() } }
        const onAbort = () => finish(() => reject(controller.signal.reason ?? new DOMException('Aborted', 'AbortError')))
        controller.signal.addEventListener('abort', onAbort, { once: true })
        reader.read().then(
          value => { controller.signal.removeEventListener('abort', onAbort); finish(() => resolve(value)) },
          error => { controller.signal.removeEventListener('abort', onAbort); finish(() => reject(error)) },
        )
      })
    try {
      const response = await this.fetchFn(`/api/v1${path}`, {
        method: 'POST', body: JSON.stringify(body ?? {}), headers, signal: controller.signal,
      })
      currentCredential()
      const contentType = response.headers.get('content-type') ?? ''
      const isEventStream = contentType.toLowerCase().includes('text/event-stream')
      if (!isEventStream) {
        // A JSON response (2xx or error, for example an older coordinator that
        // has no `/messages/stream` route) means this endpoint does not speak
        // SSE: classify it so the caller falls back to the synchronous call.
        // 401/403 stay explicit authentication failures and never silently retry.
        if (response.ok || response.status === 404 || response.status === 405 || response.status >= 500) {
          // Older coordinators / stubs without a stream route may answer any
          // non-SSE JSON envelope (2xx, 404/405 or a stubbed 5xx): fall back to
          // the synchronous endpoint, which reports the authoritative result.
          throw new ApiError(response.status, 'stream_unavailable', '协调器不支持流式对话；已切换为同步发送。', path)
        }
        let code = `http_${response.status}`
        let message = response.status === 401
          ? '令牌无效或已过期。请在连接设置中更新后再试。'
          : response.status === 403
            ? '当前身份无权执行此操作。'
            : `请求未完成（HTTP ${response.status}）。`
        if (contentType.includes('application/json')) {
          const body = await response.json().catch(() => null) as Partial<ApiErrorBody> | null
          if (typeof body?.error?.code === 'string') code = body.error.code
          if (typeof body?.error?.message === 'string') message = body.error.message
        }
        currentCredential()
        throw new ApiError(response.status, code, message, path)
      }
      if (!response.body) {
        throw new ApiError(response.status, 'stream_unavailable', '协调器返回了非流式响应；已切换为同步发送。', path)
      }
      const reader = response.body.getReader()
      const decoder = new TextDecoder()
      let buffer = ''
      let eventName = ''
      let dataLines: string[] = []
      let frameBytes = 0
      const dispatchFrame = () => {
        if (!dataLines.length) { eventName = ''; frameBytes = 0; return }
        const text = dataLines.join('\n')
        const name = eventName || 'message'
        eventName = ''
        dataLines = []
        frameBytes = 0
        currentCredential()
        let data: unknown = text
        try { data = JSON.parse(text) } catch { data = text }
        onEvent({ event: name, data })
      }
      const consumeLine = (rawLine: string) => {
        const line = rawLine.endsWith('\r') ? rawLine.slice(0, -1) : rawLine
        if (line === '') { dispatchFrame(); return }
        if (line.startsWith(':')) return
        const colon = line.indexOf(':')
        const field = colon >= 0 ? line.slice(0, colon) : line
        let value = colon >= 0 ? line.slice(colon + 1) : ''
        if (value.startsWith(' ')) value = value.slice(1)
        if (field === 'event') eventName = value
        else if (field === 'data') {
          frameBytes += new TextEncoder().encode(value).length + 1
          if (frameBytes > maxFrameBytes) {
            throw new ApiError(0, 'stream_frame_too_large', '流式响应单帧超过大小上限，已中止。', path)
          }
          dataLines.push(value)
        }
      }
      // One background reader pumps chunks into a bounded buffer; frames are
      // delivered as soon as a line/frame completes, so pull-driven test
      // streams and chunked network streams both flush deterministically.
      const pendingReads: Array<() => void> = []
      let pumpDone = false
      let pumpError: unknown = null
      const wake = () => { const notify = pendingReads.splice(0, pendingReads.length); for (const resolve of notify) resolve() }
      const pump = (async () => {
        while (true) {
          if (abortIfDeadlineExceeded()) throw new ApiError(0, 'stream_timeout', '流式回复超时，未确认是否已落盘，请刷新查看。', path)
          const { done, value } = await readWithDeadline(reader)
          if (done) break
          if (value && value.length) buffer += decoder.decode(value, { stream: true })
          wake()
        }
      })()
      pump.then(() => { pumpDone = true; wake() }, error => { pumpError = error; pumpDone = true; wake() })
      const drainLines = () => {
        let newline: number
        while ((newline = buffer.indexOf('\n')) >= 0) {
          const line = buffer.slice(0, newline)
          buffer = buffer.slice(newline + 1)
          // Account for a partial frame (no trailing blank line yet) as well.
          if (new TextEncoder().encode(line).length > maxFrameBytes) {
            throw new ApiError(0, 'stream_frame_too_large', '流式响应单帧超过大小上限，已中止。', path)
          }
          consumeLine(line)
        }
        if (new TextEncoder().encode(buffer).length > maxFrameBytes) {
          throw new ApiError(0, 'stream_frame_too_large', '流式响应单帧超过大小上限，已中止。', path)
        }
      }
      while (true) {
        if (pumpError) throw pumpError
        drainLines()
        if (pumpDone) break
        if (abortIfDeadlineExceeded()) throw new ApiError(0, 'stream_timeout', '流式回复超时，未确认是否已落盘，请刷新查看。', path)
        await new Promise<void>(resolve => { pendingReads.push(resolve) })
      }
      if (pumpError) throw pumpError
      buffer += decoder.decode()
      if (buffer.length) {
        for (const line of buffer.split('\n')) consumeLine(line)
      }
      dispatchFrame()
      currentCredential()
    } catch (error) {
      if (error instanceof ApiError) throw error
      if (timedOut) throw new ApiError(0, 'stream_timeout', '流式回复超时，未确认是否已落盘，请刷新查看。', path)
      if (options.signal?.aborted) throw error
      if (error instanceof DOMException && error.name === 'AbortError') throw error
      throw new ApiError(0, 'network_error', '无法连接协调器，请检查服务后再试。', path)
    } finally {
      clearInterval(timeout)
      options.signal?.removeEventListener('abort', forwardAbort)
    }
  }

  /** Declared Memory API methods; every write is a bounded authenticated request. */
  createMemory(input: MemoryCreateInput) {
    return this.post<{ id: string; memory?: Memory }>('/memories', input)
  }
  updateMemory(id: string, input: MemoryUpdateInput) {
    return this.patch<{ updated: boolean; memory: Memory }>(`/memories/${encodeURIComponent(id)}`, input)
  }
  deleteMemory(id: string) {
    return this.delete<{ deleted: boolean }>(`/memories/${encodeURIComponent(id)}`)
  }
  listMemorySuggestions(query: { status?: string; conversation_id?: string } = {}) {
    const params = new URLSearchParams()
    if (query.status && query.status !== 'all') params.set('status', query.status)
    if (query.conversation_id) params.set('conversation_id', query.conversation_id)
    const suffix = params.toString() ? `?${params.toString()}` : ''
    return this.get<{ suggestions: MemorySuggestion[] }>(`/memory-suggestions${suffix}`)
  }
  acceptMemorySuggestion(id: string, input: MemorySuggestionAcceptInput = {}) {
    return this.post<{ accepted: boolean; memory: Memory; suggestion: MemorySuggestion; grant_created: false }>(`/memory-suggestions/${encodeURIComponent(id)}/accept`, input)
  }
  dismissMemorySuggestion(id: string) {
    return this.post<{ dismissed: boolean; suggestion: MemorySuggestion }>(`/memory-suggestions/${encodeURIComponent(id)}/dismiss`, {})
  }

  /** Playbook Skill (agent-skills) API methods; every write is a bounded authenticated request. */
  listAgentSkills(query: { scope?: string; project_id?: string; enabled?: boolean } = {}) {
    const params = new URLSearchParams()
    if (query.scope) params.set('scope', query.scope)
    if (query.project_id) params.set('project_id', query.project_id)
    if (query.enabled !== undefined) params.set('enabled', String(query.enabled))
    const suffix = params.toString() ? `?${params.toString()}` : ''
    return this.get<AgentSkillList>(`/agent-skills${suffix}`)
  }
  createAgentSkill(input: CreateAgentSkillInput) {
    return this.post<{ skill: AgentSkill; id: string; slug: string; grant_created: false; authority_changed: false }>('/agent-skills', input)
  }
  updateAgentSkill(id: string, input: UpdateAgentSkillInput) {
    return this.patch<{ updated: boolean; skill: AgentSkill; grant_created: false; authority_changed: false }>(`/agent-skills/${encodeURIComponent(id)}`, input)
  }
  deleteAgentSkill(id: string) {
    return this.delete<{ deleted: boolean; skill_id: string; grants_changed: false; authority_changed: false }>(`/agent-skills/${encodeURIComponent(id)}`)
  }

  /**
   * Explicit one-click adoption of a host-discovered workspace. Always a
   * write request carrying the reviewed exact path; the server revalidates
   * identity, path and directory status inside one transaction.
   */
  adoptWorkspace(input: AdoptWorkspaceInput) {
    return this.post<AdoptWorkspaceResponse>('/workspaces/adopt', input)
  }
}
