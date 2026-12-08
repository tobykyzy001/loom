import type { ApiErrorBody } from './types'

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
}
