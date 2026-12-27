// What a browser has and jsdom doesn't, for React Flow and the pickers.

import { cleanup } from '@testing-library/react'
import { afterEach, beforeEach, vi } from 'vitest'

class FakeResizeObserver implements ResizeObserver {
  callback: ResizeObserverCallback
  constructor(callback: ResizeObserverCallback) {
    this.callback = callback
  }
  observe(target: Element) {
    this.callback([{ target } as ResizeObserverEntry], this)
  }
  unobserve() {}
  disconnect() {}
}

class FakeDOMMatrix {
  m22 = 1
}

globalThis.ResizeObserver = FakeResizeObserver
Object.assign(globalThis, { DOMMatrixReadOnly: FakeDOMMatrix })
Object.defineProperties(HTMLElement.prototype, {
  offsetWidth: { configurable: true, get: () => 250 },
  offsetHeight: { configurable: true, get: () => 78 },
})
Object.assign(SVGElement.prototype, { getBBox: () => ({ x: 0, y: 0, width: 0, height: 0 }) })
Element.prototype.scrollIntoView = () => {}
URL.createObjectURL = () => 'blob:test'
URL.revokeObjectURL = () => {}

beforeEach(() => {
  window.location.hash = ''
  localStorage.clear()
})

afterEach(() => {
  cleanup()
  vi.useRealTimers()
  vi.unstubAllGlobals()
})
