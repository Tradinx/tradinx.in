import type { Legal } from '../../tools/legal.ts'

export const Terms = ({ legal }: { legal: Legal }) => (
  <article className="legal">
    <h1>Terms of use</h1>
    <p>TradinX is run by {legal.company} (“we”). By using TradinX you agree to these terms.</p>

    <h2>What TradinX does</h2>
    <p>TradinX copies the trades of one of your broker accounts (the lead) to your other accounts (the followers). It reads your accounts and places orders through Cirrus, with the access that you give when you log in with Cirrus. TradinX is free. What Cirrus and your brokers charge is separate.</p>

    <h2>What TradinX does not do</h2>
    <ul>
      <li>It gives no investment advice and recommends no trades. You decide what to trade and whether to copy it.</li>
      <li>It never holds your money or your shares, and it never sees your broker password.</li>
      <li>It cannot promise that a copy is placed, filled, or filled at the price of the lead.</li>
    </ul>

    <h2>You</h2>
    <ul>
      <li>You are at least 18 years old and use only accounts that are your own.</li>
      <li>You set the size and the limits of each follower, and you check them before you turn copying on.</li>
      <li>You look at your accounts and at the alerts of TradinX while something is open. When TradinX, Cirrus, a broker or your connection fails, you may have to exit in your broker’s app yourself.</li>
      <li>You follow the rules of your brokers, the exchanges and SEBI.</li>
      <li>You do not try to get into the accounts of others, and you do not disturb the service.</li>
    </ul>

    <h2>The risks</h2>
    <p>Trading can lose money, and with futures and sold options more than you put in. Copying adds risks of its own:</p>
    <ul>
      <li>Followers trade after the lead, so their prices can be worse.</li>
      <li>A broker can refuse an order that another one accepts. A follower can then hold something that the lead does not, or lack something that the lead has.</li>
      <li>Orders can come late, stay unfilled or be filled in part.</li>
      <li>TradinX is new software and can have faults.</li>
    </ul>

    <h2>Turning it off</h2>
    <p>You can turn copying off at any time, and you can take the access away in Cirrus at any time. <b>Both stop the exits too: what is open in your follower accounts stays open until you exit it.</b></p>
    <p>We may change, pause or end TradinX. When we can, we tell you before, so that you can exit what is open.</p>

    <h2>Our responsibility</h2>
    <p>TradinX is provided as it is. As far as the law allows, we are not responsible for trading losses, for missed or wrong orders, or for faults of Cirrus, brokers, exchanges or networks. Nothing here limits a responsibility that the law does not let us limit.</p>

    <h2>Law and contact</h2>
    <p>Indian law applies. The courts of {legal.courts} are responsible. When we change these terms in a way that matters to you, we say so on the site before the change applies.</p>
    <p>Questions: {legal.contact}</p>
  </article>
)
