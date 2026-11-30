import { type ReactNode, useState } from 'react'
import { api, downloadExport, type ExportFile } from '../api.ts'
import { Confirm } from './Confirm.tsx'

interface Pending {
  ids?: string[]
  label: string
  file: ExportFile
  steps: number
}

/**
 * Downloads workflows as an export file. When steps hold passwords, tokens or
 * API keys, it first asks whether to leave them out (the default) or keep them.
 * Render `dialog` somewhere on the page.
 */
export function useExport(onError: (message: string) => void): {
  exportWorkflows: (ids: string[] | undefined, label: string) => Promise<void>
  dialog: ReactNode
} {
  const [pending, setPending] = useState<Pending | null>(null)
  const fail = (e: unknown) => onError(e instanceof Error ? e.message : String(e))

  const exportWorkflows = async (ids: string[] | undefined, label: string) => {
    try {
      const file = await api.exportWorkflows(ids)
      const steps = file.workflows.reduce((n, wf) => n + (wf.secrets_removed?.length ?? 0), 0)
      if (steps === 0) downloadExport(file, label)
      else setPending({ ids, label, file, steps })
    } catch (e) {
      fail(e)
    }
  }

  const dialog = pending && (
    <Confirm
      icon="lock"
      title="Leave passwords and tokens out?"
      confirmLabel="Leave them out"
      altLabel="Include them"
      onCancel={() => setPending(null)}
      onConfirm={() => {
        downloadExport(pending.file, pending.label)
        setPending(null)
      }}
      onAlt={async () => {
        const { ids, label } = pending
        setPending(null)
        try {
          downloadExport(await api.exportWorkflows(ids, true), label)
        } catch (e) {
          fail(e)
        }
      }}
    >
      {pending.steps === 1 ? 'One step has' : `${pending.steps} steps have`} a password, token or API key. Anyone
      with the file could use them. Left out, they need to be filled in again after importing.
    </Confirm>
  )

  return { exportWorkflows, dialog }
}
