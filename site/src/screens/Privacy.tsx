import type { Legal } from '../../tools/legal.ts'

/** As the service does it: `store/mod.rs` says how long rows are kept, `logs.rs` what a log line shows, `login.rs` how long a session lasts. */
const KEPT: [what: string, why: string, howLong: string][] = [
  ['Your Cirrus user name', 'To know which setups are yours', 'Until you ask us to delete it. Disconnecting does not delete it'],
  ['The access to Cirrus that you give at the login, encrypted', 'To read your accounts and place the copies', 'Until you disconnect, or until Cirrus tells us that the access has ended'],
  ['Your broker account numbers, setups and limits', 'To copy as you have set it', 'Until you delete the setup. Disconnecting turns setups off but does not delete them. The account numbers also stay in the trades, alerts and results below'],
  ['What each follower holds from copies', 'To exit only what was copied', '7 days after the setup is deleted and nothing is counted as open any more'],
  ['The trades of the lead and what became of each copy', 'To copy correctly and to show you the history', '2 years, also when the setup is deleted before'],
  ['Alerts', 'To tell you what needs you', '90 days after they are closed. Open ones stay'],
  ['Results of the day', 'For the daily loss limit', '7 days'],
  ['The last prices of what your setups hold, and the trading days', 'For the daily loss limit, and to know when a market is open', 'Until newer ones replace them, or until you ask us to delete them'],
  ['Your email address', 'To show you who is logged in', 'Never saved. TradinX asks Cirrus for it and has it only in memory, at the latest until it restarts'],
  ['Your internet address', 'To limit how often somebody can try to log in', 'Never saved. TradinX has it only in memory, to count the tries of a minute'],
  ['Your browser session (a cookie)', 'So that you stay logged in', '30 days after the login. It ends sooner when you log out, when you disconnect or when the access ends. During a login there is a second cookie, for 10 minutes'],
  ['Backups of the database', 'To go on after a fault of the server', '7 days'],
  ['Technical logs, with a code in place of your user name and the last 4 characters of an account number', 'To find faults and stop abuse', 'Until they are overwritten, at most 50 MB'],
  ['The log of the database. When a search is slow, it can show your user name and account numbers in full', 'To find faults', 'Until it is overwritten, at most 50 MB'],
]

export const Privacy = ({ legal }: { legal: Legal }) => (
  <article className="legal">
    <h1>Privacy</h1>
    <p>TradinX is run by {legal.company} (“we”). This page says what we keep about you, why, and for how long.</p>

    <h2>What we keep</h2>
    <table>
      <thead><tr><th scope="col">What</th><th scope="col">Why</th><th scope="col">How long</th></tr></thead>
      <tbody>{KEPT.map(([what, why, howLong]) => <tr key={what}><th scope="row">{what}</th><td>{why}</td><td>{howLong}</td></tr>)}</tbody>
    </table>
    <p>Your starting limits and a new setup that is not finished are kept in your browser only.</p>
    <p>We use no advertising and no tracking, and we do not sell your data.</p>
    <p>We never get your Cirrus password or your broker passwords.</p>

    <h2>Who else gets data</h2>
    <ul>
      <li><b>Cirrus</b> gets the orders, because it places them at your brokers. Its own privacy terms apply there.</li>
      <li><b>Cloudflare</b> carries the traffic between your browser and TradinX and sees your internet address.</li>
      <li>Our server is in {legal.server}.</li>
      <li>Authorities, when the law requires it.</li>
    </ul>

    <h2>Your rights</h2>
    <p>You can disconnect in Settings or take the access away in Cirrus at any time. You can ask us for a copy of your data, for a correction, or to delete it. We delete it unless the law requires us to keep it. If something is still open in a follower account, exit it first: without the data TradinX cannot exit it for you.</p>
    <p>Questions and complaints: {legal.contact}. If our answer does not help, you can go to the Data Protection Board of India.</p>
  </article>
)
