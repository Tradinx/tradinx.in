/** What TradinX says about itself, on its front page and to search engines. */

export const TITLE = 'TradinX: free, open source copy trading for your accounts'
export const DESCRIPTION =
  'Trade in one of your broker accounts and copy it to all your others. TradinX is free and open source. Works with Zerodha, Dhan, Upstox, Fyers, Angel One, Kotak Neo and more.'
export const REPO_URL = 'https://github.com/Tradinx/tradinx.in'
export const LICENCE_URL = 'https://www.gnu.org/licenses/agpl-3.0.html'

export const QUESTIONS: [question: string, answer: string][] = [
  ['Is TradinX free?', 'Yes. There is no paid plan and no fee for a copied trade. Your broker’s charges stay as they are, and live broker accounts need Cirrus’s normal account fee. Paper accounts cost nothing.'],
  ['Is it open source?', 'Yes, all of it: the service that copies the trades and this site. The code is on GitHub under the GNU AGPL, version 3. You can read it, change it and run it on your own server.'],
  ['Which broker accounts can I use?', 'Your own accounts that are linked in Cirrus, such as Zerodha, Dhan, Upstox, Fyers, Angel One and Kotak Neo. Some can only follow, because their fills are seen too late to copy them. TradinX shows which.'],
  ['Are stocks copied that I keep overnight?', 'Yes, when “Carry forward” is chosen for the follower. Selling them on a later day needs your authorisation at the broker of the follower (DDPI or TPIN). Without it the broker refuses the sale, and TradinX shows you that.'],
  ['Does TradinX see my broker password?', 'No. You log in with Cirrus and allow TradinX to read and place orders. You can take that back at any time.'],
]
