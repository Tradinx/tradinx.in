import type { TurnedOff } from '../api/types.ts'
import { UnitList } from './units.tsx'

export const isAllClosed = ({ leftOpen, exitMayBeOut, entryMayFill }: TurnedOff): boolean =>
  leftOpen?.length === 0 && !exitMayBeOut && !entryMayFill

/** What nobody exits any more, after copying has ended. */
export const LeftOpen = ({ result: { leftOpen, exitMayBeOut, entryMayFill } }: { result: TurnedOff }) => (
  <>
    {leftOpen === null && <p>What is still open is not known. Nothing closes it by itself. Check your broker’s app.</p>}
    {leftOpen !== null && leftOpen.length > 0 && <><p>These units stay open, and nothing closes them by itself:</p><UnitList units={leftOpen} /></>}
    {entryMayFill && <p>An entry order has already left and can still fill. What it opens stays open, and nothing closes it by itself. Look in your broker’s app.</p>}
    {exitMayBeOut && <p>An exit has already left and can still fill. Look at the position in your broker’s app before you exit anything yourself.</p>}
  </>
)
