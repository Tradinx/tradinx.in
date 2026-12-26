# TradinX

TradinX copies trades between one person's own broker accounts, using a broker's public API.

It is in early development. Do not use it with real money yet.

## Run the tests

You need a recent stable Rust and a running Docker. The database tests start MongoDB 7 in a container and remove it at the end.

```sh
cargo test
```

If Docker does not listen at its usual place, set `DOCKER_HOST` first. Without Docker, `cargo test -p tradinx-core` runs the tests of the copy rules.

The other parts are tested against `crates/fake-cirrus`, a stand-in for the broker API that runs on your machine. No test calls a real service.

`contract/cirrus.json` holds the parts of the public API description that TradinX uses. `contract/refresh.sh` downloads them again, and `cargo test -p tradinx-cirrus` then says what no longer fits.

## Licence

The code is under the GNU AGPL, version 3. See [LICENSE](LICENSE).

The TradinX name and logo are not part of the licence.
