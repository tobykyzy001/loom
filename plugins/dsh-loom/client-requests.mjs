export function createConnectionRequests() {
  const request = { current: undefined }
  const reconnectRequest = { current: undefined }
  const statusSequence = { current: 0 }
  const testSequence = { current: 0 }
  const reconnectSequence = { current: 0 }
  return {
    request,
    reconnectRequest,
    refresh(connection, accept, failure, isActive = () => false) {
      const ticket = ++statusSequence.current
      if (isActive()) return Promise.resolve(false)
      if (!connection) { failure(undefined); return Promise.resolve(false) }
      return connection.getConnectionStatus().then(result => {
        if (ticket === statusSequence.current && !isActive()) accept(result)
        return true
      }, error => {
        if (ticket === statusSequence.current && !isActive()) failure(error)
        return false
      })
    },
    test(connection, signal, accept, failure, isActive = () => false) {
      const ticket = ++testSequence.current
      const controller = new AbortController()
      request.current = controller
      if (signal?.aborted) controller.abort(signal.reason)
      else signal?.addEventListener('abort', () => controller.abort(signal.reason), { once: true })
      return connection.testConnection(controller.signal).then(value => {
        if (ticket === testSequence.current && !isActive()) accept(value)
        return value
      }, error => {
        if (ticket === testSequence.current && !isActive()) failure(error)
        return undefined
      }).finally(() => {
        if (request.current === controller) request.current = undefined
      })
    },
    reconnect(connection, accept, failure, isActive = () => false) {
      const ticket = ++reconnectSequence.current
      if (isActive()) return Promise.resolve(false)
      if (!connection?.reconnectWorker) { failure(new Error('Reconnect service unavailable')); return Promise.resolve(false) }
      const pending = {}
      reconnectRequest.current = pending
      return connection.reconnectWorker().then(value => {
        if (ticket === reconnectSequence.current && !isActive()) accept(value)
        return value
      }, error => {
        if (ticket === reconnectSequence.current && !isActive()) failure(error)
        return undefined
      }).finally(() => {
        if (reconnectRequest.current === pending) reconnectRequest.current = undefined
      })
    },
    dispose() {
      statusSequence.current++
      testSequence.current++
      reconnectSequence.current++
      request.current?.abort()
      request.current = undefined
      reconnectRequest.current = undefined
    },
  }
}
