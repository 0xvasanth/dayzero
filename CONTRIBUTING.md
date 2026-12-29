# Working on dayzero

The [README](README.md#working-on-dayzero) has the commands. This page says what goes where in the
source.

The attribute `#[api(…)]` is in [`macros/`](macros), because Rust wants such a macro in a crate of its
own. An app gets it through dayzero.

`config/` describes the settings, `clients/` holds the connections to services, `server/` takes the
requests, and `app/` puts them together.

1. **`config/` opens no connection.** It describes and reads the settings, and never uses
   `clients/`.
2. **Names in `clients/`.** A folder is named after what it does, such as `storage/`, and a file or
   folder in it after the provider, such as `s3/`. The one exception is `providers/`, for what
   several clients of one provider share.
3. **Libraries stay behind their name.** The library of a web framework, a provider or an ORM is used
   only in a file or folder with that name, and an ORM also anywhere in `clients/database/`. Two files
   are excepted: `lib.rs` passes the ORMs on to the app, and `server/routes/arguments/clients.rs` lists
   what a handler can ask for.
4. **`mod.rs` holds the contract,** which is the docs, the public type or trait, and the list of
   files. The work is in the files beside it.
5. **A file has at most 250 lines,** not counting its `#[cfg(test)] mod tests`. Split it by topic.
6. **Imports point one way.** `config/` and `clients/` never use `server/`, `app/` or `jobs/`. Of
   the folders in `clients/`, `providers/` uses only `http/`, because the others use `providers/`.
7. **The order in a file** is constants, types, the public function, its helpers, tests.

`cargo test --all-features --test structure` checks rules 1, 3, 5 and 6, and names the file and the
line. It also checks that every file starts with a `//!` line that says what the file is.

Tests of one file sit in that file. `tests/` is for what needs a real service or a running app, and
for what is tested from outside, as an app uses it.

## Another web framework

It is one file in `server/adapters/` with the name of the framework, such as `axum.rs`, and one
feature. The file has the type that an app gives to `App::server`, and its `Server`. That takes the
routes of dayzero, which are a Tower service, and returns what answers all requests, which is one too.
The port, the time limits, the stop and WebSockets are not its concern: `connections.rs` does them for
every framework. Routes that are written directly in the framework go through `native.rs`.

These lists name it as well:

- `LIBRARIES` in [`tests/structure.rs`](tests/structure.rs).
- `Framework` in [`tests/support/server/mod.rs`](tests/support/server/mod.rs), and `check` in
  [`src/server/adapters/tests.rs`](src/server/adapters/tests.rs). The same tests then run on it.
- `full` in [`Cargo.toml`](Cargo.toml), and the tables of features in the README and in
  [`src/lib.rs`](src/lib.rs).

## A new provider

It is one block in the settings, one file or folder in `clients/`, one feature, and a pass through
the tests that all providers of that capability share. These lists name it as well. A test notices
if it is missing in one of the first two:

- `LIBRARIES` in [`tests/structure.rs`](tests/structure.rs), with its library and the files that may
  use it. Without that, rule 3 does not cover it.
- `full` in [`Cargo.toml`](Cargo.toml), and the tables of features in the README and in
  [`src/lib.rs`](src/lib.rs).

Nothing notices if it is missing in one of these:

- `service!` in [`src/clients/plan.rs`](src/clients/plan.rs). The compiler asks for the provider, but
  not for its feature, nor for its own client after the `=>`, such as `S3`.
- `clients!` in
  [`src/server/routes/arguments/clients.rs`](src/server/routes/arguments/clients.rs), with the same
  client. Without that, no handler can ask for it.
- `ENDPOINT_VARIABLES` in [`src/clients/providers/aws.rs`](src/clients/providers/aws.rs), if it is a
  service of AWS. Without that, nobody is told that dayzero ignores its variable.
- `together` in [`scripts/check-features.sh`](scripts/check-features.sh), beside the other providers
  of its capability. Without that, they are only built together in `full`.

A client of a new kind also needs its line in `own_providers` in [`src/app/own.rs`](src/app/own.rs),
or nobody watches the one that an app brings itself. If it has to finish something when the app
stops, [`src/clients/close.rs`](src/clients/close.rs) needs one as well.

## A release

1. Raise `version` in [`Cargo.toml`](Cargo.toml). `cargo check` takes it over into `Cargo.lock`.
2. Put the same number into [`macros/Cargo.toml`](macros/Cargo.toml), and beside `dayzero-macros` in
   [`Cargo.toml`](Cargo.toml). Put it into the [README](README.md) as well, and into the
   [manifest](examples/starter/Cargo.toml) and the [guide](examples/starter/README.md) of the starter
   app. `cargo test --all-features --test documented_features` fails until they agree.
3. Merge it into `main`. [`release.yml`](.github/workflows/release.yml) runs all checks. If
   crates.io does not have the version yet, it publishes `dayzero-macros` and dayzero, tags the
   commit and writes a release on GitHub.

A published version is final: it can be yanked, but neither changed nor deleted. If a job fails,
choose "Re-run failed jobs" on GitHub. What is done already is not done twice. If crates.io has the
version in the end but GitHub has no release, make it by hand, for the commit of that run:

```sh
gh release create vX.Y.Z --target <commit> --generate-notes
```

There is no token to keep, because crates.io trusts the workflow. An owner sets that up once:

- On GitHub, in the settings of the repository: an environment `release`, which only the branch
  `main` may use. Without that rule, a changed workflow on any branch could publish.
- On crates.io, in the settings of `dayzero` and of `dayzero-macros`, under "Trusted Publishing": owner
  `0xvasanth`, repository `dayzero`, workflow `release.yml`, environment `release`.

crates.io has these settings only for a crate that is there already. So the very first version of a
new one needs an owner with a token of their own: `cargo publish -p dayzero-macros`.
