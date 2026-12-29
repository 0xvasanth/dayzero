# The starter app

A small app to copy and build on. It keeps notes. A note can have a picture, and a background job
makes a preview of it.

It uses Axum, SeaORM with Postgres, Redis for the jobs, and files on disk.

## Start it

You need Rust 1.95 and Docker. In this folder:

```sh
docker compose up -d --wait
cp .env.example .env
cargo run
```

The app creates its tables when it starts. `NOTES_ENV` in `.env` names the environment, and with it
the file in `config/` that counts besides `base.yaml`. Without it the rules of production apply,
which refuse files on disk. If the app cannot start, it says why and what to do.

If you have Postgres or Redis somewhere else, or if port 8080 is taken, set `DATABASE_URL`,
`REDIS_URL` or `PORT` in `.env`. They count more than the files in `config/`, and a variable that you
set in the shell counts more than the same one in `.env`.

Now call it from another terminal:

```sh
# Sign up. The answer holds your token.
curl localhost:8080/users -H 'content-type: application/json' -d '{"name": "Ann"}'
TOKEN=...

# Write a note, and read it.
curl localhost:8080/notes -H "authorization: Bearer $TOKEN" \
  -H 'content-type: application/json' -d '{"title": "Buy milk"}'
curl localhost:8080/notes/1

# Add a picture of yours. A moment later, its preview is there.
# A text with it, such as `-F caption="Oat milk"`, is part of the preview.
curl -X PUT localhost:8080/notes/1/picture -H "authorization: Bearer $TOKEN" -F picture=@milk.png
curl localhost:8080/notes/1/preview

# All notes, page by page, and the health of every service.
curl 'localhost:8080/notes?size=10'
curl localhost:8080/health

# Many notes from a text file, and one note as such a file.
curl localhost:8080/notes/import -H "authorization: Bearer $TOKEN" \
  -H 'content-type: text/plain' --data-binary $'Bread\nTea'
curl localhost:8080/notes/1/file

# Every route with what it takes and answers, for tools such as Swagger. It is there as YAML too.
curl localhost:8080/openapi.json
curl localhost:8080/openapi.yaml
```

The first word after the program's name picks what it does. `cargo run -- serve` only takes
requests, `cargo run -- work` runs the jobs and still answers the health addresses, and
`cargo run -- check` tests the settings, the connections and the routes. `cargo run -- --help` lists them all.
To run `serve` and `work` on one machine, give one of them another `PORT`.

## Test it

```sh
cargo test
cargo clippy --all-targets -- -D warnings
```

The tests in `tests/notes.rs` start the whole app without a port. Each one gets a new, empty
database on the same Postgres, and files in a temporary folder. Jobs wait until the test runs them.

They need Redis too, which remembers repeated requests. If Postgres or Redis is somewhere else, the
tests also take the address from `DATABASE_URL` or `REDIS_URL`.

Clippy also refuses SQL text and the ORM's own transactions. The list is in `clippy.toml`.

## What is where

Every layer has the same areas, here `notes` and `users`.

```text
config/              the settings: base.yaml for all, then development.yaml or production.yaml
src/
  lib.rs             builds the app: the web framework, migrations, routes and jobs
  main.rs            runs it
  routes.rs          every address, and who may call it
  handlers/          what happens at an address: notes.rs, users.rs
  schema/            what requests and answers look like: notes.rs, users.rs
  jobs/              one file for each background job: preview.rs
  db/
    entities/        one file for each table: note.rs, user.rs
    service/         the queries: notes.rs, users.rs
    migrations/      the changes to the tables, oldest first
tests/notes.rs       starts the app from lib.rs, without a port
```

Take `POST /notes`. `routes.rs` says that it needs the permission `notes:write`, so `who_is_calling`
in `handlers/users.rs` first has to find the caller. Then `create` in `handlers/notes.rs` gets a
`NewNote`, lets `db/service/notes.rs` store it, and answers with a `NoteResponse`. Both types are in
`schema/notes.rs`.

## The web framework

The app runs on Axum, and `.server(Axum)` in `src/lib.rs` is the only place that says so. Handlers,
routes, layers and tests use the types of dayzero. The port, the time limits, WebSockets and the stop
are also up to dayzero, so they stay the same on another framework.

To see that, put `dayzero::server::adapters::Plain` in the place of `Axum`, which runs the same routes
without a framework. For one that dayzero does not have, write a type with the trait
`dayzero::server::adapters::Server`. It takes the routes and returns a Tower service, and its docs
have an example.

What ties an app to Axum is a route that is written directly in it and added with `Axum.with(…)`. This
app has none.

## The description of the API

`/openapi.json` is written from the code. What a type or a rule of `validate` says needs no words of
yours. The rest stands in `#[api(…)]` above the handler, and `routes.rs` only says `doc!`:

| To say | Look at |
| --- | --- |
| The summary, the description and a name for generated clients | `list` in `handlers/notes.rs` |
| Status 201, examples, and a header of the request | `create` |
| A body that is not JSON, two groups, and `edit` for everything else | `import` |
| Headers of an answer, and an error of its own | `save` |
| A form with a file and an optional text | `add_picture` |
| An old address that still works | `show_thumbnail` |
| A web form | `sign_up_with_form` in `handlers/users.rs` |
| A route that is not part of the API | `welcome` in `routes.rs` |
| Contact, license, servers, signing in, and the webhook | `about` in `routes.rs` |

Nothing compares what stands in `#[api(…)]` with what the handler does, so change both together.

The webhook is a call that the app makes. Set `NOTES_WEBHOOKS_PREVIEW_READY` to an address of yours,
and it hears about each new preview. The receiver cannot tell who is calling, so give the address a
part that nobody can guess.

## What to change first

Copy this folder to a place outside of dayzero, and change the copy.

1. **The name.** It is `notes` in `Cargo.toml`, `docker-compose.yml`, `.env.example` and the files
   in `config/`. It is `App::new("notes")` in `src/lib.rs`, and `notes::app()` in `src/main.rs` and
   `tests/notes.rs`. `App::new` also decides about the variables: an app called `shop` reads
   `SHOP_ENV`. If the services ran under the old name, first run `docker compose down -v` where you
   started them. It deletes their data, and Postgres makes the new user only when it starts empty.
   The texts in `about` in `src/routes.rs` are examples too: the contact, the terms, the license.
2. **dayzero in `Cargo.toml`.** `path` leads nowhere from your copy. Take dayzero from crates.io:

   ```toml
   dayzero = { version = "0.0.5", features = ["axum", "http", "postgres", "redis", "seaorm", "validator"] }
   ```

3. **An area of your own.** Do what `notes` does: a table in `src/db/entities/`, a migration with
   the next number, queries in `src/db/service/`, then its requests and answers, its handlers, its
   jobs, and its addresses in `src/routes.rs`. Three things are easy to forget:
   - Each new file needs a line in the `mod.rs` beside it. A migration also has to be in the list of
     the `Migrator` there, and a job in `all` in `src/jobs/mod.rs`. What is not listed never runs.
   - A new permission, such as `tags:write`, is given out by `who_is_calling` in
     `src/handlers/users.rs`. Until then every caller gets a 403.
   - A migration that has run somewhere never changes. The next change is a new one.
4. **Signing in.** Everyone can sign up here, a token never ends, and the table holds it as it is.
   That is enough to try things, and not enough for real users. The feature `auth` has passwords
   and signed tokens, and `oidc` has sign-in through Google and others.
5. **Production.** It refuses files on disk, so `config/production.yaml` chooses S3. Create a bucket,
   and write its name and its region into that file. Add the feature `s3` to `Cargo.toml`. On the
   server, set `NOTES_ENV=production` and the other variables in `.env.example`: a build with
   `--release` does not read `.env`. The command `check` says what is still missing. In
   production the logs are JSON, for a log collector.
