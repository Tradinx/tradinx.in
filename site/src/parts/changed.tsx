import { useState } from 'react'
import type { ApiFailure } from '../api/client.ts'
import type { Setup } from '../api/types.ts'

type Version = {
  /** The one that the form began with. It goes back with the change. */
  version: string
  /** Somebody else changed the setup since. Saving would undo that unseen. */
  isChanged: boolean
  /** The new state is on this page already. */
  isHere: boolean
}

export function useVersion(setup: Setup, failure: ApiFailure | null): Version {
  const [version] = useState(setup.version)
  const isHere = setup.version !== version
  return { version, isHere, isChanged: isHere || isChangedElsewhere(failure) }
}

export const isChangedElsewhere = (failure: ApiFailure | null): boolean => failure?.error.reason === 'changed'

export const ChangedElsewhere = ({ isHere, onReload }: { isHere: boolean; onReload: () => void }) => (
  <div className="notice bad" role="alert">
    <div><b>This setup was changed elsewhere.</b><p>Saving this page would undo that. What you typed is still here, but it is lost when you load the setup again.</p></div>
    <button type="button" className="btn" disabled={!isHere} onClick={onReload}>Load it again</button>
  </div>
)
