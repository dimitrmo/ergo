import { createContext, useContext, useEffect, useLayoutEffect, useRef, useState } from 'react'
import { api, type Entity, type NodeSchema, type Ready } from './api.ts'

/** The latest /ready, shared from App so any component can read it. */
export const ReadyContext = createContext<Ready | null>(null)

/** Whether MQTT is on; the MQTT step, page and status show only then. */
export function useMqttEnabled(): boolean {
  return useContext(ReadyContext)?.checks.mqtt.enabled ?? false
}

/** Polls /ready every 5 s for the status bar. */
export function useReady(): Ready | null {
  const [ready, setReady] = useState<Ready | null>(null)
  useEffect(() => {
    let alive = true
    const load = () =>
      api
        .ready()
        .then((r) => alive && setReady(r))
        .catch(() => alive && setReady(null))
    load()
    const t = setInterval(load, 5000)
    return () => {
      alive = false
      clearInterval(t)
    }
  }, [])
  return ready
}

let schemasCache: Promise<NodeSchema[]> | null = null
export function useSchemas(): Map<string, NodeSchema> {
  const [schemas, setSchemas] = useState<Map<string, NodeSchema>>(new Map())
  useEffect(() => {
    schemasCache ??= api.nodes()
    schemasCache.then((list) => setSchemas(new Map(list.map((s) => [s.type, s]))))
  }, [])
  return schemas
}

/** Live HA entities, refreshed every 10 s while mounted. */
export function useEntities(): Entity[] {
  const [entities, setEntities] = useState<Entity[]>([])
  useEffect(() => {
    let alive = true
    const load = () => api.entities().then((e) => alive && setEntities(e)).catch(() => {})
    load()
    const t = setInterval(load, 10000)
    return () => {
      alive = false
      clearInterval(t)
    }
  }, [])
  return entities
}

/** Calls `fn` `ms` after the last change to `deps`. */
export function useDebounced(fn: () => void, deps: unknown[], ms: number) {
  const fnRef = useRef(fn)
  // Keep the latest `fn` without restarting the timer. Refs may not be written
  // during render, so this runs after each commit, before the timer can fire.
  useLayoutEffect(() => {
    fnRef.current = fn
  })
  useEffect(() => {
    const t = setTimeout(() => fnRef.current(), ms)
    return () => clearTimeout(t)
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, deps)
}
