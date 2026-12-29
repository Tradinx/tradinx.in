import { useState } from 'react'

/** Whether what a form began with is something else by now. Saving would undo the other change unseen. */
export function useChangedElsewhere(now: unknown): boolean {
  const text = JSON.stringify(now)
  const [before] = useState(text)
  return text !== before
}

export const ChangedElsewhere = ({ what, onReload }: { what: string; onReload: () => void }) => (
  <div className="notice bad" role="alert">
    <div><b>{what} was changed elsewhere.</b><p>Saving this page would undo that. Load it again first. What you changed here is lost then.</p></div>
    <button type="button" className="btn" onClick={onReload}>Load it again</button>
  </div>
)
