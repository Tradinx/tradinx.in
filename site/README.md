# The site

The pages of TradinX, in React. The build is plain files in `dist/`, for any host that serves files.

```sh
npm ci
npm run dev        # with a made-up API, no login or account needed
npm test           # unit tests
npm run e2e        # builds, then tests in a browser (first: npx playwright install chromium)
npm run build
```

With `npm run dev`, `/fake?scene=problems` changes what the made-up API answers. The scenes are in `fake/scenes.ts`.

## Settings of the build

| Name | What |
|---|---|
| `VITE_API_URL` | Where the API is. Empty: on the same host as the site. The build adds it to the `Content-Security-Policy` in `dist/_headers`. |
| `VITE_BROKERS_URL` | The page of Cirrus where users add their broker accounts and log in to them. Empty: the site says so in words, without a link. |

## The host

- It sends the headers in `dist/_headers`. Some hosts read that file themselves.
- It answers with `index.html` for each path that is not a file, such as `/setups/1`.
