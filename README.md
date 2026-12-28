# dayzero

dayzero is one Rust library that runs the backend of an app: you write routes, jobs and database
models, and it brings the rest. That is settings, logs, errors, health checks, a clean stop, and
clients for services such as Postgres, Redis and S3. Each service is a feature, so an app compiles
only what it uses.

> **This is early.** Names and settings will still change, and no app runs on it in production yet.

## An app

This app keeps notes in Postgres and a picture for each of them in a file. A job makes the preview
of a picture after the request has been answered.

**1. Make the app, and pick its features.** Start with `cargo new notes`. The name matters, because
the code below calls the library `notes`. No feature is on by default.

```toml
[dependencies]
dayzero = { version = "0.0.5", features = ["axum", "seaorm", "postgres"] }
serde = { version = "1", features = ["derive"] }
```

**2. Fill in the settings**, in `config/base.yaml`:

```yaml
database:
  url: postgres://notes@localhost/notes
storage:
  provider: disk
  path: files
queue:
  provider: memory
```

`config/production.yaml` holds only what is different there. Passwords and keys come from variables
such as `NOTES_DATABASE_URL`, which is `url` in the section `database` of the app `notes`. An app
that has no settings files says so with `App::without_settings_files`, and takes everything from
variables.

**3. Write the routes and jobs.** A handler asks for a client by naming it as an argument.

```rust
// src/lib.rs
mod db;
mod notes;
mod users;

use dayzero::{Axum, prelude::*};

pub fn app() -> App {
    App::new("notes")
        .server(Axum)
        .migrations(db::Migrator)
        .caller(users::who_is_calling)
        .routes(notes::routes())
        .jobs(notes::jobs())
}
```

```rust
// src/main.rs
fn main() -> dayzero::Result<()> {
    notes::app().run()
}
```

```rust
// src/notes.rs
use crate::db::note;
use dayzero::prelude::*;
use dayzero::sea_orm::{ActiveModelTrait, DbConn, EntityTrait, Set};
use serde::{Deserialize, Serialize};

const PREVIEW: JobName<i64> = JobName::new("make-preview");
const MAX_BYTES: usize = 5 * 1024 * 1024;

pub fn routes() -> Routes {
    Routes::new("/notes")
        .post("/", create, Access::needs("notes:write"))
        .get("/{id}", show, Access::Public)
        .put("/{id}/picture", add_picture, Access::needs("notes:write"))
}

pub fn jobs() -> Jobs {
    Jobs::new().on(PREVIEW, preview)
}

async fn create(db: DbConn, Json(new): Json<NewNote>) -> Result<Json<NoteResponse>> {
    let note = note::ActiveModel {
        title: Set(new.title),
        ..Default::default()
    };
    Ok(Json(note.insert(&db).await?.into()))
}

async fn show(db: DbConn, Path(id): Path<i64>) -> Result<Json<NoteResponse>> {
    let note = note::Entity::find_by_id(id).one(&db).await?;
    Ok(Json(note.ok_or(Error::not_found("note"))?.into()))
}

async fn add_picture(
    files: Storage,
    queue: Queue,
    Path(id): Path<i64>,
    mut form: Upload,
) -> Result<()> {
    let picture = form.file("picture").await?.limit(MAX_BYTES);
    files.put(&format!("pictures/{id}"), picture).await?;
    queue.send(PREVIEW, id).await
}

async fn preview(files: Storage, Job(id): Job<i64>) -> Result<()> {
    let picture = files.get(&format!("pictures/{id}"), MAX_BYTES).await?;
    // Making it smaller is up to you.
    files.put(&format!("previews/{id}"), picture).await?;
    Ok(())
}
```

Every route says who may call it. No route names Axum or the place where the files are: moving them
to S3 takes the feature `s3` and other settings, and the code stays as it is.

Groups of routes go inside each other, to any depth: `Routes::new("/v1").nest(notes::routes())`
answers at `/v1/notes`, and each route keeps its access and its layers.

Not shown here are `NewNote` and `NoteResponse`, two small structs, `src/db.rs` with the table, and
`src/users.rs` with the function that says who is calling. The whole app is in
[`tests/readme`](tests/readme), where it is compiled and tested.

**4. Run it.** The settings name a Postgres on your machine, with a user and a database `notes`.
This starts one that asks for no password, and only your machine can reach it:

```sh
docker run -d -p 127.0.0.1:5432:5432 -e POSTGRES_USER=notes \
  -e POSTGRES_HOST_AUTH_METHOD=trust postgres:17
```

`NOTES_ENV` names the environment. Without it the rules of production apply, and those refuse files
on disk and a queue in memory. It can also be in a file `.env` beside `config/`, with the other
variables of your machine. Only a debug build reads that file, and a real variable of the same name
wins over it. In `development` and `test` the logs are lines to read, and everywhere else they are
JSON for a log collector. The setting `log.format` changes that.

```sh
NOTES_ENV=development cargo run
curl -X POST localhost:8080/notes -H 'authorization: Bearer ann' \
  -H 'content-type: application/json' -d '{"title":"Buy milk"}'
curl localhost:8080/notes/1
curl localhost:8080/health
```

`/health` lists every service in use, and always answers 200. Give your load balancer
`/health/ready`: that one is a 503 while a service that the app needs is away, and while this copy
stops.

If a route or a job asks for a service that has no settings, the app does not start. The message
names the route, the service and the missing section. A misspelt setting stops the start as well.

[`examples/starter`](examples/starter) is a small app to copy and build on. It keeps the same notes,
in folders that a larger app can grow in: one each for handlers, requests and answers, jobs, and the
database.

## Commands

The first word after the program's name picks what this copy of the app does.

| Command | What it does |
| --- | --- |
| `notes` | Everything in one process, for small apps |
| `notes serve` | Takes requests |
| `notes work` | Runs the jobs, and still answers the health addresses and that of the metrics |
| `notes migrate` | Runs the database migrations, and exits |
| `notes check` | Tests the settings, the connections and the routes, and exits |
| `notes retry <job>` | Sends the failed jobs of this name back to run again, and exits |

## Features

A feature makes something available, and its section in the settings turns it on.

| Feature | What you get | Settings |
| --- | --- | --- |
| **Web framework** | | |
| `axum` | Runs the app on Axum. Routes written directly in Axum can join it | `server` |
| `actix` | The same on Actix | `server` |
| **Database** | | |
| `seaorm` | SeaORM: connection, migrations, transactions. Take it together with `postgres` | `database` |
| `toasty` | Toasty: the same, also together with `postgres` | `database` |
| `postgres` | Postgres for the ORM you picked | `database` |
| **Cache, jobs, events** | | |
| `redis` | `Cache`, the job queue in Redis, and rate limits that all copies of the app share | `redis`, `cache`, `queue` |
| `sqs` | The job queue in Amazon SQS | `queue`, `aws` |
| `kafka` | A Kafka producer and consumer. Needs a C compiler | `kafka` |
| `kafka-tls` | `kafka` with TLS and passwords. Needs OpenSSL on the build machine | `kafka` |
| **Files and email** | | |
| `s3` | `Storage` in Amazon S3, or in a store that speaks its protocol | `storage`, `aws` |
| `gcs` | `Storage` in Google Cloud Storage | `storage`, `gcp` |
| `ses` | `Email` through Amazon SES | `email`, `aws` |
| **Keys and content delivery** | | |
| `aws-kms` | `Encryption` with a key in AWS KMS | `encryption`, `aws` |
| `gcp-kms` | `Encryption` with a key in Google Cloud KMS | `encryption`, `gcp` |
| `cloudfront` | `Cdn`: tell CloudFront to forget old files | `cdn`, `aws` |
| `gcp-cdn` | `Cdn` for Google Cloud CDN | `cdn`, `gcp` |
| **Other services** | | |
| `clickhouse` | Queries and inserts for ClickHouse | `clickhouse` |
| `http` | `Http`: calls to any other API, with time limits and safe retries | `http` |
| `aws` | What the AWS clients share. They bring it along | `aws` |
| `gcp` | `Gcp`: signed calls to any Google API. The Google clients bring it along | `gcp` |
| **Sign-in and security** | | |
| `auth` | Hashed passwords and signed tokens (JWT) | your own |
| `oidc` | Sign-in with an OpenID Connect provider such as Google, or being one | your own |
| `crypto` | Encryption with keys that can be changed, and signatures | your own |
| **Large files** | | |
| `csv` | CSV, one record at a time | |
| `json` | Large JSON files, one item at a time | |
| **Monitoring** | | |
| `metrics` | Metrics in the format of Prometheus, at the address that your app adds with `server::middleware::metrics_routes` | `metrics` |
| `otel` | Traces, sent with OpenTelemetry | `otel` |
| **Requests and answers** | | |
| `openapi` | A description of your API for tools such as Swagger, built from the routes | |
| `validator` | `ValidJson`, `ValidForm`, `ValidQuery` and `ValidPath`, which check a request with the rules of the `validator` crate. Brings `openapi` along | |
| **All and extra** | | |
| `full` | All of the above except `kafka-tls` | |
| `arch` | For `dev-dependencies`: tests that keep an app to its own folder structure | |

These are always there: files on disk and a job queue in memory for development and tests, error
answers in one JSON shape, and the settings `server`, `log` and `jobs`.
[`src/config`](src/config) has a file for each section, which says what every setting means.

With either ORM, use `dayzero::database::transaction` instead of the ORM's own transactions, because
their commit hides an ignored error. Copy [`clippy.toml`](examples/starter/clippy.toml) beside your
`Cargo.toml`, and `cargo clippy -- -D warnings` refuses them, and SQL text as well.

## A description of the API

With the feature `validator`, dayzero writes the OpenAPI document that tools such as Swagger read. It
comes from the same types that check the requests, so each rule stands in one place:

```rust
#[derive(Deserialize, JsonSchema, Validate)]
pub struct NewNote {
    #[validate(length(min = 1, max = 100))]
    pub title: String,
}

/// Write a note.
#[api(responses((status = 409, description = "There is a note with this title")))]
async fn create(db: DbConn, ValidJson(new): ValidJson<NewNote>) -> Result<Json<NoteResponse>> {
    // ...
}

pub fn routes() -> Routes {
    Routes::new("/notes")
        .post("/", doc!(create), Access::needs("notes:write"))
        .tag("notes")
}

let about = OpenApi::new("My app", "1.0.0")
    .server("https://api.example.com", "Production")
    .sign_in("session", SignIn::cookie("session"));
let routes = Routes::new("/v1").nest(notes::routes());
routes.serve_openapi("/openapi.json", &about, Access::Public)
```

- `ValidJson`, `ValidForm`, `ValidQuery` and `ValidPath` describe what a route takes.
- `doc!` around the handler adds what it answers, and what stands above it: the comment, and in
  `#[api(…)]` what no type can say, such as other answers, examples, headers, cookies, or that it is
  deprecated.
- `OpenApi` holds the same for the whole API.
- Groups inside each other keep their descriptions.
- A path that ends with `.yaml` answers in YAML.
- `Routes::undescribed` lists what is missing, for a test.

The types need the crates `schemars` and `validator`. The module `dayzero::openapi` has the whole
example, and what a schema cannot show.

## Tests

`TestApp` starts the same app inside a test, without a port. Each test gets an empty database of its
own on the Postgres that the settings name, and jobs wait until the test runs them. This one needs
`tokio` and `serde_json` in the `dev-dependencies`.

```rust
// tests/notes.rs
use dayzero::{prelude::*, testing::TestApp};
use serde_json::{Value, json};

#[tokio::test]
async fn a_note_and_its_picture() -> Result<()> {
    let app = TestApp::new(notes::app())
        .replace(Storage::temporary())
        .start()
        .await?;

    let new = json!({ "title": "Buy milk" });
    app.post("/notes").json(&new).await.expect_status(401);
    let note: Value = app
        .post("/notes")
        .bearer("ann")
        .json(&new)
        .await
        .expect_status(200)
        .json();
    let path = format!("/notes/{}", note["id"]);
    let shown: Value = app.get(&path).await.expect_status(200).json();
    assert_eq!(shown["title"], "Buy milk");

    let picture = app.put(&format!("{path}/picture")).bearer("ann");
    picture
        .file("picture", "milk.png", "image/png", "white")
        .await
        .expect_status(200);
    assert_eq!(app.finish_jobs().await?, 1);
    let files: Storage = app.clients().get()?;
    let preview = files.get(&format!("previews/{}", note["id"]), 100).await?;
    assert_eq!(preview, "white");
    Ok(())
}
```

## A client of your own

An app can add any client. A function builds it at start, and handlers get it with `State`. This one
uses the feature `http`.

```rust
// src/weather.rs
use dayzero::{http::Http, prelude::*};
use serde::Deserialize;

/// The section `weather` of the settings.
#[derive(Clone, Deserialize)]
pub struct WeatherSettings {
    url: String,
    api_key: String,
}

#[derive(Clone)]
pub struct Weather {
    http: Http,
    settings: WeatherSettings,
}

impl Weather {
    /// Runs at start, and asks for what it needs like a handler does.
    pub async fn connect(http: Http, State(settings): State<WeatherSettings>) -> Result<Self> {
        Ok(Self { http, settings })
    }

    pub async fn in_city(&self, city: &str) -> Result<String> {
        let request = self.http.get(&self.settings.url).query(&[("city", city)]);
        let answer = request.bearer_auth(&self.settings.api_key).send().await?;
        Ok(answer.error_for_status()?.text().await?)
    }
}

pub fn add_to(app: App) -> App {
    app.settings::<WeatherSettings>("weather")
        .provide(Weather::connect)
        .routes(Routes::new("/weather").get("/{city}", show, Access::Public))
}

async fn show(State(weather): State<Weather>, Path(city): Path<String>) -> Result<String> {
    weather.in_city(&city).await
}
```

To keep files, jobs or email with a provider that dayzero does not have, implement
`StorageProvider`, `QueueProvider` or `EmailProvider`. That takes `#[async_trait]`, from the crate
`async-trait` in your `Cargo.toml`. Then hand over the client around it with `App::provide`, for
example `Email::new(yours)`. The routes stay the same.

## What is not there yet

- Payments, webhooks and email over SMTP.
- Sessions, and signing in with GitHub. Passwords, tokens and OpenID Connect are there.
- Jobs in the database, and jobs on a schedule.
- Keeping customers apart in one database.
- Databases other than Postgres.
- HTTP/2 and TLS. Put a proxy in front for both.
- A run of the AWS and Google clients against real accounts. They are tested against local
  stand-ins only.

## Working on dayzero

[`CONTRIBUTING.md`](CONTRIBUTING.md) says what goes where in the source. You need Docker, a C
compiler, OpenSSL and `jq`. CI runs the same commands, and also checks that Rust 1.95 is enough:

```sh
docker compose up -d --wait          # the services that the tests talk to
cargo test --all-features
cargo test -p dayzero-macros
# The starter app.
DATABASE_URL=postgres://dayzero:dayzero@127.0.0.1:56432/dayzero \
  REDIS_URL=redis://127.0.0.1:56379 cargo test -p notes
cargo fmt --all --check
cargo clippy --workspace --all-features --all-targets -- -D warnings
RUSTDOCFLAGS="-D warnings" cargo doc --all-features --no-deps
scripts/check-features.sh            # every feature on its own
scripts/check-lowest-versions.sh     # the oldest versions of the dependencies
```

A test whose service does not answer is skipped and says so. In CI it fails, and with
`DAYZERO_TEST_REQUIRE_SERVICES=1` it does so here too.

## Rust version

1.95 or newer.

## Licence

[MIT](LICENSE)
