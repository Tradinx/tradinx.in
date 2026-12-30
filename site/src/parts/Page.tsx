import { type ReactNode, useEffect } from 'react'

/** Names the tab of the browser after what it shows. */
export function Page({ title, children }: { title: string; children: ReactNode }) {
  useEffect(() => {
    document.title = `${title}, TradinX`
  }, [title])
  return children
}
