import { connectionContribution } from './connection-controller.js'

/** Explicit Client mount using only DSH's documented Remote service. */
export async function mountConnectionTest(ctx, contribution = connectionContribution()) {
  return ctx.remote.$mount(contribution)
}
