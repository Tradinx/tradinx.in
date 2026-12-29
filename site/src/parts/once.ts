import type { MouseEvent } from 'react'

/** Leaves out the second click of a double click: by then the button may do something else. */
export const once = (act: () => void) => (event: MouseEvent): void => {
  if (event.detail < 2) act()
}
