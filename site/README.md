# The site

The pages of TradinX, in React. The build is plain files in `dist/`, for any host that serves files.

```sh
npm ci
npm run dev        # with a made-up API, no login or account needed
npm test           # unit tests
npm run e2e        # builds, then tests in a browser (first: npx playwright install chromium)
npm run e2e:service # the same site against the real service, which needs Rust and Docker
npm run build
```

With `npm run dev`, `/fake?scene=problems` changes what the made-up API answers. The scenes are in `fake/scenes.ts`.

## Settings of the build

| Name | What |
|---|---|
| `VITE_API_URL` | Where the API is. Empty: on the same host as the site. The build adds it to the `Content-Security-Policy` in `dist/_headers`. |
| `VITE_SITE_URL` | The address of a public site, such as `https://example.com`. With it, search engines can read the front page: `index.html` has its text, `app.html` is for all other pages, and `robots.txt`, `sitemap.xml` and `_redirects` are added. |
| `VITE_LEGAL_COMPANY` | Who runs this site, for the pages `/terms` and `/privacy`. |
| `VITE_LEGAL_CONTACT` | Where questions about them go, such as an email address. |
| `VITE_LEGAL_COURTS` | The city of the courts. |
| `VITE_LEGAL_SERVER` | Country and provider of the server. |

The two pages and the links to them are in the build only when all four `VITE_LEGAL_` settings are there. Their text is that of one public service in India: read it before you use it for yours.

## The host

The service serves the site itself when `TRADINX_SITE_DIR` names `dist/`, and the Docker image does that. Then there is nothing else to do.

Another host needs this:

- **Headers.** It sends those in `dist/_headers`. Some hosts read that file themselves.
- **Addresses.** It answers with `index.html`, or `app.html` when there is one, for each path that is not a file, such as `/setups/1`. Some hosts read that from `dist/_redirects`. For a file in `/assets/` that is not there, it answers 404.
- **One address.** The API lets in only the address in `TRADINX_SITE_URL`, letter by letter. So the host redirects `http://` and `www.` to that one `https://` address, with status 301 and the same path. Opened at another address, the page loads but gets no answers.
- **The API.** The site is built with it: `VITE_API_URL=https://api.example.com npm run build`. Without that, the site asks its own host.
- **The service.** On its server, `TRADINX_SITE_DIR=` (empty) makes it serve the API only. `TRADINX_SITE_URL` is the address of the site and `TRADINX_PUBLIC_URL` that of the API. Both must be under the same domain, such as `example.com` and `api.example.com`, or the browser does not send the login.

`Strict-Transport-Security` in `dist/_headers` makes browsers use only https for this address for one year. It says nothing about other names under the domain.

### Cloudflare

`wrangler.jsonc` and `tools/worker.ts` do the first two points on Cloudflare Workers.

```sh
VITE_API_URL=https://api.example.com npm run build
npx wrangler deploy
```

In the settings of the Worker and the domain, add the address of the site as a custom domain, turn on "Always Use HTTPS", and add a redirect rule from `www.` to the address without it.
