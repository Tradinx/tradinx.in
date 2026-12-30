import { useEffect } from 'react'
import { QUESTIONS, TITLE } from '../about.ts'
import { get } from '../api/client.ts'
import type { Me } from '../api/types.ts'
import { LoginLink, RepoLink } from '../links.tsx'
import { Brand } from '../parts/basics.tsx'
import { LegalLinks } from '../parts/Legal.tsx'
import { go, isAt, PATHS, usePlace } from '../route.tsx'

/** Made up, to show what a copy is. */
const SAMPLE = [
  ['Dhan', 'Buy 2 lots', '118.50 in 0.6s'],
  ['Upstox', 'Buy 1 lot', '118.55 in 0.7s'],
  ['Fyers', 'Buy 1 lot', '118.65 in 0.9s'],
  ['Paper account', 'Buy 4 lots', '118.40 in 0.4s'],
]
const LINES = [40, 120, 200, 280]

const LOGIN_ENDS: Record<string, string> = {
  refused: 'You did not allow TradinX to use Cirrus, so you are not logged in.',
  failed: 'The login did not work. Please try again.',
  disconnected: 'TradinX is disconnected from Cirrus. Nothing is copied any more, exits included.',
}

/** Added to the address of this page after the end of a connection. */
export const DISCONNECTED = '?login=disconnected'

const FanOut = () => (
  <div className="fan">
    <div className="fan-lead"><small>Lead</small><b>Zerodha</b><span>Buy 2 lots</span><span className="num">118.40</span></div>
    <svg className="fan-lines" viewBox="0 0 120 320" preserveAspectRatio="none" aria-hidden="true">
      {LINES.map((y) => <path key={y} d={`M0 160C60 160 55 ${y} 120 ${y}`} />)}
    </svg>
    <ul>{SAMPLE.map(([name, order, result]) => <li key={name}><b>{name}</b><span>{order}</span><span className="num">{result}</span></li>)}</ul>
  </div>
)

/** Whoever is logged in already wants their own pages, not another login. How a login has ended stays to be read. */
function useOwnPages(isWanted: boolean): void {
  useEffect(() => {
    if (!isWanted) return
    const leave = new AbortController()
    const show = () => { if (!leave.signal.aborted && isAt(PATHS.home)) go(PATHS.overview, 'replace') }
    // Without an answer this page is the right one too.
    get<Me>('/me', leave.signal).then(show, () => undefined)
    return () => leave.abort()
  }, [isWanted])
}

export function Home() {
  const { query } = usePlace()
  const login = query.get('login') ?? ''
  const ending = Object.hasOwn(LOGIN_ENDS, login) && LOGIN_ENDS[login]
  useEffect(() => {
    document.title = TITLE
  }, [])
  useOwnPages(login === '')
  return (
    <div className="home">
      <header className="home-top"><Brand to={PATHS.home} /><nav aria-label="Main"><RepoLink>GitHub</RepoLink><LoginLink className="btn solid" next={PATHS.overview} /></nav></header>
      <main tabIndex={-1}>
        {ending && <p className="notice bad" role="alert">{ending}</p>}
        <section className="hero">
          <div>
            <p className="kicker">Free and open source</p>
            <h1>Trade in one account. Copy it to the rest.</h1>
            <p>Pick one of your own accounts as lead. When its order fills, TradinX places the same trade in your other accounts, in the size you set for each.</p>
            <div className="hero-buttons"><LoginLink className="btn solid big" next={PATHS.overview} /><RepoLink className="btn big">See the code on GitHub</RepoLink></div>
            <p className="price"><b>TradinX is free, with no paid plan.</b> Live broker accounts need Cirrus’s normal account fee. Paper accounts do not.</p>
          </div>
          <figure><FanOut /><figcaption>NIFTY 29 Dec 26200 CE, sample trade</figcaption></figure>
        </section>
        <section className="facts">
          <div><h2>Trade from anywhere</h2><p>Orders placed in your broker’s own app are copied too. TradinX does not need to stay open.</p></div>
          <div><h2>Each account has its own size</h2><p>Half, double or a fixed number of lots, with an optional max size and daily loss stop for every account.</p></div>
          <div><h2>Exits are copied too</h2><p>When the lead closes a trade, every follower closes its share of that same trade. Never more than was copied.</p></div>
        </section>
        <section className="open">
          <h2>Free to use, open to read</h2>
          <p>Every line of TradinX is open source, under the GNU AGPL. Look at how your orders are placed, suggest a change, or run your own copy on your own server.</p>
          <RepoLink className="btn solid">TradinX on GitHub</RepoLink>
        </section>
        <section className="asked">
          <h2>Questions</h2>
          {QUESTIONS.map(([question, answer]) => <div key={question}><h3>{question}</h3><p>{answer}</p></div>)}
        </section>
      </main>
      <footer className="home-foot"><span>Followers trade after the lead’s fill, so prices can differ slightly. Trading can lose money.</span><LegalLinks /><span>TradinX, free and open source. <RepoLink>GitHub</RepoLink></span></footer>
    </div>
  )
}
