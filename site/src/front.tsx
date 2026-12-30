import { renderToString } from 'react-dom/server'
import { Home } from './screens/Home.tsx'

/** The front page as text, for whoever reads it without running it. Only the build uses this. */
export const front = (): string => renderToString(<Home />)
