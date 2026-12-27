import { Component, type ReactNode } from 'react'
import { TopBar } from './TopBar.tsx'

/** Keeps a page that can't be drawn from taking the rest of ergo with it. */
export class ErrorBoundary extends Component<{ children: ReactNode }, { error: unknown }> {
  state = { error: null as unknown }

  static getDerivedStateFromError(error: unknown) {
    return { error: error ?? new Error('unknown error') }
  }

  render() {
    const { error } = this.state
    if (!error) return this.props.children
    return (
      <>
        <TopBar />
        <main className="page">
          <div className="page-inner">
            <h1>Something went wrong on this page</h1>
            <p className="quiet">Your workflows keep running. Reload the page, or go back to your workflows.</p>
            <div className="issue">{error instanceof Error ? error.message : String(error)}</div>
            <button className="btn" onClick={() => window.location.reload()}>
              Reload
            </button>
          </div>
        </main>
      </>
    )
  }
}
