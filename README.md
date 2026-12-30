<p align="center"><img src="site/public/icon.svg" width="96" height="96" alt="TradinX logo"></p>

# TradinX

**Free, open source copy trading for your own broker accounts.** Trade in one account, and TradinX places the same trade in all your others.

Use it at **[tradinx.in](https://tradinx.in)**, or [run your own](docs/run-your-own.md).

![TradinX: trade in one account, copy it to the rest](site/public/share.png)

## What it does

- **Copies fills, not clicks.** You trade where you always do, also in your broker's own app. When the order of your lead account fills, the followers get theirs.
- **A size for each account.** The same lots, half, double or a fixed number.
- **Copies exits too.** When the lead closes, each follower closes its share of that same trade, and never more than was copied.
- **Limits when you want them.** Max lots, a daily loss, a longest delay and a price gap. All of them are optional.
- **Paper accounts.** Try everything without money.

It works with the broker accounts that you have linked in Cirrus, such as Zerodha, Dhan, Upstox, Fyers, Angel One and Kotak Neo, through the public Cirrus API. You log in with Cirrus, and TradinX never sees a broker password.

TradinX is free, with no paid plan. Live broker accounts need Cirrus's normal account fee, and paper accounts do not.

TradinX is new software, and trading can lose money. When you copy to real accounts, begin with one lot and one follower, and look at the first orders yourself in your broker's app.

## What it does not do yet

- Stocks, futures and options are copied, also those on commodities. Stocks that the lead keeps overnight are copied too, when "Carry forward" is chosen for a follower. Shares that the lead had before copying began are not: a sale of them copies nothing.
- To sell shares from before today, a broker needs the authorisation of the account holder (DDPI, or a TPIN on that day). TradinX cannot give it. Without it the broker refuses the sale in the follower, and TradinX shows that with the reason of the broker.
- If TradinX does not run for a whole trading day, it does not see the sales of overnight stocks that the lead makes on that day. Close those in the followers yourself.
- Stocks bought with broker funding (MTF) are not copied.
- Copies go out at any hour. After closing, the broker of an account with real money decides: it refuses the order, or keeps it for the next opening. TradinX shows a refusal with its reason, and cancels an order that has not filled after 10 seconds. An exit that failed because of that is tried again when the market opens.

## Run it

[Run your own TradinX](docs/run-your-own.md) goes through every step, from the first command to the first copied trade between two paper accounts. As long as nothing else is set, TradinX copies to paper accounts only.

## Run the tests

You need a recent stable Rust and a running Docker. The database tests start MongoDB 7 in a container and remove it at the end.

```sh
cargo test
```

If Docker does not listen at its usual place, set `DOCKER_HOST` first. Without Docker, `cargo test -p tradinx-core` runs the tests of the copy rules.

The other parts are tested against `crates/fake-cirrus`, a stand-in for the broker API that runs on your machine. No test calls a real service.

The pages are in `site/`, with their own tests. See [site/README.md](site/README.md).

`contract/cirrus.json` holds the parts of the public API description that TradinX uses. `contract/refresh.sh` downloads them again, and `cargo test -p tradinx-cirrus` then says what no longer fits.

## Before you run it on a server

- **The clock.** Keep it right with a time service such as NTP. If two copies of TradinX share a database, their clocks must agree within a few seconds. A refresh token that is sent again too late ends the connection to Cirrus, and the users have to log in again.
- **A proxy in front.** Logins are limited to 20 a minute for each address. Behind a proxy every connection comes from the proxy, so all users would share that limit. So TradinX does not start with a `TRADINX_PUBLIC_URL` that is not this computer until you set `TRADINX_CLIENT_IP_HEADER` to the header in which your proxy sends the address of the client, for example `CF-Connecting-IP` behind a Cloudflare Tunnel. The proxy must always set it itself and replace what the client sent. The header must hold one address and nothing else, and it is read only when the proxy is on the same machine or in a private network.

## Licence

TradinX is free and open source software. The code is under the GNU AGPL, version 3. See [LICENSE](LICENSE).

The TradinX name and logo are not part of the licence.
