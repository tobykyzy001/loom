export class ConnectorError extends Error {
  constructor(code, message, { status = 400, retryable = false } = {}) {
    super(message)
    this.name = 'ConnectorError'
    this.code = code
    this.status = status
    this.retryable = retryable
  }
}

export function publicError(error) {
  if (error instanceof ConnectorError) {
    return { error: { code: error.code, message: error.message } }
  }
  return { error: { code: 'connector_unavailable', message: 'Connector operation did not complete; retry the signed request.' } }
}
