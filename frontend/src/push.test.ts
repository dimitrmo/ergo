import { expect, it, vi } from 'vitest'
import { currentSubscription, guessBrowserName, pushUnavailable, turnOnPush } from './push.ts'

it('knows when a browser cannot do it', async () => {
  vi.stubGlobal('isSecureContext', true)
  expect(pushUnavailable()).toMatch(/doesn't support/)
  await expect(turnOnPush('x', '')).rejects.toThrow(/doesn't support/)
  expect(await currentSubscription()).toBeNull()
})

it.each([
  ['Mozilla/5.0 (Windows NT 10.0) Chrome/1 Safari/1 Edg/1', 'Edge on Windows'],
  ['Mozilla/5.0 (X11; Linux x86_64) Firefox/1', 'Firefox on Linux'],
  ['Mozilla/5.0 (Linux; Android 16) Chrome/1 Safari/1', 'Chrome on Android'],
  ['Mozilla/5.0 (Macintosh; Intel Mac OS X 15) Version/1 Safari/1', 'Safari on Mac'],
  ['Mozilla/5.0 (iPhone; CPU like Mac OS X) Safari/1', 'Safari on iOS'],
  ['curl/8', 'Browser'],
])('%s is %s', (ua, name) => {
  vi.spyOn(navigator, 'userAgent', 'get').mockReturnValue(ua)
  expect(guessBrowserName()).toBe(name)
})
