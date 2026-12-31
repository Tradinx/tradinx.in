# Run your own TradinX

This guide brings TradinX onto your own computer and copies your first trade between two paper accounts. Paper accounts trade with play money. You need about half an hour.

You type commands into a terminal. On a Mac that is the program Terminal, and on Linux it has the same or a similar name. On Windows, use the Ubuntu terminal of WSL. Type or paste one command at a time and press Enter. Wait until it is done before you type the next one.

TradinX is new software. When you copy to real accounts, begin with one lot and one follower, and look at the first orders yourself in your broker's app.

## 1. What you need

- **A Cirrus account** with two broker accounts linked in it. One is the *lead*, where you trade. The other is a *follower*, which gets the copies. The follower must be a paper account. It is best when the follower has no positions of your own: an account has only one position in a contract, so an entry that would close units of yours is not copied.
- **Docker** with Docker Compose. Docker Desktop has both. This command shows that they work:

  ```sh
  docker compose version
  ```

  It must say 2.30 or higher.

- **The code of TradinX** in a folder on your computer. Go into that folder in the terminal, for example with `cd tradinx`. All commands of this guide are for this folder.

The computer must be on, awake and connected to the internet as long as you want trades to be copied. Its clock must be right.

## 2. Make an app in Cirrus

TradinX talks to Cirrus as an app of your own.

1. Open Cirrus, go to **Settings** and then to **API and MCP**.
2. Make an app there. As its redirect address give exactly this:

   ```
   http://localhost:8080/auth/callback
   ```

3. Keep the client ID and the client secret for the next step. The secret is like a password.

## 3. Fill in the settings

Make your own copy of the example:

```sh
cp .env.example .env
chmod 600 .env
```

Then make a key. TradinX encrypts its access to Cirrus with it:

```sh
openssl rand -hex 32
```

Open the file `.env` in a text editor and fill in these three lines. Write the values right behind the `=`, without spaces or quotes. They reach TradinX exactly as they are written there.

```
TRADINX_CIRRUS_CLIENT_ID=
TRADINX_CIRRUS_CLIENT_SECRET=
TRADINX_TOKEN_KEY=
```

The other lines are right as they are. **After every change in `.env`, give the start command of step 4 again.** `docker compose stop` and `start` keep the old settings. When the start command ends with an error, the old settings may still be in use too.

Never send `.env` to anybody. Whoever has it and your database can trade in your accounts.

The site has pages for terms and privacy only when it is built with the four `VITE_LEGAL_` settings in `site/README.md`. When only you use your TradinX, you need neither.

### What "paper only" means

The line `TRADINX_PAPER_ONLY=true` protects you from mistakes. As long as it is there, TradinX opens positions in paper accounts and in no others:

- A setup with a real account as a follower cannot be turned on.
- Even when a setup was on before, no new position is opened in a real account. The list of copies then says why, and `tradinx setups` marks the account.
- TradinX asks Cirrus before every new position whether the account is a paper account. Without an answer within 3 seconds the trade is not copied.
- Exits are not held back. A position that was copied into a real account before can still be closed.

The lead may be a real account, because TradinX only reads what you do there. The protection ends only when the line says exactly `false`. Leave it as it is.

## 4. Start it

```sh
docker compose up --build --wait
```

The first time this takes several minutes, because the program is built on your computer. At the end it says that both parts, `tradinx` and `mongodb`, are healthy. You can ask again at any time whether it works. Then this says `works`:

```sh
curl -fsS http://localhost:8080/health && echo works
```

`works` means that the program and its database run. It does not mean that trades are copied. When Cirrus cannot be reached for a few minutes, for example, `docker compose exec tradinx tradinx alerts` tells you, see step 9.

If it does not say `works`, look at the log:

```sh
docker compose logs --tail 50 tradinx
```

A missing or wrong setting is named there. Correct it in `.env` and give the start command again.

From now on TradinX also starts again by itself after a crash or when Docker starts.

## 5. Log in

Open this address in the browser of the same computer, and click **Login with Cirrus**:

```
http://localhost:8080/
```

Cirrus asks whether the app may use your account. Allow it. After that the browser shows your overview.

**From here on you can do everything on these pages:** make a setup, turn it on and off, pause it, watch the copies and answer alerts. The next steps show the same with commands. Read what they say about real accounts, about stopping and about open units all the same.

Now look at your accounts:

```sh
docker compose exec tradinx tradinx accounts
```

Each line is one account. `ACCOUNT` is its ID, which you need in the next step. `CAN LEAD` and `CAN FOLLOW` say what it can be used for, and why not. If an account is not logged in to its broker, log in to it in Cirrus.

## 6. Write a setup

A setup says which account is copied and into which ones. Make a file `setup.json` in the same folder with this text, and put your own account IDs in place of `LEAD-ID` and `FOLLOWER-ID`:

```json
{
  "id": "first",
  "lead": "LEAD-ID",
  "combine_ms": 500,
  "followers": [
    {
      "account": "FOLLOWER-ID",
      "multiplier": 1,
      "max_lots": 5,
      "daily_loss": 2000
    }
  ]
}
```

- `id` is a name that you choose. Use letters, digits, `-` and `_`.
- `multiplier` is the size. With 1 the follower trades as many lots as the lead, with 0.5 half as many, with 2 twice as many. In its place you can write `"fixed_lots": 1`. Then each entry has that many lots, whatever the lead does.
- `combine_ms` is optional. Leave it out to copy each order of the lead on its own.

  Exchanges limit the size of one order, so a big order goes out in pieces. When you buy 3,000 and it goes out as 3 orders of 1,000, a follower with the multiplier 0.06 gets 3 orders of 60, and more orders can mean more brokerage. With `combine_ms` TradinX waits this many milliseconds after the first fill, adds up what has filled, and places one order of 180. 500 is a good value; 100 to 5000 are allowed. Entries and exits both go out this much later. This wait does not count for `max_delay_secs`. All orders for the same instrument and side that fill in this time count as one, also those that you placed separately. So `fixed_lots` are then sent once for all of them.

Everything else about a follower can be left out. Then it has these values:

| Field | Meaning | Left out |
|---|---|---|
| `max_lots` | More lots are never open from copying | no limit |
| `daily_loss` | After this loss in rupees on one day there are no new entries. What is open stays open, and exits are still copied | no limit |
| `max_delay_secs` | An entry that is later than this is not copied | no limit |
| `max_gap_pct` | An entry is not copied when the price moved further than this, in percent | no limit |
| `segments` | A list of `"intraday_stocks"`, `"futures"`, `"options"` | all three |
| `products` | A list of `"mis"` and `"carryforward"`. For a stock, the second one is a delivery: shares that are kept overnight | both |

The four limits `max_lots`, `daily_loss`, `max_delay_secs` and `max_gap_pct` are optional: leave out the ones that you do not want. Without `max_gap_pct`, entries go out at the market price.

Give the file to TradinX:

```sh
docker compose exec -T tradinx tradinx setup apply - < setup.json
```

It answers that the setup was created and is off. When something in the file is wrong, it names the field. Correct the file and give the command again. The same command changes the setup later. The file always describes the whole setup: what you leave out gets the value from the table again.

You can change sizes and limits at any time. Followers can only be added or removed while the setup is off. The lead can never be changed: make a new setup with another `id` for that.

## 7. Turn it on

First make sure that TradinX runs with "paper only". This must show a line with `paper only` as the last one:

```sh
docker compose logs tradinx | grep -E "paper only|REAL ACCOUNTS"
```

If it does not, look at `TRADINX_PAPER_ONLY` in `.env` and give the start command of step 4 again. Then turn the setup on:

```sh
docker compose exec tradinx tradinx setup on first
```

This takes about 20 seconds, because TradinX first makes sure that it knows all orders and positions of the lead. Do not trade in the lead meanwhile. What the lead holds already is not copied. Only new trades are.

If you press Ctrl-C, only the command ends. The setup is still turned on. This shows how it stands:

```sh
docker compose exec tradinx tradinx setups
```

## 8. Watch it

Leave this running in a second terminal, and trade in the lead:

```sh
docker compose exec tradinx tradinx copies --follow
```

Each line is one order for one follower: when, which setup, which account, what, and what became of it. `copied` is good. `skipped` and `refused` come with the reason. Copies go out at any hour. In the evening the broker of an account with real money usually refuses them, or does not fill them, and the line says so. Ctrl-C ends the watching and nothing else. When TradinX itself is stopped, the watching ends too. Without `--follow` it shows the newest copies and ends.

## 9. Alerts

Sometimes TradinX cannot do something alone, for example when an exit was refused by the broker. Then it makes an alert that says what happened, what is still open and what you can do:

```sh
docker compose exec tradinx tradinx alerts
```

**Look at this every day before you stop trading.** With `--follow` it stays open and shows new ones as they come.

Most alerts close by themselves when the matter is settled. For the others, open TradinX in the browser. **Exit now** tries the exit once more, and **Mark as done** says that you have settled it yourself. There are no commands for these two.

## 10. Stop

**While a setup is off or TradinX is stopped, nothing is copied, exits included.** Close the positions in the lead first and wait until the exits are copied. Or be ready to close the copied positions yourself, after you have turned the setup off.

Turn off one setup:

```sh
docker compose exec tradinx tradinx setup off first
```

When copied units are still open, it refuses and says which. You can close the position in the lead, and the exit is copied. Or you turn the setup off all the same and exit these units yourself. For that, add `--leave-open` to the command.

- **As long as the setup is on, do not exit copied units by hand at all, also while TradinX is stopped.** TradinX exits them itself, and tries again when an exit was refused. After a start it also makes the exits that it has missed. Turn the setup off first, and then do what that answer says.
- **Units whose exit has left are named apart. Do not exit them by hand yet.** That exit may have closed them already, or may still do so, also after you have looked at the position. If you exit them too, you trade units of your own. Turn the setup off, and then wait until an alert says what became of the exit, or until `tradinx setups` does not name the exit any more. Units that it names as open after that are yours to exit.
- TradinX does not see what you exit by hand. Such units go on to count as open in `tradinx setups` until the setup is turned on again.
- If you press Ctrl-C, only the command ends. The setup is still turned off. In the same way `setup apply` still saves the setup. `tradinx setups` shows how it stands.

Stop everything, and start it again:

```sh
docker compose stop
docker compose start
```

They keep the settings from the last start command. After a change in `.env`, give the start command of step 4 instead.

A stop can take up to a minute, because orders that are on their way come to their end first. After a start, setups that were on are on again. TradinX then looks up what the lead did meanwhile. Exits are still made. Entries that are too old by then are skipped.

If you want to take TradinX off your computer but keep its data, use `docker compose down`. **Never add `--volumes` to it while anything is open: that deletes the database, and TradinX then knows nothing of the copied positions.**

## 11. Update

Do this when the market is closed. Get the new code into the same folder, and keep your `.env`. Then give the start command again:

```sh
docker compose up --build --wait
```

Your setups and logins stay.

## 12. Backup

Two things belong together: the database and the file `.env`. Without the key in `.env`, everybody has to log in again. Keep both in a safe place.

**Make a backup only while no copied units are open: `tradinx setups` names none then.** A backup keeps what was open at that time. After you go back to it, TradinX still counts these units as open, also when they were closed long ago. With the setup on, it would exit them again, and could trade units of your own.

```sh
docker compose stop tradinx
docker compose exec -T mongodb mongodump --quiet --archive --gzip --db tradinx > tradinx-backup.gz
docker compose start tradinx
```

To go back to a backup, first close every position that was copied, and turn all setups off, as step 10 says. TradinX does not know what happened after the backup was made.

On a new computer, or after `docker compose down`, give the start command of step 4 first. Then give these commands. The third one turns off all setups in the backup before TradinX starts, so that nothing is copied or exited at once:

```sh
docker compose stop tradinx &&
docker compose exec -T mongodb mongorestore --quiet --archive --gzip --drop < tradinx-backup.gz &&
docker compose exec -T mongodb mongosh --quiet tradinx --eval 'db.setups.updateMany({}, {"$set": {"state": "Off", "setup.state": "Off"}})' &&
docker compose start tradinx
```

**When one of them ends with an error, TradinX stays stopped. Do not start it by hand then:** the setups in the backup may still be on. The start command of step 4 would start it too. Give all four commands again. If it fails every time, the file is broken: take another backup, or give the last two commands, which turn all setups off and start TradinX.

Log in again, as in step 5, and look at `tradinx setups`. All setups are off. If it names units, they were open when the backup was made. **Do not exit them only because they are named:** they may have been closed since. Look at the positions in your broker's app, and at which of them are your own. Copied units that are really still open are not exited by TradinX any more. Exit them yourself now, while the setups are off.

Then turn the setups on again, as in step 7. If units are named, that needs `--leave-open`. TradinX does not know these units any more after that, and never exits them.

## 13. Recording what Cirrus sends

This is off, and you do not need it. It helps to try new versions of TradinX with real days. To turn it on, write this line into `.env` and give the start command again:

```
TRADINX_RECORD_DIR=/recordings
```

There is one file for each day and user. **These files hold your account numbers and all your trades.** They never hold a password or a token, but do not give them to anybody. TradinX never deletes them. This copies them into the folder `recordings` on your computer:

```sh
docker compose cp tradinx:/recordings recordings
```

## When something does not work

- `docker compose exec tradinx tradinx help` shows all commands.
- `docker compose logs --tail 50 tradinx` shows the log. There are no passwords and no tokens in it, but there are your account IDs, your alerts and how many units are open. Think of that before you show it to somebody. When `TRADINX_PUBLIC_URL` is not this computer, the log shows only the last 4 characters of an account, a code in place of each user, and no text of an alert. `tradinx alerts` shows the text then too.
- **"There is more than one user."** Somebody else has logged in too. Add `--user` and one of the IDs that it names to the command.
- **Docker says "variable is not set", "Invalid template" or "unterminated quoted value" and shows a part of a value.** Docker also reads `.env` itself. Only the first one does no harm. For the others, make a new client secret in Cirrus.
- **The address cannot be used, or "port is already allocated".** Another program uses port 8080. Choose another number in `.env` for `TRADINX_PORT`, and put the same number into `TRADINX_PUBLIC_URL`, `TRADINX_SITE_URL` and the redirect address of the app in Cirrus.
- **The browser says that the login did not work.** Compare the redirect address, the client ID and the client secret with those in Cirrus. Open `http://localhost:8080/` and not an address with numbers.
