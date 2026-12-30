import { type ReactNode, type RefObject, useEffect, useId, useLayoutEffect, useRef } from 'react'

type DialogProps = { title: string; children: ReactNode; buttons: ReactNode; isBusy: boolean; onClose: () => void }

/** Opens as soon as it is on the page, and gives the focus back when it goes. */
export function Dialog({ title, children, buttons, isBusy, onClose }: DialogProps) {
  const dialog = useRef<HTMLDialogElement>(null)
  const id = useId()
  useOpenDialog(dialog)
  return (
    <dialog
      ref={dialog}
      aria-labelledby={`${id}-title`}
      aria-describedby={`${id}-text`}
      onCancel={(event) => {
        // React takes it away. While a change is under way, its end must be seen.
        event.preventDefault()
        if (!isBusy) onClose()
      }}
      onClose={() => {
        // Chromium closes it at the second Escape, whatever the page says to the first.
        if (isBusy) dialog.current?.showModal()
        else onClose()
      }}
    >
      <h2 id={`${id}-title`}>{title}</h2>
      <div id={`${id}-text`} className="dialog-text">{children}</div>
      <div className="row end">{buttons}</div>
    </dialog>
  )
}

function useOpenDialog(dialog: RefObject<HTMLDialogElement | null>): void {
  const opener = useRef<Element | null>(null)
  useLayoutEffect(() => {
    if (dialog.current?.open) return
    opener.current = document.activeElement
    dialog.current?.showModal()
    // A long one would begin at its buttons, because the first of them has the focus.
    dialog.current?.scrollTo?.(0, 0)
  }, [dialog])
  useEffect(() => () => {
    const before = opener.current
    // The button may be gone or changed by what the dialog did.
    const isThere = before instanceof HTMLElement && before.isConnected && before !== document.body && !before.matches(':disabled')
    const target = isThere ? before : document.querySelector('main')
    target?.focus({ preventScroll: true })
  }, [])
}
