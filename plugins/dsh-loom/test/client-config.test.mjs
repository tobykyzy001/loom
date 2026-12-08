import test from 'node:test'
import assert from 'node:assert/strict'
import { readFormDefaults, formOperations, validateForm, connectionTest } from '../client-config.mjs'

const defaults = {state_dir:'/app/loom/state',artifact_dir:'/app/loom/artifacts'}
const current = { enabled:false,allow_workers:false,executor:'unsupported',base_url:'http://127.0.0.1:8787',state_dir:'',artifact_dir:'',enrollment_code:'',allow_dsh_agent_creation:false,agent_session_id:'',project_roots:{},model_text_tasks:false }
const draft = (changes={}) => ({...readFormDefaults(current,defaults),...changes})
const t = value => value

test('Remote results keep actual connection errors visible', async () => {
  assert.deepEqual((await connectionTest({})), { state: 'unavailable', code: 'connection_action_unavailable' })
  assert.deepEqual((await connectionTest({ testConnection: async () => ({ ok: false, error: { code: 'enrollment_invalid', message: 'The code was rejected.' } }) })),
    { state: 'failed', code: 'enrollment_invalid', message: 'The code was rejected.' })
  assert.deepEqual((await connectionTest({ testConnection: async () => ({ ok: true, value: { state: 'registered', code: 'registration_accepted', node_id: 'temporary' } }) })),
    { state: 'registered', code: 'registration_accepted', node_id: 'temporary' })
})

test('enabling a first connection supplies storage and default Agent without changing capabilities', () => {
  const result = formOperations(current,draft({enabled:true,enrollment_code:'once-only'}))
  assert.deepEqual(result, [
    {op:'set',path:['enabled'],value:true},
    {op:'set',path:['allow_workers'],value:true},
    {op:'set',path:['executor'],value:'dsh'},
    {op:'set',path:['enrollment_code'],value:'once-only'},
    {op:'set',path:['allow_dsh_agent_creation'],value:true},
    {op:'set',path:['state_dir'],value:defaults.state_dir},
    {op:'set',path:['artifact_dir'],value:defaults.artifact_dir},
  ])
  assert.equal(result.some(op=>op.path[0]==='model_text_tasks'),false)
})

test('stopping preserves session, model binding, agent preference and directories', () => {
  const before = {...current,enabled:true,allow_workers:true,executor:'dsh',agent_session_id:'existing-id',allow_dsh_agent_creation:false,state_dir:'/app/state',artifact_dir:'/app/artifact',model_text_tasks:false}
  const result = formOperations(before, {...readFormDefaults(before, defaults), enabled:false})
  assert.deepEqual(result,[
    {op:'set',path:['enabled'],value:false},
    {op:'set',path:['allow_workers'],value:false},
    {op:'set',path:['executor'],value:'unsupported'},
  ])
  assert.equal(result.some(op=>op.path[0]==='agent_session_id'),false)
  assert.equal(result.some(op=>op.path[0]==='allow_dsh_agent_creation'),false)
  assert.equal(result.some(op=>op.path[0]==='model_text_tasks'),false)
})

test('changing an endpoint does not reuse or replace the worker selector and session', () => {
  const before={...current,enabled:true,allow_workers:true,executor:'dsh',agent_session_id:'session-1',state_dir:'/app/state',artifact_dir:'/app/artifact'}
  const result=formOperations(before, {...readFormDefaults(before, defaults),base_url:'http://127.0.0.1:9999'})
  assert.deepEqual(result,[{op:'set',path:['base_url'],value:'http://127.0.0.1:9999'}])
  assert.equal(result.some(op=>op.path[0]==='agent_session_id'),false)
})

test('origin and required advanced values reject before Profile mutation', () => {
  for (const base_url of ['bad','https://example.test/api/v1','https://example.test/path','ftp://example.test']) assert.equal(validateForm(draft({base_url,enabled:true}),t),'errorUrl',base_url)
  assert.equal(validateForm(draft({enabled:true}),t),'')
  assert.equal(validateForm(draft({enabled:true,artifact_dir:'relative'}),t),'errorArtifactDir')
  assert.equal(validateForm(draft({enabled:true,state_dir:defaults.artifact_dir}),t),'errorDistinctDirs')
  assert.equal(validateForm(draft({enabled:true,reuse_agent:true,agent_session_id:''}),t),'errorAgentSession')
  assert.equal(validateForm(draft({enabled:true,project_roots_text:'bad-json'}),t),'errorRootsJson')
})
