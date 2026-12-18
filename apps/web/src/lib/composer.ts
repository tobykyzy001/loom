/**
 * Composer interaction rules shared by ConversationThread.vue and unit tests.
 * macOS / CJK IME composition confirmation and the 50ms compositionend cooldown
 * are enforced here in one place.
 */
export const COMPOSITION_COOLDOWN_MS = 50

export interface ComposerKeyEvent {
  key: string
  shiftKey?: boolean
  metaKey?: boolean
  ctrlKey?: boolean
  isComposing?: boolean
  keyCode?: number
}

export interface ComposerImeState {
  composing: boolean
  lastCompositionEnd: number
  now: number
}

export type ComposerKeyAction = 'ignore' | 'send' | 'newline' | 'other'

/** Pure guard: classify one keydown under macOS/CJK IME rules. */
export function classifyKeydown(event: ComposerKeyEvent, state: ComposerImeState): ComposerKeyAction {
  if (
    event.isComposing === true
    || state.composing
    || event.keyCode === 229
    || state.now - state.lastCompositionEnd < COMPOSITION_COOLDOWN_MS
  ) return 'ignore'
  if (event.key === 'Enter' && (event.metaKey || event.ctrlKey)) return 'send'
  if (event.key === 'Enter' && !event.shiftKey) return 'send'
  if (event.key === 'Enter' && event.shiftKey) return 'newline'
  return 'other'
}

export interface ComposerDraftState {
  content: string
  projectId: string
  plannerMode: 'auto' | 'capability_heuristic' | 'gemini_live' | 'llm_live'
  busy: boolean
  active: boolean
}

export interface ComposerPayload {
  content: string
  project_id?: string
  planner_mode: ComposerDraftState['plannerMode']
}

/**
 * Validate a draft, clear the composer synchronously, then hand the payload to
 * the caller. Returns the emitted payload or `null` when nothing was sent.
 */
export function runComposerSend(
  state: ComposerDraftState,
  clear: () => void,
  emitPayload: (payload: ComposerPayload) => void,
): ComposerPayload | null {
  const trimmed = state.content.trim()
  if (!trimmed || state.busy || !state.active) return null
  clear()
  const payload: ComposerPayload = {
    content: trimmed,
    ...(state.projectId ? { project_id: state.projectId } : {}),
    planner_mode: state.plannerMode,
  }
  emitPayload(payload)
  return payload
}

/**
 * Build the keydown handler used by ConversationThread: ignores IME events,
 * submits on Enter / Cmd+Enter, and leaves Shift+Enter to insert a newline.
 */
export function handleComposerKeydown(
  event: ComposerKeyEvent & { preventDefault?: () => void },
  state: ComposerImeState,
  submit: () => void,
): boolean {
  const action = classifyKeydown(event, state)
  if (action === 'ignore') return false
  if (action === 'send') {
    event.preventDefault?.()
    submit()
    return true
  }
  return false
}
