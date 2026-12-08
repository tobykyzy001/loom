import { readFileSync, statSync } from 'node:fs'
import { resolve } from 'node:path'
import { ConnectorError } from './errors.js'

const REFERENCE_KEYS = ['signing_secret_env', 'bot_token_env', 'loom_client_token_env']
function reference(value, key) {
  if (typeof value !== 'string' || !/^[A-Z][A-Z0-9_]{2,127}$/.test(value)) throw new ConnectorError('config_invalid', `${key} must name an environment variable`)
  return value
}
function secretFrom(env, name, key) {
  const value = env[name]
  if (typeof value !== 'string' || value.length < 16 || value.length > 4096 || /[\u0000-\u001f]/.test(value)) throw new ConnectorError('config_invalid', `${key} must reference a bounded nonblank secret`)
  return value
}
function assertPrivateConfig(path, fs = { statSync }) {
  const stat = fs.statSync(path)
  if (!stat.isFile()) throw new ConnectorError('config_invalid', 'Credential reference config must be a regular file')
  if (process.platform !== 'win32' && (stat.mode & 0o077) !== 0) throw new ConnectorError('config_permissions', 'Credential reference config must have mode 0600')
}
export function loadCredentialConfig({ env = process.env, configPath = env.LOOM_IM_SLACK_CONFIG, fs = { readFileSync, statSync } } = {}) {
  let references
  if (configPath) {
    const path = resolve(configPath)
    assertPrivateConfig(path, fs)
    let parsed
    try { parsed = JSON.parse(fs.readFileSync(path, 'utf8')) } catch { throw new ConnectorError('config_invalid', 'Credential reference config must be valid JSON') }
    if (!parsed || typeof parsed !== 'object' || Array.isArray(parsed)) throw new ConnectorError('config_invalid', 'Credential reference config must be an object')
    for (const key of Object.keys(parsed)) if (!REFERENCE_KEYS.includes(key)) throw new ConnectorError('config_invalid', 'Credential config accepts environment references only')
    references = parsed
  } else references = {}
  const signingName = references.signing_secret_env ? reference(references.signing_secret_env, 'signing_secret_env') : 'LOOM_SLACK_SIGNING_SECRET'
  const botName = references.bot_token_env ? reference(references.bot_token_env, 'bot_token_env') : 'LOOM_SLACK_BOT_TOKEN'
  const loomName = references.loom_client_token_env ? reference(references.loom_client_token_env, 'loom_client_token_env') : 'LOOM_CLIENT_TOKEN'
  return {
    signingSecret: secretFrom(env, signingName, signingName),
    botToken: secretFrom(env, botName, botName),
    loomClientToken: secretFrom(env, loomName, loomName),
    credentialSource: configPath ? 'private_0600_environment_references' : 'environment',
  }
}
